//! koon-hub: system updates, Kōon setup recipes and the gaming stack.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::{Stream, StreamExt};
use iced::widget::{column, container, row, scrollable, space};
use iced::{Alignment, Element, Length, Subscription, Task, Theme};
use koon_ipc::{HubHandle, SystemStatus};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption, heading, title};
use koon_ui::{
    BadgeKind, LogBuffer, LogStream, accent_button, banner, ghost_button, glass_card_with, log_viewer,
    spinner, status_badge, toggle_row,
};

use crate::backend::{
    self, CmdEvent, CommandSpec, Component, GamingStatus, Install, KOON_JUSTFILE, Tools, UpdateCheck,
};
use crate::parsers::{JustRecipe, OstreeStatus};

const SPINNER_INTERVAL: Duration = Duration::from_millis(90);

/// The Kōon setup recipes offered as one-click cards.
///
/// Recipes with `privileged: true` run as `pkexec ujust <name>` (as root);
/// the rest run as the user and escalate internally where needed, so
/// user-scope steps (services, config in `$HOME`) apply to the right account.
const RECIPES: [RecipeDef; 3] = [
    RecipeDef {
        name: "setup-gaming",
        title: "Gaming Setup",
        fallback: "Installs and configures Steam, GameMode, MangoHud and gaming tweaks.",
        privileged: false,
    },
    RecipeDef {
        name: "setup-codecs",
        title: "Multimedia Codecs",
        fallback: "Enables full hardware-accelerated video decoding and proprietary codecs.",
        privileged: false,
    },
    RecipeDef {
        name: "koon-audio-eq",
        title: "Audio EQ",
        fallback: "Installs the Kōon system-wide PipeWire parametric equalizer.",
        privileged: false,
    },
];

struct RecipeDef {
    name: &'static str,
    title: &'static str,
    fallback: &'static str,
    privileged: bool,
}

impl RecipeDef {
    fn command(&self, elevate: impl Fn(CommandSpec) -> CommandSpec) -> CommandSpec {
        let spec = CommandSpec::new("ujust", &[self.name]);
        if self.privileged { elevate(spec) } else { spec }
    }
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
    Recipe(usize),
    Install(Component),
}

