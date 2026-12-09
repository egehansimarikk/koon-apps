//! The hub window: state, the single-job runner and the "Apps & Gaming" tab.
//! The "System & Maintenance" tab is drawn by [`maintenance`], the game
//! launcher cards by [`games`].

mod archives;
mod curated;
mod games;
mod maintenance;

use std::collections::VecDeque;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iced::widget::{column, container, row, scrollable, space};
use iced::{Alignment, Element, Length, Subscription, Task, Theme, window};
use koon_ipc::{HubHandle, HubRequest, ServiceEvent, SystemStatus};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption, title};
use koon_ui::{
    BadgeKind, LogBuffer, LogLabels, LogStream, accent_button, banner, confirm_card, ghost_button,
    glass_card_with, log_viewer_with, modal, segmented, spinner, status_badge, toggle_row,
};

use crate::alert::{self, Failure, Payload, app::PKEXEC_DISMISSED};
use crate::archive;
use crate::backend::{
    self, CmdEvent, CommandSpec, Component, GamingStatus, Install, KOON_JUSTFILE, Tools, UpdateCheck,
};
use crate::background;
use crate::bootc::{self, Engine, SystemImage};
use crate::certs::{self, Anchor, Browsers};
use crate::github;
use crate::launchers::{self, DataSizes, Launcher, Statuses};
use crate::parsers::{JustRecipe, OstreeStatus};
use crate::recipes::{self, RECIPES, SecureBootOutcome};
use crate::widevine;
use koon_i18n::Lang;
use koon_sys::widevine::{CdmVersion, cdm_root};

const SPINNER_INTERVAL: Duration = Duration::from_millis(90);

/// What the rollback confirmation (hub and alert dialog) says.
pub fn rollback_explanation(lang: Lang) -> &'static str {
    lang.t("hub.main.at_next_reboot_previous_system")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Maintenance,
    Apps,
    /// Kōon Seçkisi: Kōon's own apps, installed from GitHub Releases.
    Curated,
}

/// An action waiting for the user's confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    Rollback,
    ResetLayers,
    Recipe(usize),
    InstallWidevine,
    UninstallLauncher(Launcher),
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
    Launchers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobKind {
    UpgradeOs,
    UpdateFlatpak,
    Rollback,
    ResetLayers,
    Recipe(usize),
    Install(Component),
    InstallLauncher(Launcher),
    UninstallLauncher(Launcher),
}

