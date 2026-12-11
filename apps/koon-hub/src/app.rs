//! The hub window's state and what each message does. [`view`] brings the
//! window up to date with it.
//!
//! One job runs at a time. The system upgrade and the Flatpak update are
//! transfers: they report amount and speed and can be paused and cancelled
//! (see [`crate::transfer`]); everything else streams its output to a log.

#[cfg(test)]
pub(crate) mod tests;
mod view;

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use koon_i18n::Lang;
use koon_ipc::{HubHandle, HubRequest, ServiceEvent, SystemStatus, ThemePalette};
use koon_m3::appearance::{Colors, Shared};
use koon_m3::task::WindowCommand;
use koon_m3::{Kind, LogBuffer, LogStream, Task};
use koon_sys::supervise::{Control, JobEvent};
use koon_sys::widevine::{CdmVersion, cdm_root};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::alert::{self, Failure, Payload, app::PKEXEC_DISMISSED};
use crate::archive;
use crate::backend::{
    self, CmdEvent, CommandSpec, Component, GamingStatus, KOON_JUSTFILE, Tools, UpdateCheck,
};
use crate::background;
use crate::bootc::{self, Engine, SystemImage};
use crate::certs::{self, Anchor, Browsers};
use crate::cli::Tab;
use crate::github;
use crate::launchers::{self, DataSizes, Launcher, Statuses};
use crate::parsers::{JustRecipe, OstreeStatus};
use crate::recipes::{self, Nouveau, RECIPES, SecureBootOutcome};
use crate::transfer::{self, Meter, Transfer, Update};
use crate::widevine;

pub use view::window;

/// The exit "code" of a job the user cancelled.
const CANCELLED: i32 = i32::MIN;

/// What the rollback confirmation (hub and alert dialog) says.
pub fn rollback_explanation(lang: Lang) -> &'static str {
    lang.t("hub.main.at_next_reboot_previous_system")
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
    Apps,
    Tools,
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
            Self::UpgradeOs | Self::UpdateFlatpak | Self::ResetLayers => LogTarget::Updates,
            Self::Rollback | Self::Recipe(_) | Self::Install(_) => LogTarget::Tools,
            Self::InstallLauncher(_) | Self::UninstallLauncher(_) => LogTarget::Apps,
        }
    }
}

struct Job {
    id: u64,
    kind: JobKind,
    /// What runs; tests read it.
    #[cfg_attr(not(test), expect(dead_code))]
    spec: CommandSpec,
    /// Pauses, resumes and cancels a transfer.
    control: Option<UnboundedSender<Control>>,
    meter: Option<Meter>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunState {
    Idle,
    Running,
    Succeeded,
    Failed(i32),
}

struct RecipeCard {
    /// `Err(reason)` when the recipe cannot run on this system.
    available: Result<(), String>,
    doc: Option<String>,
    state: RunState,
    /// For recipes that install a program: whether it is installed. Checked
    /// at start and after each run.
    installed: Option<bool>,
}

#[derive(Debug, Clone)]
pub enum Message {
    /// The wallpaper's accent changed (koon-wall).
    Palette(ThemePalette),
    SetLang(Lang),
    NextAppearance,
    Saved(Result<(), String>),
    IpcReady(HubHandle),
    /// An alert dialog or the tray asked for the window.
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
    Job(u64, Update),
    Pause,
    Resume,
    Cancel,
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
    AppUpdatesChecked(Result<HashMap<String, github::Update>, String>),
    /// Installs the newer release of the app with this slug over it.
    UpdateApp(String),
    /// The newest release of each of Kōon Picks (in `github::CURATED` order).
    CuratedLoaded(Vec<Result<github::Release, String>>),
    RefreshCurated,
    /// Installs the pick at this index of `github::CURATED`.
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
    Published,
    SetBackground(bool),
    BackgroundSet(bool, Result<(), String>),
}

pub struct App {
    shared: Shared,
    ipc: HubHandle,
    tools: Tools,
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
    notice: Option<(Kind, String)>,
    /// What the window's buttons stand for, by id. Filled while syncing.
    acts: Rc<RefCell<Vec<Message>>>,
    models: view::Models,