impl JobKind {
    fn target(&self) -> LogTarget {
        match self {
            Self::UpgradeOs | Self::UpdateFlatpak => LogTarget::Updates,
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
    fn badge(self) -> (BadgeKind, String) {
        match self {
            Self::Idle => (BadgeKind::Idle, "Ready".into()),
            Self::Running => (BadgeKind::Info, "Running".into()),
            Self::Succeeded => (BadgeKind::Ok, "Done".into()),
            Self::Failed(code) => (BadgeKind::Err, format!("Failed ({code})")),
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
    CheckUpdates,
    UpdatesChecked(Box<UpdateCheck>),
    RecipesLoaded(Option<Vec<JustRecipe>>),
    RefreshGaming,
    GamingLoaded(GamingStatus),
    Start(JobKind),
    Job((u64, CmdEvent)),
    ToggleLog(LogTarget),
    ClearLog(LogTarget),
    ToggleComponent(Component, bool),
    ComponentToggled(Component, Result<String, String>),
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
    next_job_id: u64,
    job: Option<Job>,
    spin: usize,
    notice: Option<(BadgeKind, String)>,

    // System updates
    checking: bool,
    ostree: Option<Result<OstreeStatus, String>>,
    os_update: Option<Result<Option<bool>, String>>,
    flatpak: Option<Result<Vec<String>, String>>,
    last_checked: Option<u64>,
    updates_log: LogBuffer,
    updates_log_open: bool,
    upgrade_state: RunState,
    flatpak_state: RunState,

    // Setup recipes
    recipes: Vec<RecipeCard>,

    // Gaming stack
    gaming: Option<GamingStatus>,
    gaming_busy: Option<Component>,
    gaming_log: LogBuffer,
    gaming_log_open: bool,
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        let tools = Tools::detect();
        let recipes = RECIPES
            .iter()
            .map(|_| RecipeCard {
                available: Err("Checking…".into()),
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
            next_job_id: 0,
            job: None,
            spin: 0,
            notice: None,
            checking: true,
            ostree: None,
            os_update: None,
            flatpak: None,
            last_checked: None,
            updates_log: LogBuffer::default(),
            updates_log_open: false,
            upgrade_state: RunState::Idle,
            flatpak_state: RunState::Idle,
            recipes,
            gaming: None,
            gaming_busy: None,
            gaming_log: LogBuffer::default(),
            gaming_log_open: false,
        };

        let boot = Task::batch([
            Task::perform(HubHandle::serve(), Message::IpcReady),
            Task::perform(backend::check_updates(tools), |c| Message::UpdatesChecked(Box::new(c))),
            Task::perform(backend::koon_recipes(), Message::RecipesLoaded),
            Task::perform(backend::gaming_status(tools), Message::GamingLoaded),
        ]);
        (app, boot)
    }

    pub fn theme(&self) -> Theme {
        self.accent.theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = Vec::new();
        if let Some(job) = &self.job {
            subs.push(Subscription::run_with((job.id, job.spec.clone()), job_stream).map(Message::Job));
        }
        if self.job.is_some() || self.checking || self.gaming_busy.is_some() {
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
            JobKind::UpgradeOs => self.upgrade_state = state,
            JobKind::UpdateFlatpak => self.flatpak_state = state,
            JobKind::Recipe(i) => self.recipes[*i].state = state,
            JobKind::Install(_) => {}
        }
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
                        Err("`ujust` is not installed".into())
                    } else if parsed.is_none() {
                        Err(format!("{KOON_JUSTFILE} not found"))
                    } else if found.is_none() {
                        Err(format!("Recipe `{}` not found in {KOON_JUSTFILE}", def.name))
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
            Message::Start(kind) => {
                if self.job.is_some() {
                    return Task::none();
                }
                let Some(spec) = self.command_for(&kind) else { return Task::none() };
                self.next_job_id += 1;
                let target = kind.target();
                let (log, open) = self.log_mut(target);
                log.info(format!("$ {}", spec.display()));
                *open = true;
                self.set_run_state(&kind, RunState::Running);
                self.job = Some(Job { id: self.next_job_id, kind, spec });
                self.publish_busy()
            }
            Message::Job((id, event)) => {
                let Some(job) = self.job.as_ref().filter(|j| j.id == id) else { return Task::none() };
                let (kind, target) = (job.kind.clone(), job.kind.target());
                let code = match event {
                    CmdEvent::Line(stream, line) => {
                        self.log_mut(target).0.push(stream.into(), line);
                        return Task::none();
                    }
                    CmdEvent::Exited(code) => {
                        self.log_mut(target).0.info(format!("Finished with exit code {code}"));
                        code
                    }
                    CmdEvent::SpawnFailed(err) => {
                        self.log_mut(target).0.push(LogStream::Stderr, err);
                        -1
                    }
                };
                self.job = None;
                self.set_run_state(
                    &kind,
                    if code == 0 { RunState::Succeeded } else { RunState::Failed(code) },
                );
                self.after_job(&kind, code)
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
            Message::Reboot => Task::perform(
                async {
                    backend::run_ok("systemctl", &["reboot"], Duration::from_secs(30))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                },
                Message::RebootRequested,
            ),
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
            JobKind::UpgradeOs => {
                self.tools.rpm_ostree.then(|| backend::elevate(CommandSpec::new("rpm-ostree", &["upgrade"])))
            }
            JobKind::UpdateFlatpak => {
                self.tools.flatpak.then(|| CommandSpec::new("flatpak", &["update", "-y", "--noninteractive"]))
            }
            JobKind::Recipe(i) => {
                let card = self.recipes.get(*i)?;
                card.available.is_ok().then(|| RECIPES[*i].command(backend::elevate))
            }
            JobKind::Install(c) => backend::install_command(*c, self.tools),
        }
    }

    fn after_job(&mut self, kind: &JobKind, code: i32) -> Task<Message> {
        let mut tasks = vec![self.publish_busy()];
        match kind {
            JobKind::UpgradeOs | JobKind::UpdateFlatpak => {
                tasks.push(Task::done(Message::CheckUpdates));
            }
            JobKind::Install(c) => {
                if code == 0 && *c != Component::Steam {
                    self.notice = Some((
                        BadgeKind::Warn,
                        format!("{} was layered onto the OS image — reboot to start using it.", c.label()),
                    ));
                }
                tasks.push(Task::done(Message::RefreshGaming));
                tasks.push(Task::done(Message::CheckUpdates));
            }
            JobKind::Recipe(_) => {
                tasks.push(Task::done(Message::RefreshGaming));
                tasks.push(Task::done(Message::CheckUpdates));
            }
        }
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
            reboot_required: ostree.is_some_and(OstreeStatus::reboot_required),
            last_checked_unix: self.last_checked.unwrap_or(0),
            booted_version: ostree
                .and_then(|s| s.booted())
                .and_then(|d| d.version.clone())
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

        let mut page = column![header].spacing(spacing::LG);
        if let Some((kind, text)) = &self.notice {
            page = page.push(banner(*kind, text.as_str(), Some(Message::DismissNotice)));
        }
        page = page.push(self.updates_card()).push(self.recipes_card()).push(self.gaming_card());

        scrollable(container(page).padding(spacing::XL).width(Length::Fill))
            .style(theme::scrollbar)
            .height(Length::Fill)
            .into()
    }

    fn busy_frame(&self, active: bool) -> Option<usize> {
        active.then_some(self.spin)
    }

    fn updates_card(&self) -> Element<'_, Message> {
        let status = self.system_status();
        let idle = self.job.is_none();
        let ostree = self.ostree.as_ref();

        let badge = if self.checking {
            status_badge(BadgeKind::Info, format!("{} Checking", spinner(self.spin)))
        } else if status.reboot_required {
            status_badge(BadgeKind::Warn, "Reboot pending")
        } else if status.total_pending() > 0 {
            let n = status.total_pending();
            status_badge(BadgeKind::Info, format!("{n} update{}", if n == 1 { "" } else { "s" }))
        } else if self.last_checked.is_some() {
            status_badge(BadgeKind::Ok, "Up to date")
        } else {
            status_badge(BadgeKind::Idle, "Not checked")
        };

        // --- OS row
        let (os_detail, os_badge) = match (ostree, &self.os_update) {
            _ if !self.tools.rpm_ostree => (
                "rpm-ostree not found — not an image-based system".to_owned(),
                status_badge(BadgeKind::Idle, "Unavailable"),
            ),
            (None, _) => ("Reading deployment…".to_owned(), status_badge(BadgeKind::Idle, "…")),
            (Some(Err(err)), _) => (err.clone(), status_badge(BadgeKind::Err, "Error")),
            (Some(Ok(s)), update) => {
                let booted = s.booted();
                let detail = format!(
                    "{} · {}",
                    booted.and_then(|d| d.version.as_deref()).unwrap_or("unknown version"),
                    booted.map_or("unknown origin", |d| d.origin.as_str())
                );
                let badge = if s.reboot_required() {
                    let staged = s.staged().and_then(|d| d.version.as_deref()).unwrap_or("new deployment");
                    status_badge(BadgeKind::Warn, format!("{staged} staged"))
                } else {
                    match update {
                        Some(Ok(Some(true))) => status_badge(BadgeKind::Info, "Update available"),
                        Some(Ok(Some(false))) => status_badge(BadgeKind::Ok, "Up to date"),
                        Some(Ok(None)) | None => status_badge(BadgeKind::Idle, "Unknown"),
                        Some(Err(_)) => status_badge(BadgeKind::Warn, "Check failed"),
                    }
                };
                (detail, badge)
            }
        };

        // --- Flatpak row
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

        let item = |name: &'static str, detail: String, badge: Element<'static, Message>| {
            container(
                row![column![body(name), caption(detail)].spacing(2), space::horizontal(), badge]
                    .spacing(spacing::MD)
                    .align_y(Alignment::Center),
            )
            .padding([10, 14])
            .style(theme::panel)
        };

        let upgrading = matches!(self.job, Some(Job { kind: JobKind::UpgradeOs, .. }));
        let flatpaking = matches!(self.job, Some(Job { kind: JobKind::UpdateFlatpak, .. }));
        let os_pending = matches!(self.os_update, Some(Ok(Some(true))));
        let fp_pending = status.pending_flatpak_updates > 0;

        let mut actions = row![
            ghost_button(
                "Check for updates",
                (idle && !self.checking).then_some(Message::CheckUpdates),
                self.busy_frame(self.checking)
            ),
            space::horizontal(),
        ]
        .spacing(spacing::SM)
        .align_y(Alignment::Center);
        if status.reboot_required {
            actions = actions.push(ghost_button("Reboot now", idle.then_some(Message::Reboot), None));
        }
        actions = actions
            .push(if upgrading {
                ghost_button("Upgrading OS", None, self.busy_frame(true))
            } else {
                accent_button(
                    if os_pending { "Upgrade OS" } else { "Upgrade OS anyway" },
                    (idle && self.tools.rpm_ostree).then_some(Message::Start(JobKind::UpgradeOs)),
                )
            })
            .push(if flatpaking {
                ghost_button("Updating apps", None, self.busy_frame(true))
            } else {
                accent_button(
                    "Update Flatpaks",
                    (idle
                        && self.tools.flatpak
                        && (fp_pending || self.flatpak.is_none() || matches!(self.flatpak, Some(Err(_)))))
                    .then_some(Message::Start(JobKind::UpdateFlatpak)),
                )
            });

        let mut content =
            column![item("Kōon OS", os_detail, os_badge), item("Flatpak apps", fp_detail, fp_badge),]
                .spacing(spacing::SM);
        if status.reboot_required {
            content = content.push(banner(
                BadgeKind::Warn,
                "A new OS deployment is staged. Reboot to start using it.",
                None::<Message>,
            ));
        }
        for (label, state) in [("OS upgrade", self.upgrade_state), ("Flatpak update", self.flatpak_state)] {
            if let RunState::Failed(code) = state {
                content = content.push(
                    caption(format!("{label} failed with exit code {code} — see output below."))
                        .color(theme::DANGER),
                );
            }
        }
        content = content.push(actions).push(log_viewer(
            &self.updates_log,
            self.updates_log_open,
            Message::ToggleLog(LogTarget::Updates),
            Some(Message::ClearLog(LogTarget::Updates)),
        ));

        glass_card_with("System Updates", Some(badge), content)
    }

    fn recipes_card(&self) -> Element<'_, Message> {
        let idle = self.job.is_none();
        let cards = RECIPES.iter().zip(&self.recipes).enumerate().map(|(i, (def, card))| {
            let running = matches!(&self.job, Some(Job { kind: JobKind::Recipe(j), .. }) if *j == i);
            let (kind, label) = match &card.available {
                Err(_) => (BadgeKind::Idle, "Unavailable".to_owned()),
                Ok(()) if running => (BadgeKind::Info, format!("{} Running", spinner(self.spin))),
                Ok(()) => card.state.badge(),
            };
            let description = card.doc.as_deref().unwrap_or(def.fallback);
            let mut col = column![
                row![heading(def.title), space::horizontal(), status_badge(kind, label)]
                    .align_y(Alignment::Center),
                caption(description),
                caption(def.command(backend::elevate).display())
                    .font(iced::Font::MONOSPACE)
                    .style(theme::accent_text),
            ]
            .spacing(spacing::SM);

            if let Err(reason) = &card.available {
                col = col.push(caption(reason.as_str()));
            }
            let button = if running {
                ghost_button("Running", None, Some(self.spin))
            } else {
                accent_button(
                    if card.state == RunState::Succeeded { "Run again" } else { "Run" },
                    (idle && card.available.is_ok()).then_some(Message::Start(JobKind::Recipe(i))),
                )
            };
            col = col.push(row![space::horizontal(), button]).push(log_viewer(
                &card.log,
                card.log_open,
                Message::ToggleLog(LogTarget::Recipe(i)),
                Some(Message::ClearLog(LogTarget::Recipe(i))),
            ));

            container(col).padding(spacing::MD).width(Length::Fill).style(theme::panel).into()
        });

        glass_card_with(
            "Kōon Setup",
            None::<Element<'_, Message>>,
            row(cards).spacing(spacing::MD).width(Length::Fill),
        )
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
                    let via = if install == Install::Flatpak { "Flatpak" } else { "Installed" };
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

/// Subscription builder: streams a job's output tagged with its id.
fn job_stream(data: &(u64, CommandSpec)) -> impl Stream<Item = (u64, CmdEvent)> + use<> {
    let (id, spec) = data.clone();
    backend::stream_command(spec).map(move |event| (id, event))
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipe_commands_respect_privilege_flag() {
        let pkexec = |spec| koon_sys::elevate_with(spec, false, true);
        for def in &RECIPES {
            let cmd = def.command(pkexec);
            if def.privileged {
                assert_eq!(cmd.display(), format!("pkexec ujust {}", def.name));
            } else {
                assert_eq!(cmd.display(), format!("ujust {}", def.name));
            }
        }
        let privileged = RecipeDef { name: "x", title: "X", fallback: "", privileged: true };
        assert_eq!(privileged.command(pkexec).display(), "pkexec ujust x");
        assert!(RECIPES.iter().any(|r| r.name == "koon-audio-eq"));
    }
}
