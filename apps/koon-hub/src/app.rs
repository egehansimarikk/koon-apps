//! The hub window: state, the single-job runner and the "Apps & Gaming" tab.
//! The "System & Maintenance" tab is drawn by [`maintenance`].

mod maintenance;

use std::collections::VecDeque;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iced::widget::{column, container, row, scrollable, space};
use iced::{Alignment, Element, Length, Subscription, Task, Theme, window};
use koon_ipc::{HubHandle, HubRequest, ServiceEvent, SystemStatus};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption, title};
use koon_ui::{
    BadgeKind, LogBuffer, LogStream, accent_button, banner, confirm_card, ghost_button, glass_card_with,
    log_viewer, modal, segmented, spinner, status_badge, toggle_row,
};

use crate::alert::{self, Failure, Payload, app::PKEXEC_DISMISSED};
use crate::backend::{
    self, CmdEvent, CommandSpec, Component, GamingStatus, Install, KOON_JUSTFILE, Tools, UpdateCheck,
};
use crate::bootc::{self, Engine, SystemImage};
use crate::i18n::Lang;
use crate::parsers::{JustRecipe, OstreeStatus};
use crate::recipes::{self, RECIPES, SecureBootOutcome};
use crate::widevine;
use koon_sys::widevine::{CdmVersion, cdm_root};

const SPINNER_INTERVAL: Duration = Duration::from_millis(90);

/// What the rollback confirmation (hub and alert dialog) says.
pub fn rollback_explanation(lang: Lang) -> &'static str {
    lang.pick(
        "At the next reboot the previous system version starts instead of this one.\n\n\
         • A downloaded update that is not applied yet is discarded.\n\
         • System settings in /etc return to how they were in that version.\n\
         • Your files and apps in your home folder are not changed.\n\
         • Automatic updates pause until you reboot.",
        "Bir sonraki açılışta bu sürüm yerine önceki sistem sürümü başlar.\n\n\
         • İndirilmiş ama henüz uygulanmamış güncelleme silinir.\n\
         • /etc içindeki sistem ayarları o sürümdeki haline döner.\n\
         • Ev klasörünüzdeki dosyalar ve uygulamalar değişmez.\n\
         • Yeniden başlatana kadar otomatik güncellemeler durur.",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Maintenance,
    Apps,
}

/// An action waiting for the user's confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    Rollback,
    ResetLayers,
    Recipe(usize),
    InstallWidevine,
}

fn is_secure_boot(kind: &JobKind) -> bool {
    matches!(kind, JobKind::Recipe(i) if RECIPES[*i].name == recipes::SECURE_BOOT)
}