    // System image and updates
    image: Option<Result<SystemImage, String>>,
    stage: Option<Stage>,
    rolled_back: bool,
    secure_boot: Option<SecureBootOutcome>,
    checking: bool,
    ostree: Option<Result<OstreeStatus, String>>,
    os_update: Option<Result<Option<bool>, String>>,
    flatpak: Option<Result<Vec<String>, String>>,
    /// Download size of the pending Flatpak updates, when Flatpak tells.
    flatpak_bytes: Option<u64>,
    last_checked: Option<u64>,
    flatpak_state: RunState,

    logs: [LogBuffer; 3],
    logs_open: [bool; 3],

    // Tools
    recipes: Vec<RecipeCard>,
    nouveau: Nouveau,
    gaming: Option<GamingStatus>,
    gaming_busy: Option<Component>,

    // Apps
    /// `None` until the Apps tab is first opened and read.
    launchers: Option<Result<Statuses, String>>,
    /// `None` while measuring.
    launcher_data: Option<DataSizes>,
    /// The uninstall confirmation's title, which names the app.
    uninstall_title: String,
    /// `None` while checking; then the installed version, if any.
    widevine: Option<Option<CdmVersion>>,
    widevine_busy: bool,
    widevine_error: Option<String>,
    /// `None` while listing.
    certs: Option<Vec<Anchor>>,
    certs_busy: bool,
    certs_error: Option<String>,
    /// `None` while listing.
    archive_apps: Option<Vec<archive::Installed>>,
    /// The archive chosen and the display name being edited, before installing.
    archive_pending: Option<(std::path::PathBuf, String)>,
    archive_busy: bool,
    archive_error: Option<String>,
    /// Newer releases found by the last update check, by slug.
    updates: HashMap<String, github::Update>,
    updates_checking: bool,
    /// `None` until the releases of Kōon Picks were asked.
    curated: Option<Vec<Result<github::Release, String>>>,
    curated_loading: bool,
}

impl App {
    pub fn new(shared: Shared, tab: Tab) -> (Self, Task<Message>) {
        let tools = Tools::detect();
        let lang = shared.lang();
        let recipes = RECIPES
            .iter()
            .map(|def| RecipeCard {
                available: Err(lang.t("hub.main.checking").into()),
                doc: None,
                state: RunState::Idle,
                installed: recipes::installed(def),
            })
            .collect();

        let mut app = Self {
            shared,
            ipc: HubHandle::disabled(),
            tools,
            tab: Tab::Updates,
            background: background::autostart::enabled(),
            next_job_id: 0,
            job: None,
            queue: VecDeque::new(),
            job_output: VecDeque::new(),
            confirm: None,
            notice: None,
            acts: Rc::default(),
            models: view::Models::default(),
            image: None,
            stage: None,
            rolled_back: false,
            secure_boot: None,
            checking: true,
            ostree: None,
            os_update: None,
            flatpak: None,
            flatpak_bytes: None,
            last_checked: None,
            flatpak_state: RunState::Idle,
            logs: Default::default(),
            logs_open: [false; 3],
            recipes,
            nouveau: Nouveau::detect(),
            gaming: None,
            gaming_busy: None,
            launchers: None,
            launcher_data: None,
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
            updates: HashMap::new(),
            updates_checking: false,
            curated: None,
            curated_loading: false,
        };

        let open = app.select_tab(tab);
        let boot = Task::batch([
            Task::run(HubHandle::serve_stream(), |event| match event {
                ServiceEvent::Ready(handle) => Message::IpcReady(handle),
                ServiceEvent::Request(HubRequest::ShowMaintenance) => Message::ShowMaintenance,
            }),
            Task::run(koon_ipc::palette::updates(), Message::Palette),
            Task::perform(backend::check_updates(tools), |c| Message::UpdatesChecked(Box::new(c))),
            Task::perform(backend::koon_recipes(), Message::RecipesLoaded),
            Task::perform(backend::gaming_status(tools), Message::GamingLoaded),
            Task::perform(widevine::installed_version(cdm_root()), Message::WidevineLoaded),
            Task::perform(certs::list(), Message::CertsLoaded),
            Task::perform(archive::list(), Message::ArchivesLoaded),
            open,
        ]);
        (app, boot)
    }