impl JobKind {
    fn target(&self) -> LogTarget {
        match self {
            Self::UpgradeOs | Self::UpdateFlatpak | Self::Rollback | Self::ResetLayers => LogTarget::Updates,
            Self::Recipe(i) => LogTarget::Recipe(*i),
            Self::Install(_) => LogTarget::Gaming,
            Self::InstallLauncher(_) | Self::UninstallLauncher(_) => LogTarget::Launchers,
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
            Self::Idle => (BadgeKind::Idle, lang.t("common.ready").into()),
            Self::Running => (BadgeKind::Info, lang.t("common.running").into()),
            Self::Succeeded => (BadgeKind::Ok, lang.t("hub.main.done").into()),
            Self::Failed(code) => (BadgeKind::Err, format!("{} ({code})", lang.t("hub.main.failed"))),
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
    /// For recipes that install a program: whether it is installed. Checked
    /// at start and after each run.
    installed: Option<bool>,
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
    RefreshLaunchers,
    LaunchersLoaded(Result<Statuses, String>),
    LauncherDataLoaded(DataSizes),
    WidevineLoaded(Option<CdmVersion>),
    RemoveWidevine,
    /// The installed version after an install (`Some`) or removal (`None`).
    WidevineDone(Result<Option<CdmVersion>, String>),
    CertsLoaded(Vec<Anchor>),
    PickCertificate,
    /// `None` when the file picker was closed.
    CertificatePicked(Option<std::path::PathBuf>),
    RemoveCertificate(Anchor),
    CertsDone {
        removed: bool,
        result: Result<certs::Report, String>,
    },
    ArchivesLoaded(Vec<archive::Installed>),
    PickArchive,
    /// `None` when the file picker was closed.
    ArchivePicked(Option<std::path::PathBuf>),
    ArchiveNameChanged(String),
    CancelArchive,
    InstallArchive,
    RemoveArchiveApp(String),
    /// "Check for Updates": asks GitHub about every app with a manifest.
    CheckAppUpdates,
    AppUpdatesChecked(Result<std::collections::HashMap<String, github::Update>, String>),
    /// Installs the newer release of the app with this slug over it.
    UpdateApp(String),
    /// The newest release of each curated app (same order as `github::CURATED`).
    CuratedLoaded(Vec<Result<github::Release, String>>),
    RefreshCurated,
    /// Installs the curated app at this index of `github::CURATED`.
    InstallCurated(usize),
    ReleaseDone {
        updated: bool,
        result: Result<archive::Installed, String>,
    },
    ArchiveDone {
        removed: bool,
        result: Result<Option<archive::Installed>, String>,
    },
    Reboot,
    RebootRequested(Result<(), String>),
    DismissNotice,
    Spin,
    Published,
    /// The window's close button.
    CloseRequested(window::Id),
    SetBackground(bool),
    BackgroundSet(bool, Result<(), String>),
}

pub struct App {
    accent: koon_ui::Accent,
    ipc: HubHandle,
    tools: Tools,
    lang: Lang,
    tab: Tab,
    /// Whether Kōon Hub runs in the tray: it then stays there when the
    /// window is closed.
    background: bool,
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

    // Game launchers
    /// `None` until the Apps & Gaming tab is first opened and read.
    launchers: Option<Result<Statuses, String>>,
    /// `None` while measuring.
    launcher_data: Option<DataSizes>,
    launcher_log: LogBuffer,
    launcher_log_open: bool,
    /// The uninstall confirmation's title, which names the app.
    uninstall_title: String,

    // Widevine for Kōon Browser
    /// `None` while checking; then the installed version, if any.
    widevine: Option<Option<CdmVersion>>,
    widevine_busy: bool,
    widevine_error: Option<String>,

    // Custom certificates
    /// `None` while listing.
    certs: Option<Vec<Anchor>>,
    certs_busy: bool,
    certs_error: Option<String>,

    // Apps installed from an archive
    /// `None` while listing.
    archive_apps: Option<Vec<archive::Installed>>,
    /// The archive chosen and the display name being edited, before installing.
    archive_pending: Option<(std::path::PathBuf, String)>,
    archive_busy: bool,
    archive_error: Option<String>,
    /// Newer releases found by the last update check, by slug.
    updates: std::collections::HashMap<String, github::Update>,
    updates_checking: bool,
    /// `None` until the curated releases were asked.
    curated: Option<Vec<Result<github::Release, String>>>,
    curated_loading: bool,
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        let tools = Tools::detect();
        let lang = Lang::detect();
        let recipes = RECIPES
            .iter()
            .map(|def| RecipeCard {
                available: Err(lang.t("hub.main.checking").into()),
                doc: None,
                state: RunState::Idle,
                log: LogBuffer::default(),
                log_open: false,
                installed: recipes::installed(def),
            })
            .collect();

        let app = Self {
            accent: koon_ui::Accent::load(),
            ipc: HubHandle::disabled(),
            tools,
            lang,
            tab: Tab::Maintenance,
            background: background::autostart::enabled(),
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
            launchers: None,
            launcher_data: None,
            launcher_log: LogBuffer::default(),
            launcher_log_open: false,
            uninstall_title: String::new(),
            widevine: None,
            widevine_busy: false,
            widevine_error: None,
            certs: None,
            certs_busy: false,
            certs_error: None,
            archive_apps: None,
            archive_pending: None,
            archive_busy: false,
            archive_error: None,
            updates: std::collections::HashMap::new(),
            updates_checking: false,
            curated: None,
            curated_loading: false,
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
            Task::perform(certs::list(), Message::CertsLoaded),
            Task::perform(archive::list(), Message::ArchivesLoaded),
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
        if self.job.is_some()
            || self.checking
            || self.gaming_busy.is_some()
            || self.widevine_busy
            || self.certs_busy
            || self.archive_busy
            || self.updates_checking
            || self.curated_loading
        {
            subs.push(iced::time::every(SPINNER_INTERVAL).map(|_| Message::Spin));
        }
        subs.push(koon_ui::accent_subscription().map(Message::Accent));
        subs.push(window::close_requests().map(Message::CloseRequested));
        Subscription::batch(subs)
    }

    fn log_mut(&mut self, target: LogTarget) -> (&mut LogBuffer, &mut bool) {
        match target {
            LogTarget::Updates => (&mut self.updates_log, &mut self.updates_log_open),
            LogTarget::Gaming => (&mut self.gaming_log, &mut self.gaming_log_open),
            LogTarget::Launchers => (&mut self.launcher_log, &mut self.launcher_log_open),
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
            JobKind::UpgradeOs
            | JobKind::Rollback
            | JobKind::ResetLayers
            | JobKind::Install(_)
            | JobKind::InstallLauncher(_)
            | JobKind::UninstallLauncher(_) => {}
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
            JobKind::InstallLauncher(l) => Failure::InstallFailed { component: l.label().to_owned() },
            JobKind::UninstallLauncher(l) => Failure::UninstallFailed { component: l.label().to_owned() },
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
            Message::CloseRequested(id) => {
                if !self.background {
                    return window::close(id);
                }
                // A running update needs this process: keep the window out
                // of the way instead.
                if self.job.is_some() {
                    return window::minimize(id, true);
                }
                if let Err(err) = background::ensure_running() {
                    tracing::warn!("cannot start the background service: {err}");
                }
                window::close(id)
            }
            Message::SetBackground(on) => Task::perform(
                async move {
                    let saved = background::autostart::set_enabled(on).await;
                    if saved.is_ok() && !on {
                        background::stop().await;
                    }
                    saved
                },
                move |result| Message::BackgroundSet(on, result),
            ),
            Message::BackgroundSet(on, result) => match result {
                Ok(()) => {
                    self.background = on;
                    if on && let Err(err) = background::ensure_running() {
                        self.notice = Some((BadgeKind::Err, err));
                    }
                    Task::none()
                }
                Err(err) => {
                    self.notice = Some((BadgeKind::Err, err));
                    Task::none()
                }
            },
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
                        Err(self.lang.t("hub.main.ujust_is_not_installed").to_owned())
                    } else if parsed.is_none() {
                        Err(format!("{KOON_JUSTFILE} {}", self.lang.t("hub.main.not_found")))
                    } else if found.is_none() {
                        Err(format!("`{}` {} {KOON_JUSTFILE}", def.name, self.lang.t("hub.main.is_not_in")))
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
                // Measuring app data takes a while, so only when it is shown.
                if tab == Tab::Apps && self.launchers.is_none() {
                    return self.load_launchers();
                }
                if tab == Tab::Curated && self.curated.is_none() {
                    return self.load_curated();
                }
                Task::none()
            }
            Message::RefreshLaunchers => self.load_launchers(),
            Message::LaunchersLoaded(statuses) => {
                self.launchers = Some(statuses);
                Task::none()
            }
            Message::LauncherDataLoaded(sizes) => {
                self.launcher_data = Some(sizes);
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
                    if let Confirm::UninstallLauncher(l) = confirm {
                        self.uninstall_title =
                            self.lang.tf("hub.launchers.uninstall_title", &[("name", l.label())]);
                    }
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
                Some(Confirm::UninstallLauncher(l)) => self.start(JobKind::UninstallLauncher(l)),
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
                                self.lang.t("hub.main.widevine_installed"),
                                self.lang.t("hub.main.restart_koon_browser_to_use")
                            ),
                            None => self.lang.t("hub.main.widevine_removed_koon_browser_stops").to_owned(),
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
            Message::CertsLoaded(list) => {
                self.certs = Some(list);
                Task::none()
            }
            Message::PickCertificate => {
                if self.certs_busy {
                    return Task::none();
                }
                let (title, filter) =
                    (self.lang.t("hub.certs.pick_title"), self.lang.t("hub.certs.file_filter"));
                Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_title(title)
                            .add_filter(filter, &certs::PICKER_EXTENSIONS)
                            .pick_file()
                            .await
                            .map(|f| f.path().to_path_buf())
                    },
                    Message::CertificatePicked,
                )
            }
            Message::CertificatePicked(None) => Task::none(),
            Message::CertificatePicked(Some(path)) => {
                if self.certs_busy {
                    return Task::none();
                }
                self.certs_busy = true;
                self.certs_error = None;
                Task::perform(certs::install(path), |result| Message::CertsDone { removed: false, result })
            }
            Message::RemoveCertificate(anchor) => {
                if self.certs_busy {
                    return Task::none();
                }
                self.certs_busy = true;
                self.certs_error = None;
                Task::perform(certs::remove(anchor), |result| Message::CertsDone { removed: true, result })
            }
            Message::CertsDone { removed, result } => {
                self.certs_busy = false;
                match result {
                    Ok(report) => self.notice = Some(self.certs_notice(&report, removed)),
                    Err(err) if certs::was_cancelled(&err) => {}
                    Err(err) => {
                        tracing::warn!("Certificates: {err}");
                        self.certs_error = Some(self.certs_error_text(&err));
                    }
                }
                Task::perform(certs::list(), Message::CertsLoaded)
            }
            Message::ArchivesLoaded(list) => {
                self.archive_apps = Some(list);
                Task::none()
            }
            Message::PickArchive => {
                if self.archive_busy {
                    return Task::none();
                }
                let (title, filter) =
                    (self.lang.t("hub.archive.pick_title"), self.lang.t("hub.archive.file_filter"));
                Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_title(title)
                            .add_filter(filter, &archive::PICKER_EXTENSIONS)
                            .pick_file()
                            .await
                            .map(|f| f.path().to_path_buf())
                    },
                    Message::ArchivePicked,
                )
            }
            Message::ArchivePicked(None) => Task::none(),
            Message::ArchivePicked(Some(path)) => {
                self.archive_error = None;
                if archive::is_supported(&path) {
                    let name = archive::default_name(&path);
                    self.archive_pending = Some((path, name));
                } else {
                    self.archive_error = Some(self.archive_error_text("bad_archive"));
                }
                Task::none()
            }
            Message::ArchiveNameChanged(name) => {
                if let Some((_, current)) = &mut self.archive_pending {
                    *current = name;
                }
                Task::none()
            }
            Message::CancelArchive => {
                self.archive_pending = None;
                Task::none()
            }
            Message::InstallArchive => {
                if self.archive_busy {
                    return Task::none();
                }
                let Some((path, name)) = self.archive_pending.take() else { return Task::none() };
                self.archive_busy = true;
                self.archive_error = None;
                Task::perform(archive::install(path, name, None), |result| Message::ArchiveDone {
                    removed: false,
                    result: result.map(Some),
                })
            }
            Message::RemoveArchiveApp(slug) => {
                if self.archive_busy {
                    return Task::none();
                }
                self.archive_busy = true;
                self.archive_error = None;
                let name = self
                    .archive_apps
                    .iter()
                    .flatten()
                    .find(|a| a.slug == slug)
                    .map_or_else(|| slug.clone(), |a| a.name.clone());
                let app = archive::Installed { slug: slug.clone(), name, manifest: None };
                Task::perform(archive::remove(slug), move |result| Message::ArchiveDone {
                    removed: true,
                    result: result.map(|()| Some(app)),
                })
            }
            Message::ArchiveDone { removed, result } => {
                self.archive_busy = false;
                match result {
                    Ok(app) => {
                        let key =
                            if removed { "hub.archive.remove_done" } else { "hub.archive.install_done" };
                        let name = app.as_ref().map_or("", |a| a.name.as_str());
                        self.notice = Some((BadgeKind::Ok, self.lang.tf(key, &[("name", name)])));
                    }
                    Err(err) => {
                        tracing::warn!("Archive installer: {err}");
                        self.archive_error = Some(self.archive_error_text(&err));
                    }
                }
                Task::perform(archive::list(), Message::ArchivesLoaded)
            }
            Message::CheckAppUpdates => {
                if self.updates_checking || self.archive_busy {
                    return Task::none();
                }
                self.updates_checking = true;
                self.archive_error = None;
                let apps = self.archive_apps.clone().unwrap_or_default();
                Task::perform(github::check_updates(apps), Message::AppUpdatesChecked)
            }
            Message::AppUpdatesChecked(result) => {
                self.updates_checking = false;
                match result {
                    Ok(found) => {
                        let key = if found.is_empty() {
                            "hub.archive.up_to_date"
                        } else {
                            "hub.archive.updates_found"
                        };
                        let count = found.len().to_string();
                        self.notice = Some((BadgeKind::Ok, self.lang.tf(key, &[("count", &count)])));
                        self.updates = found;
                    }
                    Err(err) => {
                        tracing::warn!("Update check: {err}");
                        self.archive_error = Some(self.archive_error_text(&err));
                    }
                }
                Task::none()
            }
            Message::UpdateApp(slug) => {
                if self.archive_busy {
                    return Task::none();
                }
                let Some(update) = self.updates.get(&slug).cloned() else { return Task::none() };
                self.archive_busy = true;
                self.archive_error = None;
                Task::perform(github::apply_update(slug, update), |result| Message::ReleaseDone {
                    updated: true,
                    result,
                })
            }
            Message::RefreshCurated => self.load_curated(),
            Message::CuratedLoaded(releases) => {
                self.curated_loading = false;
                // An installed curated app with a newer release gets its "Update" badge.
                for (&(_, repo), release) in github::CURATED.iter().zip(&releases) {
                    let Ok(release) = release else { continue };
                    for app in self.archive_apps.iter().flatten() {
                        let Some(manifest) =
                            app.manifest.as_ref().filter(|m| m.repo == repo && m.checkable())
                        else {
                            continue;
                        };
                        match github::update_for(manifest, release) {
                            Some(update) => self.updates.insert(app.slug.clone(), update),
                            None => self.updates.remove(&app.slug),
                        };
                    }
                }
                self.curated = Some(releases);
                Task::none()
            }
            Message::InstallCurated(index) => {
                if self.archive_busy {
                    return Task::none();
                }
                let (Some(&(name, repo)), Some(Ok(release))) =
                    (github::CURATED.get(index), self.curated.as_ref().and_then(|c| c.get(index)))
                else {
                    return Task::none();
                };
                self.archive_busy = true;
                self.archive_error = None;
                let (name, repo, release) = (name.to_owned(), repo.to_owned(), release.clone());
                Task::perform(github::install_release(repo, name, release), |result| Message::ReleaseDone {
                    updated: false,
                    result,
                })
            }
            Message::ReleaseDone { updated, result } => {
                self.archive_busy = false;
                match result {
                    Ok(app) => {
                        self.updates.remove(&app.slug);
                        let key =
                            if updated { "hub.archive.update_done" } else { "hub.archive.install_done" };
                        self.notice =
                            Some((BadgeKind::Ok, self.lang.tf(key, &[("name", app.name.as_str())])));
                    }
                    Err(err) => {
                        tracing::warn!("Release installer: {err}");
                        self.archive_error = Some(self.archive_error_text(&err));
                    }
                }
                Task::perform(archive::list(), Message::ArchivesLoaded)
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
            JobKind::InstallLauncher(l) => self.tools.flatpak.then(|| l.install_command()),
            JobKind::UninstallLauncher(l) => {
                let status = &self.launchers.as_ref()?.as_ref().ok()?[l.index()];
                status.installations.first().filter(|_| self.tools.flatpak).map(|i| l.uninstall_command(i))
            }
        }
    }

    fn load_launchers(&mut self) -> Task<Message> {
        self.launcher_data = None;
        Task::batch([
            Task::perform(launchers::statuses(self.tools.flatpak), Message::LaunchersLoaded),
            Task::perform(launchers::data_sizes(), Message::LauncherDataLoaded),
        ])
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
        if let JobKind::Recipe(i) = kind {
            self.recipes[*i].installed = recipes::installed(&RECIPES[*i]);
        }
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
            let text = self.lang.t("hub.main.cancelled_nothing_was_changed_by");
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
                    let text = self.lang.t("hub.main.layered_packages_removed_reboot_to");
                    self.notice = Some((BadgeKind::Warn, text.to_owned()));
                }
                JobKind::Install(c) => {
                    self.notice = Some((
                        BadgeKind::Warn,
                        self.lang.tf("hub.main.component_layered_reboot", &[("name", c.label())]),
                    ));
                }
                // Its login entry would now start nothing.
                JobKind::UninstallLauncher(Launcher::Steam) => {
                    tasks.push(Task::perform(backend::remove_flatpak_steam_autostart(), |()| {
                        Message::RefreshGaming
                    }));
                }
                _ => {}
            }
        }

        tasks.push(self.start_next());
        if self.job.is_none() {
            let launcher = matches!(kind, JobKind::InstallLauncher(_) | JobKind::UninstallLauncher(_));
            if launcher || matches!(kind, JobKind::Recipe(_) | JobKind::Install(_)) {
                tasks.push(Task::done(Message::RefreshGaming));
                // Recipes install launchers too.
                if self.launchers.is_some() {
                    tasks.push(Task::done(Message::RefreshLaunchers));
                }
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
            status_badge(BadgeKind::Ok, self.lang.t("hub.main.panel_link"))
        } else {
            status_badge(BadgeKind::Idle, self.lang.t("hub.main.ipc_offline"))
        };
        let header = row![
            column![title("Kōon Hub"), caption(self.lang.t("hub.main.subtitle"))].spacing(2),
            space::horizontal(),
            ipc_badge,
        ]
        .align_y(Alignment::Center);
        let tabs = segmented(
            &[
                (Tab::Maintenance, self.lang.t("hub.main.system_maintenance")),
                (Tab::Apps, self.lang.t("hub.main.apps_gaming")),
                (Tab::Curated, self.lang.t("hub.curated.tab")),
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
            Tab::Apps => page
                .push(self.apps_card())
                .push(self.launchers_card())
                .push(self.gaming_card())
                .push(self.widevine_card())
                .push(self.certs_card())
                .push(self.archive_card()),
            Tab::Curated => page.push(self.curated_card()),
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
                lang.t("common.go_back_to_previous_version"),
                rollback_explanation(lang),
                lang.t("common.roll_back"),
            ),
            Confirm::ResetLayers => (
                lang.t("hub.main.remove_layered_packages"),
                lang.t("hub.main.every_package_added_with_rpm"),
                lang.t("hub.main.remove"),
            ),
            Confirm::Recipe(i) => (
                RECIPES[i].title.get(lang),
                RECIPES[i].confirm.map_or("", |c| c.get(lang)),
                lang.t("hub.main.continue"),
            ),
            Confirm::InstallWidevine => (
                lang.t("hub.main.install_widevine"),
                lang.t("hub.main.widevine_is_closed_source_module"),
                lang.t("hub.main.download_and_install"),
            ),
            Confirm::UninstallLauncher(_) => (
                self.uninstall_title.as_str(),
                lang.t("hub.launchers.uninstall_message"),
                lang.t("hub.launchers.uninstall"),
            ),
        };
        confirm_card(
            title,
            message,
            lang.t("common.cancel"),
            accept,
            Message::ConfirmDismissed,
            Message::Confirmed,
        )
    }

    fn busy_frame(&self, active: bool) -> Option<usize> {
        active.then_some(self.spin)
    }

    fn updates_log_view(&self) -> Element<'_, Message> {
        self.log_view(&self.updates_log, self.updates_log_open, LogTarget::Updates)
    }

    /// A log drawer in the hub's language.
    fn log_view<'a>(&self, log: &'a LogBuffer, open: bool, target: LogTarget) -> Element<'a, Message> {
        let lang = self.lang;
        let labels = LogLabels {
            summary: match log.len() {
                0 => lang.t("hub.log.output").to_owned(),
                n => lang.plural("hub.log.output_lines", n as u64, &[]),
            },
            clear: lang.t("hub.log.clear").to_owned(),
            hidden: lang.plural("hub.log.hidden_lines", log.hidden() as u64, &[]),
            empty: lang.t("hub.log.empty").to_owned(),
        };
        log_viewer_with(log, open, Message::ToggleLog(target), Some(Message::ClearLog(target)), labels)
    }

    fn apps_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let status = self.system_status();
        let idle = self.job.is_none();
        let pending = status.pending_flatpak_updates;

        let badge = if self.checking {
            status_badge(
                BadgeKind::Info,
                format!("{} {}", spinner(self.spin), lang.t("hub.maintenance.checking")),
            )
        } else if pending > 0 {
            status_badge(BadgeKind::Info, lang.plural("hub.main.updates_pending", pending.into(), &[]))
        } else if self.last_checked.is_some() {
            status_badge(BadgeKind::Ok, lang.t("hub.main.up_to_date"))
        } else {
            status_badge(BadgeKind::Idle, lang.t("hub.main.not_checked"))
        };

        let (fp_detail, fp_badge) = match &self.flatpak {
            _ if !self.tools.flatpak => (
                lang.t("hub.main.flatpak_not_found").to_owned(),
                status_badge(BadgeKind::Idle, lang.t("hub.maintenance.unavailable")),
            ),
            None => (lang.t("hub.main.checking_remotes").to_owned(), status_badge(BadgeKind::Idle, "…")),
            Some(Err(err)) => (err.clone(), status_badge(BadgeKind::Err, lang.t("hub.maintenance.error"))),
            Some(Ok(ids)) if ids.is_empty() => (
                lang.t("hub.main.all_apps_current").to_owned(),
                status_badge(BadgeKind::Ok, lang.t("hub.main.up_to_date")),
            ),
            Some(Ok(ids)) => {
                let mut preview = ids.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ");
                if ids.len() > 3 {
                    let more = (ids.len() - 3).to_string();
                    preview.push_str(&lang.tf("hub.main.and_more", &[("more", &more)]));
                }
                let count = u64::try_from(ids.len()).unwrap_or(u64::MAX);
                (preview, status_badge(BadgeKind::Info, lang.plural("hub.main.updates_pending", count, &[])))
            }
        };

        let item = container(
            row![
                column![body(lang.t("hub.main.flatpak_apps")), caption(fp_detail)].spacing(2),
                space::horizontal(),
                fp_badge
            ]
            .spacing(spacing::MD)
            .align_y(Alignment::Center),
        )
        .padding([10, 14])
        .style(theme::panel);

        let flatpaking = matches!(self.job, Some(Job { kind: JobKind::UpdateFlatpak, .. }));
        let actions = row![
            ghost_button(
                lang.t("hub.main.check_for_updates"),
                (idle && !self.checking).then_some(Message::CheckUpdates),
                self.busy_frame(self.checking)
            ),
            space::horizontal(),
            if flatpaking {
                ghost_button(lang.t("hub.maintenance.updating_apps"), None, self.busy_frame(true))
            } else {
                accent_button(
                    lang.t("hub.main.update_flatpaks"),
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
                caption(lang.tf("hub.main.flatpak_update_failed", &[("code", &code.to_string())]))
                    .color(theme::DANGER),
            );
        }
        content = content.push(actions).push(self.updates_log_view());

        glass_card_with(lang.t("hub.main.app_updates"), Some(badge), content)
    }

    fn widevine_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let (badge, detail) = match &self.widevine {
            None => (status_badge(BadgeKind::Idle, "…"), String::new()),
            Some(Some(v)) => (
                status_badge(BadgeKind::Ok, lang.t("hub.main.installed")),
                format!("{} {v}", lang.t("hub.main.version")),
            ),
            Some(None) => (
                status_badge(BadgeKind::Idle, lang.t("hub.main.not_installed")),
                lang.t("hub.main.not_included_with_koon_os").to_owned(),
            ),
        };
        let idle = !self.widevine_busy;
        let button: Element<'_, Message> = match &self.widevine {
            _ if self.widevine_busy => ghost_button(lang.t("hub.main.working"), None, Some(self.spin)).into(),
            Some(Some(_)) => {
                ghost_button(lang.t("hub.main.remove"), idle.then_some(Message::RemoveWidevine), None).into()
            }
            _ => accent_button(
                lang.t("hub.main.install_widevine_button"),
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

        let mut content =
            column![caption(lang.t("hub.main.koon_browser_plays_most_web")), item].spacing(spacing::SM);
        if !self.tools.curl {
            content = content.push(caption(lang.t("hub.main.curl_is_not_installed")).color(theme::DANGER));
        }
        if let Some(err) = &self.widevine_error {
            content = content
                .push(caption(format!("{} {err}", lang.t("hub.main.failed_prefix"))).color(theme::DANGER));
        }
        glass_card_with(lang.t("hub.main.media_drm_support"), Some(badge), content)
    }

    /// The banner after an install or removal.
    fn certs_notice(&self, report: &certs::Report, removed: bool) -> (BadgeKind, String) {
        let lang = self.lang;
        let key = if removed { "hub.certs.remove_done" } else { "hub.certs.install_done" };
        let mut text = lang.tf(key, &[("name", report.name.as_str())]);
        let mut kind = BadgeKind::Ok;
        match report.browsers {
            Browsers::Skipped => {
                text = format!("{text} {}", lang.t("hub.certs.nss_skipped"));
                kind = BadgeKind::Warn;
            }
            Browsers::Done { ok, failed } => {
                if ok > 0 && !removed {
                    text = format!("{text} {}", lang.tf("hub.certs.nss_done", &[("count", &ok.to_string())]));
                }
                if failed > 0 {
                    text = format!(
                        "{text} {}",
                        lang.tf("hub.certs.nss_partial", &[("count", &failed.to_string())])
                    );
                    kind = BadgeKind::Warn;
                }
            }
        }
        (kind, text)
    }

    fn certs_error_text(&self, err: &str) -> String {
        let key = match err {
            "invalid" => Some("hub.certs.invalid"),
            "no_openssl" => Some("hub.certs.no_openssl"),
            _ => None,
        };
        match key {
            Some(key) => self.lang.t(key).to_owned(),
            None => format!("{} {err}", self.lang.t("hub.main.failed_prefix")),
        }
    }

    fn load_curated(&mut self) -> Task<Message> {
        if self.curated_loading {
            return Task::none();
        }
        self.curated_loading = true;
        Task::perform(
            async {
                let mut out = Vec::new();
                for (_, repo) in github::CURATED {
                    out.push(github::latest(repo).await);
                }
                out
            },
            Message::CuratedLoaded,
        )
    }

    fn archive_error_text(&self, err: &str) -> String {
        let key = match err.split(':').next().unwrap_or_default() {
            "no_tar" => Some("hub.archive.no_tar"),
            "bad_name" => Some("hub.archive.bad_name"),
            "bad_archive" => Some("hub.archive.bad_archive"),
            "no_executable" => Some("hub.archive.no_executable"),
            "bin_conflict" => Some("hub.archive.bin_conflict"),
            "no_release" => Some("hub.archive.no_release"),
            "no_asset" => Some("hub.archive.no_asset"),
            "download_failed" => Some("hub.archive.download_failed"),
            _ => None,
        };
        match key {
            Some(key) => self.lang.t(key).to_owned(),
            None => format!("{} {err}", self.lang.t("hub.main.failed_prefix")),
        }
    }

    fn certs_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let idle = !self.certs_busy;
        let badge = match &self.certs {
            None => status_badge(BadgeKind::Idle, "…"),
            Some(list) if list.is_empty() => status_badge(BadgeKind::Idle, lang.t("hub.main.not_installed")),
            Some(list) => status_badge(
                BadgeKind::Ok,
                lang.tf("hub.certs.badge_count", &[("count", &list.len().to_string())]),
            ),
        };
        let pick: Element<'_, Message> = if self.certs_busy {
            ghost_button(lang.t("hub.main.working"), None, Some(self.spin)).into()
        } else {
            accent_button(lang.t("hub.certs.choose"), Some(Message::PickCertificate)).into()
        };

        let mut content = column![caption(lang.t("hub.certs.hint")), pick].spacing(spacing::SM);
        match &self.certs {
            Some(list) if list.is_empty() => {
                content = content.push(caption(lang.t("hub.certs.none")));
            }
            Some(list) => {
                for anchor in list {
                    let remove = ghost_button(
                        lang.t("hub.certs.remove"),
                        idle.then(|| Message::RemoveCertificate(anchor.clone())),
                        None,
                    );
                    content = content.push(
                        container(
                            row![body(anchor.file.as_str()), space::horizontal(), remove]
                                .spacing(spacing::MD)
                                .align_y(Alignment::Center),
                        )
                        .padding([10, 14])
                        .style(theme::panel),
                    );
                }
            }
            None => {}
        }
        if let Some(err) = &self.certs_error {
            content = content.push(caption(err.as_str()).color(theme::DANGER));
        }
        glass_card_with(lang.t("hub.certs.title"), Some(badge), content)
    }

    fn gaming_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let Some(status) = &self.gaming else {
            return glass_card_with(
                lang.t("hub.main.gaming_stack"),
                Some(status_badge(BadgeKind::Idle, lang.t("hub.main.detecting"))),
                caption(lang.t("hub.main.detecting_components")),
            );
        };
        let idle = self.job.is_none();

        let rows = Component::ALL.into_iter().map(|c| {
            let s = status.get(c);
            let busy = self.gaming_busy == Some(c);
            let installing = matches!(&self.job, Some(Job { kind: JobKind::Install(j), .. }) if *j == c);

            let mut extras: Vec<Element<'_, Message>> = Vec::new();
            match s.install {
                // Steam is installed from its card under Game Launchers.
                Install::Missing if c == Component::Steam => {
                    extras.push(status_badge(BadgeKind::Idle, lang.t("hub.main.not_installed")));
                }
                // Layering onto a bootc image would stop its updates.
                Install::Missing if self.tools.bootc => {
                    extras.push(status_badge(BadgeKind::Idle, lang.t("hub.main.not_in_system_image")));
                }
                Install::Missing => {
                    extras.push(status_badge(BadgeKind::Warn, lang.t("hub.main.not_installed")));
                    let can_install = backend::install_command(c, self.tools).is_some();
                    extras.push(if installing {
                        ghost_button(lang.t("hub.main.installing"), None, Some(self.spin)).into()
                    } else {
                        accent_button(
                            lang.t("hub.main.install"),
                            (idle && can_install).then_some(Message::Start(JobKind::Install(c))),
                        )
                        .into()
                    });
                }
                install => {
                    let via = match install {
                        Install::Flatpak => "Flatpak",
                        Install::System if self.tools.bootc => lang.t("hub.main.built_in"),
                        _ => lang.t("hub.main.installed"),
                    };
                    extras.push(status_badge(BadgeKind::Ok, via));
                    let (kind, label) = match (c, s.running) {
                        (Component::Steam, true) => (BadgeKind::Ok, "common.running"),
                        (Component::Steam, false) => (BadgeKind::Idle, "hub.main.not_running"),
                        (Component::GameMode, true) => (BadgeKind::Ok, "hub.main.active"),
                        (Component::GameMode, false) => (BadgeKind::Idle, "hub.main.on_demand"),
                        (Component::MangoHud, true) => (BadgeKind::Ok, "hub.main.global"),
                        (Component::MangoHud, false) => (BadgeKind::Idle, "hub.main.per_game"),
                    };
                    extras.push(status_badge(kind, lang.t(label)));
                }
            }
            if busy {
                extras.push(caption(spinner(self.spin)).into());
            }

            let can_toggle = s.install != Install::Missing
                && self.gaming_busy.is_none()
                && (c != Component::GameMode || self.tools.systemctl);
            let on_toggle = can_toggle.then_some(move |on| Message::ToggleComponent(c, on));

            container(toggle_row(c.label(), lang.t(c.toggle_description()), extras, s.enabled, on_toggle))
                .padding([10, 14])
                .style(theme::panel)
                .into()
        });

        let installed = Component::ALL.iter().filter(|c| status.get(**c).install != Install::Missing).count();
        let badge = if installed == Component::ALL.len() {
            status_badge(BadgeKind::Ok, lang.t("common.ready"))
        } else {
            let (installed, all) = (installed.to_string(), Component::ALL.len().to_string());
            status_badge(
                BadgeKind::Warn,
                lang.tf("hub.main.n_of_m_installed", &[("installed", &installed), ("all", &all)]),
            )
        };

        let content = column(rows)
            .spacing(spacing::SM)
            .push(row![
                ghost_button(
                    lang.t("hub.main.refresh"),
                    (self.gaming_busy.is_none()).then_some(Message::RefreshGaming),
                    None
                ),
                space::horizontal(),
            ])
            .push(self.log_view(&self.gaming_log, self.gaming_log_open, LogTarget::Gaming));
        glass_card_with(lang.t("hub.main.gaming_stack"), Some(badge), content)
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootc::Image;
    use crate::test_support::{assert_shows, click, shows, snapshot};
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
        assert!(!shows(app.view(), size, "Install"));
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
    fn certificate_card_lists_and_reports() {
        let size = Size::new(960.0, 1800.0);
        let mut app = app();
        app.tab = Tab::Apps;
        let anchor = |n: &str| Anchor { file: format!("{n}.pem"), nickname: n.into() };
        let _ = app.update(Message::CertsLoaded(vec![]));
        assert_shows(app.view(), size, "Certificates");
        assert_shows(app.view(), size, "No custom certificates installed");
        assert_shows(app.view(), size, "Choose certificate…");

        let _ = app.update(Message::CertsLoaded(vec![anchor("corp")]));
        assert_shows(app.view(), size, "corp.pem");
        assert_shows(app.view(), size, "1 installed");
        snapshot(app.view(), size, &app.theme(), "hub-certs");
        for message in click(app.view(), size, "Remove") {
            assert!(matches!(&message, Message::RemoveCertificate(a) if a.file == "corp.pem"), "{message:?}");
        }

        app.certs_busy = true;
        let report = |browsers| certs::Report { name: "corp".into(), browsers };
        let _ = app.update(Message::CertsDone {
            removed: false,
            result: Ok(report(Browsers::Done { ok: 3, failed: 0 })),
        });
        assert!(!app.certs_busy);
        let (kind, text) = app.notice.clone().unwrap();
        assert_eq!(kind, BadgeKind::Ok);
        assert_eq!(
            text,
            "Certificate corp is now trusted system-wide. Registered in 3 browser certificate stores."
        );

        let _ = app.update(Message::CertsDone { removed: false, result: Ok(report(Browsers::Skipped)) });
        let (kind, text) = app.notice.clone().unwrap();
        assert_eq!(kind, BadgeKind::Warn);
        assert!(text.contains("skipped until nss-tools is installed"), "{text}");

        let _ = app.update(Message::CertsDone { removed: false, result: Err("invalid".into()) });
        assert_shows(app.view(), size, "That file is not a valid certificate.");
        let _ = app.update(Message::CertsDone { removed: false, result: Err("cancelled".into()) });
        assert_eq!(app.certs_error.as_deref(), Some("That file is not a valid certificate."));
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