/// Exit codes of one "Check & Stage Update" run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Stage {
    os: Option<i32>,
    flatpak: Option<i32>,
    finished: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogTarget {
    Updates,
    Recipe(usize),
    Gaming,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobKind {
    UpgradeOs,
    UpdateFlatpak,
    Rollback,
    ResetLayers,
    Recipe(usize),
    Install(Component),
}

impl JobKind {
    fn target(&self) -> LogTarget {
        match self {
            Self::UpgradeOs | Self::UpdateFlatpak | Self::Rollback | Self::ResetLayers => LogTarget::Updates,
            Self::Recipe(i) => LogTarget::Recipe(*i),
            Self::Install(_) => LogTarget::Gaming,
        }
    }
}

#[derive(Debug, Clone)]
struct Job {
    id: u64,
    kind: JobKind,
    spec: CommandSpec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunState {
    Idle,
    Running,
    Succeeded,
    Failed(i32),
}

impl RunState {
    fn badge(self, lang: Lang) -> (BadgeKind, String) {
        match self {
            Self::Idle => (BadgeKind::Idle, lang.pick("Ready", "Hazır").into()),
            Self::Running => (BadgeKind::Info, lang.pick("Running", "Çalışıyor").into()),
            Self::Succeeded => (BadgeKind::Ok, lang.pick("Done", "Tamamlandı").into()),
            Self::Failed(code) => (BadgeKind::Err, format!("{} ({code})", lang.pick("Failed", "Başarısız"))),
        }
    }
}

struct RecipeCard {
    /// `Err(reason)` when the recipe cannot run on this system.
    available: Result<(), String>,
    doc: Option<String>,
    state: RunState,
    log: LogBuffer,
    log_open: bool,
}

#[derive(Debug, Clone)]
pub enum Message {
    /// The Kōon accent palette changed (koon-wall).
    Accent(koon_ui::ThemePalette),
    IpcReady(HubHandle),
    /// An alert dialog asked for the System & Maintenance tab.
    ShowMaintenance,
    CheckUpdates,
    UpdatesChecked(Box<UpdateCheck>),
    RecipesLoaded(Option<Vec<JustRecipe>>),
    RefreshGaming,
    GamingLoaded(GamingStatus),
    SelectTab(Tab),
    /// "Check & Stage Update": the system image, then Flatpaks.
    StageUpdate,
    Ask(Confirm),
    Confirmed,
    ConfirmDismissed,
    Start(JobKind),
    Job((u64, CmdEvent)),
    ToggleLog(LogTarget),
    ClearLog(LogTarget),
    ToggleComponent(Component, bool),
    ComponentToggled(Component, Result<String, String>),
    WidevineLoaded(Option<CdmVersion>),
    RemoveWidevine,
    /// The installed version after an install (`Some`) or removal (`None`).
    WidevineDone(Result<Option<CdmVersion>, String>),
    Reboot,
    RebootRequested(Result<(), String>),
    DismissNotice,
    Spin,
    Published,
}

pub struct App {
    accent: koon_ui::Accent,
    ipc: HubHandle,
    tools: Tools,
    lang: Lang,
    tab: Tab,
    next_job_id: u64,
    job: Option<Job>,
    /// Jobs to run after the current one.
    queue: VecDeque<JobKind>,
    /// Trailing output of the current job, for its error dialog.
    job_output: VecDeque<String>,
    confirm: Option<Confirm>,
    spin: usize,
    notice: Option<(BadgeKind, String)>,

    // System image and updates
    image: Option<Result<SystemImage, String>>,
    stage: Option<Stage>,
    rolled_back: bool,
    secure_boot: Option<SecureBootOutcome>,
    checking: bool,
    ostree: Option<Result<OstreeStatus, String>>,
    os_update: Option<Result<Option<bool>, String>>,
    flatpak: Option<Result<Vec<String>, String>>,
    last_checked: Option<u64>,
    updates_log: LogBuffer,
    updates_log_open: bool,
    flatpak_state: RunState,

    // Setup recipes
    recipes: Vec<RecipeCard>,

    // Gaming stack
    gaming: Option<GamingStatus>,
    gaming_busy: Option<Component>,
    gaming_log: LogBuffer,
    gaming_log_open: bool,

    // Widevine for Kōon Browser
    /// `None` while checking; then the installed version, if any.
    widevine: Option<Option<CdmVersion>>,
    widevine_busy: bool,
    widevine_error: Option<String>,
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        let tools = Tools::detect();
        let lang = Lang::detect();
        let recipes = RECIPES
            .iter()
            .map(|_| RecipeCard {
                available: Err(lang.pick("Checking…", "Denetleniyor…").into()),
                doc: None,
                state: RunState::Idle,
                log: LogBuffer::default(),
                log_open: false,
            })
            .collect();

        let app = Self {
            accent: koon_ui::Accent::load(),
            ipc: HubHandle::disabled(),
            tools,
            lang,
            tab: Tab::Maintenance,
            next_job_id: 0,
            job: None,
            queue: VecDeque::new(),
            job_output: VecDeque::new(),
            confirm: None,
            image: None,
            stage: None,
            rolled_back: false,
            secure_boot: None,
            spin: 0,
            notice: None,
            checking: true,
            ostree: None,
            os_update: None,
            flatpak: None,
            last_checked: None,
            updates_log: LogBuffer::default(),
            updates_log_open: false,
            flatpak_state: RunState::Idle,
            recipes,
            gaming: None,
            gaming_busy: None,
            gaming_log: LogBuffer::default(),
            gaming_log_open: false,
            widevine: None,
            widevine_busy: false,
            widevine_error: None,
        };

        let boot = Task::batch([
            Task::run(HubHandle::serve_stream(), |event| match event {
                ServiceEvent::Ready(handle) => Message::IpcReady(handle),
                ServiceEvent::Request(HubRequest::ShowMaintenance) => Message::ShowMaintenance,
            }),
            Task::perform(backend::check_updates(tools), |c| Message::UpdatesChecked(Box::new(c))),
            Task::perform(backend::koon_recipes(), Message::RecipesLoaded),
            Task::perform(backend::gaming_status(tools), Message::GamingLoaded),
            Task::perform(widevine::installed_version(cdm_root()), Message::WidevineLoaded),
        ]);
        (app, boot)
    }

    pub fn theme(&self) -> Theme {
        self.accent.theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = Vec::new();
        if let Some(job) = &self.job {
            subs.push(
                Subscription::run_with((job.id, job.spec.clone()), backend::job_stream).map(Message::Job),
            );
        }
        if self.job.is_some() || self.checking || self.gaming_busy.is_some() || self.widevine_busy {
            subs.push(iced::time::every(SPINNER_INTERVAL).map(|_| Message::Spin));
        }
        subs.push(koon_ui::accent_subscription().map(Message::Accent));
        Subscription::batch(subs)
    }

    fn log_mut(&mut self, target: LogTarget) -> (&mut LogBuffer, &mut bool) {
        match target {
            LogTarget::Updates => (&mut self.updates_log, &mut self.updates_log_open),
            LogTarget::Gaming => (&mut self.gaming_log, &mut self.gaming_log_open),
            LogTarget::Recipe(i) => {
                let card = &mut self.recipes[i];
                (&mut card.log, &mut card.log_open)
            }
        }
    }

    fn set_run_state(&mut self, kind: &JobKind, state: RunState) {
        match kind {
            JobKind::UpdateFlatpak => self.flatpak_state = state,
            JobKind::Recipe(i) => self.recipes[*i].state = state,
            JobKind::UpgradeOs | JobKind::Rollback | JobKind::ResetLayers | JobKind::Install(_) => {}
        }
    }

    fn engine(&self) -> Option<Engine> {
        let layered = self.system_image().is_some_and(|i| i.layered);
        Engine::select(self.tools.bootc, self.tools.rpm_ostree, layered)
    }

    fn system_image(&self) -> Option<&SystemImage> {
        self.image.as_ref().and_then(|r| r.as_ref().ok())
    }

    /// A rollback waits for a reboot; updating now would cancel it.
    fn rollback_pending(&self) -> bool {
        self.rolled_back || self.system_image().is_some_and(|i| i.rollback_queued)
    }

    /// Starts one job. Does nothing while another is running or if the
    /// command is not available on this system.
    fn start(&mut self, kind: JobKind) -> Task<Message> {
        if self.job.is_some() {
            return Task::none();
        }
        let Some(spec) = self.command_for(&kind) else { return Task::none() };
        self.next_job_id += 1;
        self.job_output.clear();
        if is_secure_boot(&kind) {
            self.secure_boot = None;
        }
        let (log, open) = self.log_mut(kind.target());
        log.info(format!("$ {}", spec.display()));
        *open = true;
        self.set_run_state(&kind, RunState::Running);
        self.job = Some(Job { id: self.next_job_id, kind, spec });
        self.publish_busy()
    }

    /// Starts the next queued job that can run here.
    fn start_next(&mut self) -> Task<Message> {
        while let Some(kind) = self.queue.pop_front() {
            if self.command_for(&kind).is_some() {
                return self.start(kind);
            }
        }
        if let Some(stage) = &mut self.stage {
            stage.finished = true;
        }
        Task::none()
    }

    fn record_output(&mut self, line: &str) {
        if self.job_output.len() == alert::MAX_LOG_LINES {
            self.job_output.pop_front();
        }
        self.job_output.push_back(line.to_owned());
    }

    /// Opens the error dialog (its own process) and sends a notification.
    fn raise_alert(&self, kind: &JobKind, code: i32) -> Task<Message> {
        let failure = match kind {
            JobKind::UpgradeOs => Failure::OsUpdateFailed,
            JobKind::UpdateFlatpak => Failure::FlatpakUpdateFailed,
            JobKind::Rollback => Failure::RollbackFailed,
            JobKind::ResetLayers => Failure::LayerResetFailed,
            JobKind::Recipe(i) => Failure::RecipeFailed { recipe: RECIPES[*i].name.to_owned() },
            JobKind::Install(c) => Failure::InstallFailed { component: c.label().to_owned() },
        };
        let log = self.job_output.iter().map(String::as_str).collect::<Vec<_>>().join("\n");
        let payload = Payload { failure, exit_code: Some(code), log };
        let dialog = payload.clone();
        std::thread::spawn(move || {
            if let Err(err) = alert::show_and_wait(&dialog, false) {
                tracing::warn!("cannot show the alert window: {err}");
            }
        });
        let lang = self.lang;
        Task::perform(async move { alert::notify(&payload, lang).await }, |()| Message::Published)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Accent(palette) => {
                self.accent.apply(palette);
                Task::none()
            }
            Message::IpcReady(handle) => {
                self.ipc = handle;
                Task::batch([self.publish_status(), self.publish_busy()])
            }
            Message::ShowMaintenance => {
                self.tab = Tab::Maintenance;
                // Wayland compositors may only highlight the window.
                window::latest().and_then(|id| {
                    Task::batch([
                        window::gain_focus(id),
                        window::request_user_attention(id, Some(window::UserAttention::Informational)),
                    ])
                })
            }
            Message::CheckUpdates => {
                if self.checking {
                    return Task::none();
                }
                self.checking = true;
                Task::batch([
                    self.publish_busy(),
                    Task::perform(backend::check_updates(self.tools), |c| {
                        Message::UpdatesChecked(Box::new(c))
                    }),
                ])
            }
            Message::UpdatesChecked(check) => {
                self.checking = false;
                let check = *check;
                for (stream, line) in check.log {
                    self.updates_log.push(stream, line);
                }
                self.image = bootc::resolve(check.bootc.as_ref(), check.ostree.as_ref());
                self.ostree = check.ostree;
                self.os_update = check.os_update;
                self.flatpak = check.flatpak;
                self.last_checked = Some(unix_now());
                Task::batch([self.publish_status(), self.publish_busy()])
            }
            Message::RecipesLoaded(parsed) => {
                for (def, card) in RECIPES.iter().zip(&mut self.recipes) {
                    let found = parsed.as_ref().and_then(|rs| rs.iter().find(|r| r.name == def.name));
                    card.doc = found.and_then(|r| r.doc.clone());
                    card.available = if !self.tools.ujust {
                        Err(self.lang.pick("`ujust` is not installed", "`ujust` kurulu değil").to_owned())
                    } else if parsed.is_none() {
                        Err(format!("{KOON_JUSTFILE} {}", self.lang.pick("not found", "bulunamadı")))
                    } else if found.is_none() {
                        Err(format!(
                            "`{}` {} {KOON_JUSTFILE}",
                            def.name,
                            self.lang.pick("is not in", "şu dosyada yok:")
                        ))
                    } else {
                        Ok(())
                    };
                }
                Task::none()
            }
            Message::RefreshGaming => {
                Task::perform(backend::gaming_status(self.tools), Message::GamingLoaded)
            }
            Message::GamingLoaded(status) => {
                self.gaming = Some(status);
                Task::none()
            }
            Message::SelectTab(tab) => {
                self.tab = tab;
                Task::none()
            }
            Message::StageUpdate => {
                // `rpm-ostree upgrade --check` would collide with the upgrade.
                if self.job.is_some() || self.checking || self.rollback_pending() {
                    return Task::none();
                }
                self.stage = Some(Stage::default());
                self.queue = VecDeque::from([JobKind::UpgradeOs, JobKind::UpdateFlatpak]);
                self.start_next()
            }
            Message::Ask(confirm) => {
                if self.job.is_none() {
                    self.confirm = Some(confirm);
                }
                Task::none()
            }
            Message::ConfirmDismissed => {
                self.confirm = None;
                Task::none()
            }
            Message::Confirmed => match self.confirm.take() {
                Some(Confirm::Rollback) => self.start(JobKind::Rollback),
                Some(Confirm::ResetLayers) => self.start(JobKind::ResetLayers),
                Some(Confirm::Recipe(i)) => self.start(JobKind::Recipe(i)),
                Some(Confirm::InstallWidevine) => {
                    if self.widevine_busy {
                        return Task::none();
                    }
                    self.widevine_busy = true;
                    self.widevine_error = None;
                    Task::perform(widevine::install(cdm_root()), |r| Message::WidevineDone(r.map(Some)))
                }
                None => Task::none(),
            },
            Message::Start(kind) => {
                if self.job.is_none() && kind == JobKind::UpdateFlatpak {
                    self.stage = None;
                }
                self.start(kind)
            }
            Message::Job((id, event)) => {
                let Some(job) = self.job.as_ref().filter(|j| j.id == id) else { return Task::none() };
                let (kind, target) = (job.kind.clone(), job.kind.target());
                let code = match event {
                    CmdEvent::Line(stream, line) => {
                        if is_secure_boot(&kind) {
                            self.secure_boot = recipes::secure_boot_outcome(&line).or(self.secure_boot);
                        }
                        self.record_output(&line);
                        self.log_mut(target).0.push(stream.into(), line);
                        return Task::none();
                    }
                    CmdEvent::Exited(code) => {
                        self.log_mut(target).0.info(format!("Finished with exit code {code}"));
                        code
                    }
                    CmdEvent::SpawnFailed(err) => {
                        self.record_output(&err);
                        self.log_mut(target).0.push(LogStream::Stderr, err);
                        -1
                    }
                };
                self.finish_job(&kind, code)
            }
            Message::ToggleLog(target) => {
                let (_, open) = self.log_mut(target);
                *open = !*open;
                Task::none()
            }
            Message::ClearLog(target) => {
                self.log_mut(target).0.clear();
                Task::none()
            }
            Message::ToggleComponent(component, enabled) => {
                let Some(status) = &self.gaming else { return Task::none() };
                let install = status.get(component).install;
                self.gaming_busy = Some(component);
                Task::perform(backend::set_component_enabled(component, enabled, install), move |r| {
                    Message::ComponentToggled(component, r)
                })
            }
            Message::ComponentToggled(component, result) => {
                self.gaming_busy = None;
                match result {
                    Ok(msg) => self.gaming_log.info(format!("{}: {msg}", component.label())),
                    Err(err) => {
                        self.gaming_log.push(LogStream::Stderr, format!("{}: {err}", component.label()));
                        self.gaming_log_open = true;
                    }
                }
                Task::perform(backend::gaming_status(self.tools), Message::GamingLoaded)
            }
            Message::WidevineLoaded(version) => {
                self.widevine = Some(version);
                Task::none()
            }
            Message::RemoveWidevine => {
                if self.widevine_busy {
                    return Task::none();
                }
                self.widevine_busy = true;
                self.widevine_error = None;
                Task::perform(widevine::remove(cdm_root()), |r| Message::WidevineDone(r.map(|()| None)))
            }
            Message::WidevineDone(result) => {
                self.widevine_busy = false;
                match result {
                    Ok(version) => {
                        let text = match &version {
                            Some(v) => format!(
                                "{} {v}. {}",
                                self.lang.pick("Widevine installed:", "Widevine kuruldu:"),
                                self.lang.pick(
                                    "Restart Kōon Browser to use it.",
                                    "Kullanmak için Kōon Tarayıcı'yı yeniden başlatın."
                                )
                            ),
                            None => self
                                .lang
                                .pick(
                                    "Widevine removed. Kōon Browser stops using it after a restart.",
                                    "Widevine kaldırıldı. Kōon Tarayıcı yeniden başlatıldıktan sonra kullanmaz.",
                                )
                                .to_owned(),
                        };
                        self.notice = Some((BadgeKind::Ok, text));
                        self.widevine = Some(version);
                    }
                    Err(err) => {
                        tracing::warn!("Widevine: {err}");
                        self.widevine_error = Some(err);
                    }
                }
                Task::none()
            }
            Message::Reboot => Task::perform(backend::reboot(), Message::RebootRequested),
            Message::RebootRequested(result) => {
                if let Err(err) = result {
                    self.notice = Some((BadgeKind::Err, format!("Couldn't reboot: {err}")));
                }
                Task::none()
            }
            Message::DismissNotice => {
                self.notice = None;
                Task::none()
            }
            Message::Spin => {
                self.spin = self.spin.wrapping_add(1);
                Task::none()
            }
            Message::Published => Task::none(),
        }
    }

    fn command_for(&self, kind: &JobKind) -> Option<CommandSpec> {
        match kind {
            JobKind::UpgradeOs => self.engine().map(bootc::upgrade_command).map(backend::elevate),
            JobKind::UpdateFlatpak => self.tools.flatpak.then(backend::flatpak_update_command),
            JobKind::Rollback => self.engine().map(bootc::rollback_command).map(backend::elevate),
            JobKind::ResetLayers => {
                self.tools.rpm_ostree.then(|| backend::elevate(bootc::reset_layers_command()))
            }
            JobKind::Recipe(i) => {
                let card = self.recipes.get(*i)?;
                card.available.is_ok().then(|| RECIPES[*i].command())
            }
            JobKind::Install(c) => backend::install_command(*c, self.tools),
        }
    }

    fn finish_job(&mut self, kind: &JobKind, code: i32) -> Task<Message> {
        self.job = None;
        let cancelled = code == PKEXEC_DISMISSED;
        let state = match code {
            0 => RunState::Succeeded,
            PKEXEC_DISMISSED => RunState::Idle,
            _ => RunState::Failed(code),
        };
        self.set_run_state(kind, state);
        if let Some(stage) = self.stage.as_mut().filter(|s| !s.finished) {
            match kind {
                JobKind::UpgradeOs => stage.os = Some(code),
                JobKind::UpdateFlatpak => stage.flatpak = Some(code),
                _ => {}
            }
        }

        let mut tasks = Vec::new();
        if cancelled {
            // Closing the password prompt is a decision, not an error.
            self.queue.clear();
            let text = self.lang.pick(
                "Cancelled. Nothing was changed by the last step.",
                "İptal edildi. Son adım hiçbir şeyi değiştirmedi.",
            );
            self.notice = Some((BadgeKind::Idle, text.to_owned()));
        } else if code != 0 {
            tasks.push(self.raise_alert(kind, code));
        } else {
            match kind {
                JobKind::Rollback => {
                    self.rolled_back = true;
                    self.stage = None;
                }
                JobKind::ResetLayers => {
                    let text = self.lang.pick(
                        "Layered packages removed. Reboot to finish.",
                        "Katmanlı paketler kaldırıldı. Tamamlamak için yeniden başlatın.",
                    );
                    self.notice = Some((BadgeKind::Warn, text.to_owned()));
                }
                JobKind::Install(c) if *c != Component::Steam => {
                    self.notice = Some((
                        BadgeKind::Warn,
                        format!("{} was layered onto the OS image — reboot to start using it.", c.label()),
                    ));
                }
                _ => {}
            }
        }

        tasks.push(self.start_next());
        if self.job.is_none() {
            if matches!(kind, JobKind::Recipe(_) | JobKind::Install(_)) {
                tasks.push(Task::done(Message::RefreshGaming));
            }
            tasks.push(Task::done(Message::CheckUpdates));
        }
        tasks.push(self.publish_busy());
        Task::batch(tasks)
    }

    fn system_status(&self) -> SystemStatus {
        let ostree = self.ostree.as_ref().and_then(|r| r.as_ref().ok());
        SystemStatus {
            pending_os_updates: u32::from(matches!(self.os_update, Some(Ok(Some(true))))),
            pending_flatpak_updates: self
                .flatpak
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .map_or(0, |v| u32::try_from(v.len()).unwrap_or(u32::MAX)),
            reboot_required: ostree.is_some_and(OstreeStatus::reboot_required)
                || self.system_image().is_some_and(SystemImage::reboot_required),
            last_checked_unix: self.last_checked.unwrap_or(0),
            booted_version: ostree
                .and_then(|s| s.booted())
                .and_then(|d| d.version.clone())
                .or_else(|| self.system_image().and_then(|i| i.booted.version.clone()))
                .unwrap_or_default(),
        }
    }

    fn publish_status(&self) -> Task<Message> {
        let (ipc, status) = (self.ipc.clone(), self.system_status());
        Task::perform(async move { ipc.publish_status(status).await }, |()| Message::Published)
    }

    fn publish_busy(&self) -> Task<Message> {
        let (ipc, busy) = (self.ipc.clone(), self.job.is_some() || self.checking);
        Task::perform(async move { ipc.publish_busy(busy).await }, |()| Message::Published)
    }

    // -----------------------------------------------------------------------
    // View
    // -----------------------------------------------------------------------

    pub fn view(&self) -> Element<'_, Message> {
        let ipc_badge = if self.ipc.is_active() {
            status_badge(BadgeKind::Ok, "Panel link")
        } else {
            status_badge(BadgeKind::Idle, "IPC offline")
        };
        let header = row![
            column![title("Kōon Hub"), caption("Updates, setup recipes and gaming")].spacing(2),
            space::horizontal(),
            ipc_badge,
        ]
        .align_y(Alignment::Center);
        let tabs = segmented(
            &[
                (Tab::Maintenance, self.lang.pick("System & Maintenance", "Sistem & Bakım")),
                (Tab::Apps, self.lang.pick("Apps & Gaming", "Uygulamalar ve Oyun")),
            ],
            Some(self.tab),
            true,
            Message::SelectTab,
        );

        let mut page = column![header, tabs].spacing(spacing::LG);
        if let Some((kind, text)) = &self.notice {
            page = page.push(banner(*kind, text.as_str(), Some(Message::DismissNotice)));
        }
        page = match self.tab {
            Tab::Maintenance => self.maintenance_tab(page),
            Tab::Apps => page.push(self.apps_card()).push(self.widevine_card()).push(self.gaming_card()),
        };

        let base = scrollable(container(page).padding(spacing::XL).width(Length::Fill))
            .style(theme::scrollbar)
            .height(Length::Fill);
        let dialog = self.confirm.map(|confirm| self.confirm_view(confirm));
        modal(base, dialog, Message::ConfirmDismissed)
    }

    fn confirm_view(&self, confirm: Confirm) -> Element<'_, Message> {
        let lang = self.lang;
        let (title, message, accept) = match confirm {
            Confirm::Rollback => (
                lang.pick("Go back to the previous version?", "Önceki sürüme dönülsün mü?"),
                rollback_explanation(lang),
                lang.pick("Roll Back", "Geri Al"),
            ),
            Confirm::ResetLayers => (
                lang.pick("Remove layered packages?", "Katmanlı paketler kaldırılsın mı?"),
                lang.pick(
                    "Every package added with rpm-ostree is removed at the next reboot. Updates through \
                     bootc work again afterwards.",
                    "rpm-ostree ile eklenen tüm paketler bir sonraki açılışta kaldırılır. Ardından \
                     bootc güncellemeleri yeniden çalışır.",
                ),
                lang.pick("Remove", "Kaldır"),
            ),
            Confirm::Recipe(i) => (
                RECIPES[i].title.get(lang),
                RECIPES[i].confirm.map_or("", |c| c.get(lang)),
                lang.pick("Continue", "Devam Et"),
            ),
            Confirm::InstallWidevine => (
                lang.pick("Install Widevine?", "Widevine kurulsun mu?"),
                lang.pick(
                    "Widevine is a closed-source module made by Google. Kōon Hub downloads it from Google \
                     (about 22 MB), checks it against the SHA-512 that Mozilla publishes for Firefox, and \
                     installs it in your home folder only.\n\n\
                     Restart Kōon Browser afterwards. Sites that need H.264 or AAC video still do not play, \
                     and some services limit quality on Linux.",
                    "Widevine, Google'ın kaynak kodu kapalı bir modülüdür. Kōon Hub onu Google'dan indirir \
                     (yaklaşık 22 MB), Mozilla'nın Firefox için yayımladığı SHA-512 ile doğrular ve yalnızca \
                     ev klasörünüze kurar.\n\n\
                     Ardından Kōon Tarayıcı'yı yeniden başlatın. H.264 ya da AAC gerektiren siteler yine \
                     oynatılmaz; bazı servisler Linux'ta kaliteyi sınırlar.",
                ),
                lang.pick("Download and Install", "İndir ve Kur"),
            ),
        };
        confirm_card(
            title,
            message,
            lang.pick("Cancel", "Vazgeç"),
            accept,
            Message::ConfirmDismissed,
            Message::Confirmed,
        )
    }

    fn busy_frame(&self, active: bool) -> Option<usize> {
        active.then_some(self.spin)
    }

    fn updates_log_view(&self) -> Element<'_, Message> {
        log_viewer(
            &self.updates_log,
            self.updates_log_open,
            Message::ToggleLog(LogTarget::Updates),
            Some(Message::ClearLog(LogTarget::Updates)),
        )
    }

    fn apps_card(&self) -> Element<'_, Message> {
        let status = self.system_status();
        let idle = self.job.is_none();
        let pending = status.pending_flatpak_updates;

        let badge = if self.checking {
            status_badge(BadgeKind::Info, format!("{} Checking", spinner(self.spin)))
        } else if pending > 0 {
            status_badge(BadgeKind::Info, format!("{pending} update{}", if pending == 1 { "" } else { "s" }))
        } else if self.last_checked.is_some() {
            status_badge(BadgeKind::Ok, "Up to date")
        } else {
            status_badge(BadgeKind::Idle, "Not checked")
        };

        let (fp_detail, fp_badge) = match &self.flatpak {
            _ if !self.tools.flatpak => {
                ("flatpak not found".to_owned(), status_badge(BadgeKind::Idle, "Unavailable"))
            }
            None => ("Checking remotes…".to_owned(), status_badge(BadgeKind::Idle, "…")),
            Some(Err(err)) => (err.clone(), status_badge(BadgeKind::Err, "Error")),
            Some(Ok(ids)) if ids.is_empty() => {
                ("All apps and runtimes are current".to_owned(), status_badge(BadgeKind::Ok, "Up to date"))
            }
            Some(Ok(ids)) => {
                let mut preview = ids.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ");
                if ids.len() > 3 {
                    preview.push_str(&format!(" +{} more", ids.len() - 3));
                }
                (preview, status_badge(BadgeKind::Info, format!("{} pending", ids.len())))
            }
        };

        let item = container(
            row![column![body("Flatpak apps"), caption(fp_detail)].spacing(2), space::horizontal(), fp_badge]
                .spacing(spacing::MD)
                .align_y(Alignment::Center),
        )
        .padding([10, 14])
        .style(theme::panel);

        let flatpaking = matches!(self.job, Some(Job { kind: JobKind::UpdateFlatpak, .. }));
        let actions = row![
            ghost_button(
                "Check for updates",
                (idle && !self.checking).then_some(Message::CheckUpdates),
                self.busy_frame(self.checking)
            ),
            space::horizontal(),
            if flatpaking {
                ghost_button("Updating apps", None, self.busy_frame(true))
            } else {
                accent_button(
                    "Update Flatpaks",
                    (idle
                        && self.tools.flatpak
                        && (pending > 0 || self.flatpak.is_none() || matches!(self.flatpak, Some(Err(_)))))
                    .then_some(Message::Start(JobKind::UpdateFlatpak)),
                )
            },
        ]
        .spacing(spacing::SM)
        .align_y(Alignment::Center);

        let mut content = column![item].spacing(spacing::SM);
        if let RunState::Failed(code) = self.flatpak_state {
            content = content.push(
                caption(format!("Flatpak update failed with exit code {code} — see output below."))
                    .color(theme::DANGER),
            );
        }
        content = content.push(actions).push(self.updates_log_view());

        glass_card_with("App Updates", Some(badge), content)
    }

    fn widevine_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let (badge, detail) = match &self.widevine {
            None => (status_badge(BadgeKind::Idle, "…"), String::new()),
            Some(Some(v)) => (
                status_badge(BadgeKind::Ok, lang.pick("Installed", "Kurulu")),
                format!("{} {v}", lang.pick("Version", "Sürüm")),
            ),
            Some(None) => (
                status_badge(BadgeKind::Idle, lang.pick("Not installed", "Kurulu değil")),
                lang.pick("Not included with Kōon OS", "Kōon OS ile gelmez").to_owned(),
            ),
        };
        let idle = !self.widevine_busy;
        let button: Element<'_, Message> = match &self.widevine {
            _ if self.widevine_busy => {
                ghost_button(lang.pick("Working", "Çalışıyor"), None, Some(self.spin)).into()
            }
            Some(Some(_)) => {
                ghost_button(lang.pick("Remove", "Kaldır"), idle.then_some(Message::RemoveWidevine), None)
                    .into()
            }
            _ => accent_button(
                lang.pick("Install Widevine", "Widevine'ı Kur"),
                (idle && self.tools.curl && self.job.is_none())
                    .then_some(Message::Ask(Confirm::InstallWidevine)),
            )
            .into(),
        };
        let item = container(
            row![column![body("Widevine"), caption(detail)].spacing(2), space::horizontal(), button]
                .spacing(spacing::MD)
                .align_y(Alignment::Center),
        )
        .padding([10, 14])
        .style(theme::panel);

        let mut content = column![
            caption(lang.pick(
                "Kōon Browser plays most web video by itself. Streaming services that protect their \
                 content with DRM need Google's Widevine module.",
                "Kōon Tarayıcı çoğu web videosunu kendisi oynatır. İçeriğini DRM ile koruyan yayın \
                 servisleri Google'ın Widevine modülünü gerektirir.",
            )),
            item
        ]
        .spacing(spacing::SM);
        if !self.tools.curl {
            content = content.push(
                caption(lang.pick("`curl` is not installed", "`curl` kurulu değil")).color(theme::DANGER),
            );
        }
        if let Some(err) = &self.widevine_error {
            content = content
                .push(caption(format!("{} {err}", lang.pick("Failed:", "Başarısız:"))).color(theme::DANGER));
        }
        glass_card_with(lang.pick("Media & DRM Support", "Medya ve DRM Desteği"), Some(badge), content)
    }

    fn gaming_card(&self) -> Element<'_, Message> {
        let Some(status) = &self.gaming else {
            return glass_card_with(
                "Gaming Stack",
                Some(status_badge(BadgeKind::Idle, "Detecting…")),
                caption("Detecting installed components…"),
            );
        };
        let idle = self.job.is_none();

        let rows = Component::ALL.into_iter().map(|c| {
            let s = status.get(c);
            let busy = self.gaming_busy == Some(c);
            let installing = matches!(&self.job, Some(Job { kind: JobKind::Install(j), .. }) if *j == c);

            let mut extras: Vec<Element<'_, Message>> = Vec::new();
            match s.install {
                // Layering onto a bootc image would stop its updates.
                Install::Missing if self.tools.bootc && c != Component::Steam => {
                    extras.push(status_badge(BadgeKind::Idle, "Not in system image"));
                }
                Install::Missing => {
                    extras.push(status_badge(BadgeKind::Warn, "Not installed"));
                    let can_install = backend::install_command(c, self.tools).is_some();
                    extras.push(if installing {
                        ghost_button("Installing", None, Some(self.spin)).into()
                    } else {
                        accent_button(
                            "Install",
                            (idle && can_install).then_some(Message::Start(JobKind::Install(c))),
                        )
                        .into()
                    });
                }
                install => {
                    let via = match install {
                        Install::Flatpak => "Flatpak",
                        Install::System if self.tools.bootc => "Built-in",
                        _ => "Installed",
                    };
                    extras.push(status_badge(BadgeKind::Ok, via));
                    let (kind, label) = match (c, s.running) {
                        (Component::Steam, true) => (BadgeKind::Ok, "Running"),
                        (Component::Steam, false) => (BadgeKind::Idle, "Not running"),
                        (Component::GameMode, true) => (BadgeKind::Ok, "Active"),
                        (Component::GameMode, false) => (BadgeKind::Idle, "On demand"),
                        (Component::MangoHud, true) => (BadgeKind::Ok, "Global"),
                        (Component::MangoHud, false) => (BadgeKind::Idle, "Per game"),
                    };
                    extras.push(status_badge(kind, label));
                }
            }
            if busy {
                extras.push(caption(spinner(self.spin)).into());
            }

            let can_toggle = s.install != Install::Missing
                && self.gaming_busy.is_none()
                && (c != Component::GameMode || self.tools.systemctl);
            let on_toggle = can_toggle.then_some(move |on| Message::ToggleComponent(c, on));

            container(toggle_row(c.label(), c.toggle_description(), extras, s.enabled, on_toggle))
                .padding([10, 14])
                .style(theme::panel)
                .into()
        });

        let installed = Component::ALL.iter().filter(|c| status.get(**c).install != Install::Missing).count();
        let badge = if installed == Component::ALL.len() {
            status_badge(BadgeKind::Ok, "Ready")
        } else {
            status_badge(BadgeKind::Warn, format!("{installed}/{} installed", Component::ALL.len()))
        };

        let content = column(rows)
            .spacing(spacing::SM)
            .push(row![
                ghost_button("Refresh", (self.gaming_busy.is_none()).then_some(Message::RefreshGaming), None),
                space::horizontal(),
            ])
            .push(log_viewer(
                &self.gaming_log,
                self.gaming_log_open,
                Message::ToggleLog(LogTarget::Gaming),
                Some(Message::ClearLog(LogTarget::Gaming)),
            ));
        glass_card_with("Gaming Stack", Some(badge), content)
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootc::Image;
    use crate::test_support::{assert_shows, click, snapshot};
    use iced::Size;

    /// A hub on a simulated bootc system with no job running.
    fn app() -> App {
        let (mut app, _) = App::new();
        app.tools = Tools { bootc: true, rpm_ostree: true, flatpak: true, ..Tools::default() };
        app.lang = Lang::En;
        app.checking = false;
        app.image = Some(Ok(SystemImage { rollback: Some(Image::default()), ..SystemImage::default() }));
        app
    }

    fn running(app: &App) -> Option<JobKind> {
        app.job.as_ref().map(|j| j.kind.clone())
    }

    fn exit(app: &mut App, code: i32) {
        let id = app.job.as_ref().unwrap().id;
        let _ = app.update(Message::Job((id, CmdEvent::Exited(code))));
    }

    #[test]
    fn stage_update_runs_os_then_flatpak() {
        let mut app = app();
        let _ = app.update(Message::StageUpdate);
        assert_eq!(running(&app), Some(JobKind::UpgradeOs));
        assert!(app.job.as_ref().unwrap().spec.display().ends_with("bootc upgrade"));
        exit(&mut app, 0);
        assert_eq!(running(&app), Some(JobKind::UpdateFlatpak));
        exit(&mut app, 0);
        assert_eq!(running(&app), None);
        assert_eq!(app.stage, Some(Stage { os: Some(0), flatpak: Some(0), finished: true }));
    }

    #[test]
    fn dismissing_the_password_prompt_cancels_the_queue() {
        let mut app = app();
        let _ = app.update(Message::StageUpdate);
        exit(&mut app, PKEXEC_DISMISSED);
        assert_eq!(running(&app), None);
        assert!(app.queue.is_empty());
        assert!(matches!(app.notice, Some((BadgeKind::Idle, _))));
    }

    #[test]
    fn rollback_needs_confirmation_and_blocks_further_updates() {
        let mut app = app();
        let _ = app.update(Message::Ask(Confirm::Rollback));
        assert_eq!(running(&app), None);
        let _ = app.update(Message::ConfirmDismissed);
        let _ = app.update(Message::Confirmed);
        assert_eq!(running(&app), None, "nothing runs after cancelling");

        let _ = app.update(Message::Ask(Confirm::Rollback));
        let _ = app.update(Message::Confirmed);
        assert_eq!(running(&app), Some(JobKind::Rollback));
        exit(&mut app, 0);
        assert!(app.rollback_pending());
        app.checking = false;
        let _ = app.update(Message::StageUpdate);
        assert_eq!(running(&app), None, "an update would cancel the rollback");
    }

    /// Renders the maintenance tab for a normal and a layered system.
    #[test]
    fn maintenance_tab_renders_and_asks_before_rollback() {
        let size = Size::new(960.0, 1500.0);
        let image = |version: &str| Image {
            version: Some(version.into()),
            reference: "ghcr.io/koon/koon-os-kde:latest".into(),
        };
        let mut app = app();
        app.lang = Lang::Tr;
        app.image = Some(Ok(SystemImage {
            booted: image("45.20261202"),
            staged: Some(image("45.20261204")),
            rollback: Some(image("45.20261128")),
            ..SystemImage::default()
        }));
        app.secure_boot = Some(SecureBootOutcome::Queued);
        app.recipes[0].state = RunState::Succeeded;
        app.recipes.iter_mut().for_each(|c| c.available = Ok(()));
        snapshot(app.view(), size, &app.theme(), "hub-maintenance-tr");

        for message in click(app.view(), size, "Önceki Sürüme Geri Dön") {
            let _ = app.update(message);
        }
        assert_eq!(app.confirm, Some(Confirm::Rollback));
        snapshot(app.view(), Size::new(960.0, 700.0), &app.theme(), "hub-rollback-confirm-tr");

        app.confirm = None;
        app.lang = Lang::En;
        app.image = Some(Ok(SystemImage {
            booted: image("45.20261202"),
            layered: true,
            layered_packages: vec!["htop".into(), "vim-enhanced".into()],
            ..SystemImage::default()
        }));
        assert_shows(app.view(), size, "Update with rpm-ostree");
        snapshot(app.view(), size, &app.theme(), "hub-layered");
    }

    #[test]
    fn without_bootc_or_rpm_ostree_only_apps_update() {
        let size = Size::new(960.0, 1500.0);
        let mut app = app();
        app.tools = Tools { flatpak: true, ..Tools::default() };
        app.image = None;
        assert_shows(
            app.view(),
            size,
            "This is not an atomic system: neither bootc nor rpm-ostree is installed.",
        );
        snapshot(app.view(), size, &app.theme(), "hub-not-atomic");
        assert!(click(app.view(), size, "Rollback to Previous Version").is_empty());
        let _ = app.update(Message::StageUpdate);
        assert_eq!(running(&app), Some(JobKind::UpdateFlatpak));
    }

    #[test]
    fn built_in_gaming_tools_offer_no_install() {
        let size = Size::new(960.0, 1500.0);
        let mut app = app();
        app.tab = Tab::Apps;
        let status = |install| backend::ComponentStatus { install, enabled: false, running: false };
        app.gaming = Some(GamingStatus {
            gamemode: status(Install::System),
            mangohud: status(Install::Missing),
            steam: status(Install::Flatpak),
        });
        assert_shows(app.view(), size, "Built-in");
        assert_shows(app.view(), size, "Not in system image");
        assert!(
            iced_test::simulator::Simulator::with_size(Default::default(), size, app.view())
                .find("Install")
                .is_err()
        );
        snapshot(app.view(), size, &app.theme(), "hub-gaming-builtin");
        let _ = app.update(Message::Start(JobKind::Install(Component::MangoHud)));
        assert_eq!(running(&app), None);
    }

    #[test]
    fn widevine_card_asks_then_reports() {
        let size = Size::new(960.0, 1500.0);
        let mut app = app();
        app.tab = Tab::Apps;
        app.tools.curl = true;
        let _ = app.update(Message::WidevineLoaded(None));
        assert_shows(app.view(), size, "Media & DRM Support");
        assert_shows(app.view(), size, "Not installed");
        snapshot(app.view(), size, &app.theme(), "hub-widevine");

        for message in click(app.view(), size, "Install Widevine") {
            let _ = app.update(message);
        }
        assert_eq!(app.confirm, Some(Confirm::InstallWidevine));
        assert_shows(app.view(), size, "Download and Install");

        app.confirm = None;
        app.widevine_busy = true;
        let version = CdmVersion::parse("4.10.3112.0");
        let _ = app.update(Message::WidevineDone(Ok(version.clone())));
        assert!(!app.widevine_busy);
        assert_eq!(app.widevine, Some(version));
        assert_shows(app.view(), size, "Version 4.10.3112.0");
        assert_shows(app.view(), size, "Remove");

        let _ = app.update(Message::WidevineDone(Err("the download does not match its SHA-512".into())));
        assert_shows(app.view(), size, "Failed: the download does not match its SHA-512");
    }

    #[test]
    fn show_maintenance_switches_tabs() {
        let mut app = app();
        app.tab = Tab::Apps;
        let _ = app.update(Message::ShowMaintenance);
        assert_eq!(app.tab, Tab::Maintenance);
    }

    #[test]
    fn layered_systems_use_rpm_ostree() {
        let mut app = app();
        app.image = Some(Ok(SystemImage { layered: true, ..SystemImage::default() }));
        let upgrade = app.command_for(&JobKind::UpgradeOs).unwrap();
        assert!(upgrade.display().ends_with("rpm-ostree upgrade"), "{}", upgrade.display());
    }
}