    fn lang(&self) -> Lang {
        self.shared.lang()
    }

    fn log_index(target: LogTarget) -> usize {
        match target {
            LogTarget::Updates => 0,
            LogTarget::Apps => 1,
            LogTarget::Tools => 2,
        }
    }

    fn log_mut(&mut self, target: LogTarget) -> &mut LogBuffer {
        &mut self.logs[Self::log_index(target)]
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

    fn transfer_of(&self, kind: &JobKind) -> Option<Transfer> {
        match kind {
            JobKind::UpgradeOs => self.engine().map(Transfer::System),
            JobKind::UpdateFlatpak => self.tools.flatpak.then_some(Transfer::Apps),
            _ => None,
        }
    }

    /// The transfer under way, if any.
    fn meter(&self) -> Option<&Meter> {
        self.job.as_ref().and_then(|j| j.meter.as_ref())
    }

    /// Starts one job. Does nothing while another is running or if the
    /// command is not available on this system.
    fn start(&mut self, kind: JobKind) -> Task<Message> {
        if self.job.is_some() {
            return Task::none();
        }
        let Some(spec) = self.command_for(&kind) else { return Task::none() };
        self.next_job_id += 1;
        let id = self.next_job_id;
        self.job_output.clear();
        if is_secure_boot(&kind) {
            self.secure_boot = None;
        }
        let target = kind.target();
        self.log_mut(target).info(format!("$ {}", spec.display()));
        self.set_run_state(&kind, RunState::Running);

        let (control, meter, run) = match self.transfer_of(&kind) {
            Some(transfer) => {
                let (tx, rx) = unbounded_channel();
                let estimate = if transfer == Transfer::Apps { self.flatpak_bytes } else { None };
                let run = Task::run(transfer::run(transfer, rx), move |u| Message::Job(id, u));
                (Some(tx), Some(Meter::new(transfer, estimate)), run)
            }
            None => {
                // The details of a transfer stay behind the card; others show their output.
                self.logs_open[Self::log_index(target)] = true;
                let run = Task::run(backend::stream_command(spec.clone()), move |e| {
                    Message::Job(id, Update::Event(job_event(e)))
                });
                (None, None, run)
            }
        };
        self.job = Some(Job { id, kind, spec, control, meter });
        Task::batch([run, self.publish_busy()])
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
        let lang = self.lang();
        Task::perform(async move { alert::notify(&payload, lang).await }, |()| Message::Published)
    }

    fn select_tab(&mut self, tab: Tab) -> Task<Message> {
        self.tab = tab;
        // Measuring app data takes a while, so only once it is shown.
        if tab != Tab::Apps {
            return Task::none();
        }
        let launchers = if self.launchers.is_none() { self.load_launchers() } else { Task::none() };
        let curated = if self.curated.is_none() { self.load_curated() } else { Task::none() };
        Task::batch([launchers, curated])
    }

    fn control(&self, control: Control) {
        if let Some(tx) = self.job.as_ref().and_then(|j| j.control.as_ref()) {
            let _ = tx.send(control);
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let lang = self.lang();
        match message {
            Message::Palette(palette) => {
                self.shared.colors = Colors::new(&palette);
                Task::none()
            }
            Message::SetLang(new) => {
                self.shared.lang.set(new);
                Task::perform(
                    async move { koon_i18n::set_choice(koon_i18n::Choice::Lang(new)).map_err(|e| e.to_string()) },
                    Message::Saved,
                )
            }
            Message::NextAppearance => {
                self.shared.mode = self.shared.mode.next();
                Task::perform(self.shared.mode.save(), Message::Saved)
            }
            Message::Saved(result) => {
                if let Err(err) = result {
                    tracing::warn!("cannot save the setting: {err}");
                }
                Task::none()
            }
            Message::IpcReady(handle) => {
                self.ipc = handle;
                Task::batch([self.publish_status(), self.publish_busy()])
            }
            Message::ShowMaintenance => {
                self.tab = Tab::Updates;
                Task::window(WindowCommand::Attention)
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
            Message::BackgroundSet(on, result) => {
                match result {
                    Ok(()) => {
                        self.background = on;
                        if on && let Err(err) = background::ensure_running() {
                            self.notice = Some((Kind::Err, err));
                        }
                    }
                    Err(err) => self.notice = Some((Kind::Err, err)),
                }
                Task::none()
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
                    self.logs[0].push(stream, line);
                }
                self.image = bootc::resolve(check.bootc.as_ref(), check.ostree.as_ref());
                self.ostree = check.ostree;
                self.os_update = check.os_update;
                self.flatpak = check.flatpak;
                self.flatpak_bytes = check.flatpak_bytes;
                self.last_checked = Some(unix_now());
                Task::batch([self.publish_status(), self.publish_busy()])
            }
            Message::RecipesLoaded(parsed) => {
                for (def, card) in RECIPES.iter().zip(&mut self.recipes) {
                    card.available = Ok(());
                    let Some(name) = def.just_recipe() else {
                        card.available = match self.nouveau {
                            _ if !self.tools.rpm_ostree => Err(lang.t("hub.maintenance.unavailable").into()),
                            Nouveau::NotNeeded => Err(lang.t("hub.recipes.nouveau_not_needed").into()),
                            Nouveau::Active => Err(lang.t("hub.recipes.nouveau_active").into()),
                            Nouveau::Possible => Ok(()),
                        };
                        continue;
                    };
                    let found = parsed.as_ref().and_then(|rs| rs.iter().find(|r| r.name == name));
                    card.doc = found.and_then(|r| r.doc.clone());
                    if !self.tools.ujust {
                        card.available = Err(lang.t("hub.main.ujust_is_not_installed").to_owned());
                    } else if parsed.is_none() {
                        card.available = Err(format!("{KOON_JUSTFILE} {}", lang.t("hub.main.not_found")));
                    } else if found.is_none() {
                        card.available =
                            Err(format!("`{name}` {} {KOON_JUSTFILE}", lang.t("hub.main.is_not_in")));
                    }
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
            Message::SelectTab(tab) => self.select_tab(tab),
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
                            lang.tf("hub.launchers.uninstall_title", &[("name", l.label())]);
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
            Message::Job(id, update) => self.job_update(id, update),
            Message::Pause => {
                let ready = self.meter().is_some_and(|m| m.started && !m.paused && !m.cancelling);
                if ready {
                    self.control(Control::Pause);
                }
                Task::none()
            }
            Message::Resume => {
                if self.meter().is_some_and(|m| m.paused && !m.cancelling) {
                    self.control(Control::Resume);
                }
                Task::none()
            }
            Message::Cancel => {
                let Some(meter) = self.job.as_mut().and_then(|j| j.meter.as_mut()) else {
                    return Task::none();
                };
                if !meter.cancelling {
                    meter.cancelling = true;
                    // Cancelling the system image also cancels the apps after it.
                    self.queue.clear();
                    self.control(Control::Cancel);
                }
                Task::none()
            }
            Message::ToggleLog(target) => {
                let open = &mut self.logs_open[Self::log_index(target)];
                *open = !*open;
                Task::none()
            }
            Message::ClearLog(target) => {
                self.log_mut(target).clear();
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
                    Ok(msg) => self.logs[2].info(format!("{}: {msg}", component.label())),
                    Err(err) => {
                        self.logs[2].push(LogStream::Stderr, format!("{}: {err}", component.label()));
                        self.logs_open[2] = true;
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
                                lang.t("hub.main.widevine_installed"),
                                lang.t("hub.main.restart_koon_browser_to_use")
                            ),
                            None => lang.t("hub.main.widevine_removed_koon_browser_stops").to_owned(),
                        };
                        self.notice = Some((Kind::Ok, text));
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
                let (title, filter) = (lang.t("hub.certs.pick_title"), lang.t("hub.certs.file_filter"));
                Task::perform(pick_file(title, filter, &certs::PICKER_EXTENSIONS), Message::CertificatePicked)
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
                let (title, filter) = (lang.t("hub.archive.pick_title"), lang.t("hub.archive.file_filter"));
                Task::perform(pick_file(title, filter, &archive::PICKER_EXTENSIONS), Message::ArchivePicked)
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
                if self.archive_busy
                    || self.archive_pending.as_ref().is_some_and(|(_, n)| n.trim().is_empty())
                {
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
                        self.notice = Some((Kind::Ok, lang.tf(key, &[("name", name)])));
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
                        self.notice = Some((Kind::Ok, lang.tf(key, &[("count", &count)])));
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
                // An installed pick with a newer release gets its "Update" button.
                for (pick, release) in github::CURATED.iter().zip(&releases) {
                    let Ok(release) = release else { continue };
                    for app in self.archive_apps.iter().flatten() {
                        let Some(manifest) =
                            app.manifest.as_ref().filter(|m| m.repo == pick.repo && m.checkable())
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
                let (Some(pick), Some(Ok(release))) =
                    (github::CURATED.get(index), self.curated.as_ref().and_then(|c| c.get(index)))
                else {
                    return Task::none();
                };
                self.archive_busy = true;
                self.archive_error = None;
                let (name, repo, release) = (pick.name.to_owned(), pick.repo.to_owned(), release.clone());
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
                        self.notice = Some((Kind::Ok, lang.tf(key, &[("name", app.name.as_str())])));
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
                    self.notice = Some((Kind::Err, format!("{} {err}", lang.t("hub.main.failed_prefix"))));
                }
                Task::none()
            }
            Message::DismissNotice => {
                self.notice = None;
                Task::none()
            }
            Message::Published => Task::none(),
        }
    }

    fn job_update(&mut self, id: u64, update: Update) -> Task<Message> {
        let lang = self.lang();
        let Some(job) = self.job.as_mut().filter(|j| j.id == id) else { return Task::none() };
        let now = Instant::now();
        let event = match update {
            Update::Tick(rx) => {
                if let Some(meter) = &mut job.meter {
                    meter.tick(rx, now);
                }
                return Task::none();
            }
            Update::Event(event) => event,
        };
        if let Some(meter) = &mut job.meter {
            meter.event(&event, now);
        }
        let (kind, target) = (job.kind.clone(), job.kind.target());
        let code = match event {
            JobEvent::Started | JobEvent::Progress(_) => return Task::none(),
            JobEvent::Paused => {
                self.log_mut(target).info(lang.t("hub.transfer.paused"));
                return Task::none();
            }
            JobEvent::Resumed => {
                self.log_mut(target).info(lang.t("hub.transfer.resume"));
                return Task::none();
            }
            JobEvent::Restarting(attempt) => {
                let text = reconnecting(lang, attempt);
                self.log_mut(target).info(text);
                return Task::none();
            }
            JobEvent::Line(stream, line) => {
                if is_secure_boot(&kind) {
                    self.secure_boot = recipes::secure_boot_outcome(&line).or(self.secure_boot);
                }
                self.record_output(&line);
                self.log_mut(target).push(stream.into(), line);
                return Task::none();
            }
            JobEvent::Exited(code) => {
                self.log_mut(target).info(format!("Finished with exit code {code}"));
                code
            }
            JobEvent::Cancelled => {
                self.log_mut(target).info(lang.t("hub.transfer.cancelled"));
                CANCELLED
            }
            JobEvent::SpawnFailed(err) => {
                self.record_output(&err);
                self.log_mut(target).push(LogStream::Stderr, err);
                -1
            }
        };
        self.finish_job(&kind, code)
    }

    fn command_for(&self, kind: &JobKind) -> Option<CommandSpec> {
        match kind {
            JobKind::UpgradeOs | JobKind::UpdateFlatpak => self.transfer_of(kind).map(Transfer::command),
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
        let lang = self.lang();
        self.job = None;
        let state = match code {
            0 => RunState::Succeeded,
            PKEXEC_DISMISSED | CANCELLED => RunState::Idle,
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
        if code == PKEXEC_DISMISSED || code == CANCELLED {
            // Closing the password prompt or cancelling is a decision, not an error.
            self.queue.clear();
            let key = if code == CANCELLED {
                "hub.transfer.cancelled"
            } else {
                "hub.main.cancelled_nothing_was_changed_by"
            };
            self.notice = Some((Kind::Idle, lang.t(key).to_owned()));
        } else if code != 0 {
            tasks.push(self.raise_alert(kind, code));
        } else {
            match kind {
                JobKind::Rollback => {
                    self.rolled_back = true;
                    self.stage = None;
                }
                JobKind::ResetLayers => {
                    let text = lang.t("hub.main.layered_packages_removed_reboot_to");
                    self.notice = Some((Kind::Warn, text.to_owned()));
                }
                JobKind::Recipe(i) if RECIPES[*i].name == recipes::NOUVEAU => {
                    self.notice = Some((Kind::Warn, lang.t("hub.recipes.nouveau_done").to_owned()));
                }
                JobKind::Install(c) => {
                    self.notice = Some((
                        Kind::Warn,
                        lang.tf("hub.main.component_layered_reboot", &[("name", c.label())]),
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

    /// The banner after an install or removal.
    fn certs_notice(&self, report: &certs::Report, removed: bool) -> (Kind, String) {
        let lang = self.lang();
        let key = if removed { "hub.certs.remove_done" } else { "hub.certs.install_done" };
        let mut text = lang.tf(key, &[("name", report.name.as_str())]);
        let mut kind = Kind::Ok;
        match report.browsers {
            Browsers::Skipped => {
                text = format!("{text} {}", lang.t("hub.certs.nss_skipped"));
                kind = Kind::Warn;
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
                    kind = Kind::Warn;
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
            Some(key) => self.lang().t(key).to_owned(),
            None => format!("{} {err}", self.lang().t("hub.main.failed_prefix")),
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
                for pick in github::CURATED {
                    out.push(github::latest(pick.repo).await);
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
            Some(key) => self.lang().t(key).to_owned(),
            None => format!("{} {err}", self.lang().t("hub.main.failed_prefix")),
        }
    }
}

impl koon_m3::App for App {
    type Message = Message;
    type Window = crate::HubWindow;

    fn update(&mut self, message: Message) -> Task<Message> {
        App::update(self, message)
    }

    fn sync(&self, window: &crate::HubWindow) {
        self.sync_window(window);
    }

    fn close_requested(&mut self) -> Task<Message> {
        if !self.background {
            return Task::exit();
        }
        // A running update needs this process: keep the window out of the way.
        if self.job.is_some() {
            return Task::window(WindowCommand::Minimize);
        }
        if let Err(err) = background::ensure_running() {
            tracing::warn!("cannot start the background service: {err}");
        }
        Task::exit()
    }
}

fn job_event(event: CmdEvent) -> JobEvent {
    match event {
        CmdEvent::Line(stream, line) => JobEvent::Line(stream, line),
        CmdEvent::Exited(code) => JobEvent::Exited(code),
        CmdEvent::SpawnFailed(err) => JobEvent::SpawnFailed(err),
    }
}

fn reconnecting(lang: Lang, attempt: u32) -> String {
    lang.tf(
        "hub.transfer.reconnecting",
        &[("attempt", &attempt.to_string()), ("total", &koon_sys::supervise::MAX_RESTARTS.to_string())],
    )
}

async fn pick_file(
    title: &'static str,
    filter: &'static str,
    extensions: &'static [&'static str],
) -> Option<std::path::PathBuf> {
    rfd::AsyncFileDialog::new()
        .set_title(title)
        .add_filter(filter, extensions)
        .pick_file()
        .await
        .map(|f| f.path().to_path_buf())
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
