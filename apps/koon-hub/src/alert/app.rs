//! The error dialog window (`koon-hub --alert`).

use std::time::Duration;

use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Alignment, Element, Font, Length, Subscription, Task, Theme};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{SIZE_MONO, body, caption, title};
use koon_ui::{
    BadgeKind, LogBuffer, LogStream, accent_button, banner, confirm_card, ghost_button, modal, spinner,
    status_badge,
};

use super::model::{self, Action, Failure, Payload, Scope};
use crate::backend::{self, CmdEvent, CommandSpec, Tools};
use crate::bootc::{Engine, SystemImage};
use crate::health::disk::{self, Filesystem, Severity};
use crate::recipes::{self, SecureBootOutcome};
use koon_i18n::Lang;

const SPINNER_INTERVAL: Duration = Duration::from_millis(90);
/// Exit status of `pkexec` when the user closes the password prompt.
pub const PKEXEC_DISMISSED: i32 = 126;

#[derive(Debug, Clone)]
pub enum Message {
    Accent(koon_ui::ThemePalette),
    SystemLoaded(Option<Result<SystemImage, String>>),
    JournalLoaded(String),
    Press(Action),
    ConfirmRollback,
    CancelRollback,
    Job((u64, CmdEvent)),
    Verified(bool),
    /// The cleanup's exit code and the filesystem afterwards.
    SpaceMeasured(i32, Option<Filesystem>),
    Opened(Result<(), String>),
    PerformanceOpened(Result<(), String>),
    ToggleDetails,
    CopyLog,
    Reboot,
    RebootRequested(Result<(), String>),
    Spin,
}

pub struct App {
    accent: koon_ui::Accent,
    lang: Lang,
    payload: Payload,
    dry_run: bool,
    tools: Tools,
    /// `None` until read.
    system: Option<Option<Result<SystemImage, String>>>,
    log: LogBuffer,
    details_open: bool,
    copied: bool,
    confirming: bool,
    next_job_id: u64,
    job: Option<(u64, Action, CommandSpec)>,
    verifying: bool,
    /// The last action fixed the problem; only closing is left.
    resolved: bool,
    offer_reboot: bool,
    /// What `koon-secureboot` reported.
    secure_boot: Option<SecureBootOutcome>,
    status: Option<(BadgeKind, String)>,
    spin: usize,
}

impl App {
    pub fn new(payload: Payload, lang: Lang, dry_run: bool) -> (Self, Task<Message>) {
        let tools = Tools::detect();
        let mut log = LogBuffer::default();
        for line in payload.log.lines() {
            log.push(LogStream::Stdout, line);
        }

        let journal = match &payload.failure {
            Failure::UnitFailed { unit, scope } if payload.log.is_empty() => {
                let (unit, scope): (String, Scope) = (unit.clone(), *scope);
                Task::perform(async move { model::journal(&unit, scope).await }, Message::JournalLoaded)
            }
            Failure::GpuDriver { .. } if payload.log.is_empty() => {
                Task::perform(model::gpu_journal(), Message::JournalLoaded)
            }
            _ => Task::none(),
        };
        let boot = Task::batch([Task::perform(backend::system_image(tools), Message::SystemLoaded), journal]);

        let app = Self {
            accent: koon_ui::Accent::load(),
            lang,
            payload,
            dry_run,
            tools,
            system: None,
            log,
            details_open: false,
            copied: false,
            confirming: false,
            next_job_id: 0,
            job: None,
            verifying: false,
            resolved: false,
            offer_reboot: false,
            secure_boot: None,
            status: None,
            spin: 0,
        };
        (app, boot)
    }

    pub fn window_title(&self) -> String {
        format!("Kōon Hub — {}", self.payload.failure.title(self.lang))
    }

    pub fn theme(&self) -> Theme {
        self.accent.theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![koon_ui::accent_subscription().map(Message::Accent)];
        if let Some((id, _, spec)) = &self.job {
            subs.push(Subscription::run_with((*id, spec.clone()), backend::job_stream).map(Message::Job));
        }
        if self.job.is_some() || self.verifying {
            subs.push(iced::time::every(SPINNER_INTERVAL).map(|_| Message::Spin));
        }
        Subscription::batch(subs)
    }

    fn image(&self) -> Option<&SystemImage> {
        self.system.as_ref()?.as_ref()?.as_ref().ok()
    }

    fn engine(&self) -> Option<Engine> {
        let layered = self.image().is_some_and(|i| i.layered);
        Engine::select(self.tools.bootc, self.tools.rpm_ostree, layered)
            // A dry run simulates an atomic system on machines without one.
            .or(self.dry_run.then_some(Engine::Bootc))
    }

    fn can_rollback(&self) -> bool {
        match self.image() {
            Some(image) => image.can_rollback(),
            None => self.dry_run && self.system.is_some(),
        }
    }

    /// The program an action needs that is not installed here. A dry run
    /// simulates it.
    fn missing_tool(&self, action: Action) -> Option<&'static str> {
        let (tool, present) = match action {
            Action::PowerSaver => ("powerprofilesctl", self.tools.powerprofilesctl),
            Action::EnrollKey => ("ujust", self.tools.ujust),
            Action::RebuildDriver => ("akmods", self.tools.akmods),
            _ => return None,
        };
        (!present && !self.dry_run).then_some(tool)
    }

    fn command_for(&self, action: Action) -> Option<CommandSpec> {
        if self.missing_tool(action).is_some() {
            return None;
        }
        self.payload.failure.command(action, self.engine(), backend::elevate)
    }

    /// The failure's actions that make sense here: editions without
    /// `koon-perf` or power profiles do not show their buttons.
    fn actions(&self) -> Vec<Action> {
        let mut actions = self.payload.failure.actions(self.can_rollback());
        actions.retain(|action| match action {
            Action::PowerSaver => self.tools.powerprofilesctl || self.dry_run,
            Action::OpenPerformance => self.tools.koon_perf || self.dry_run,
            _ => true,
        });
        actions
    }

    fn open_performance(&mut self) -> Task<Message> {
        if !self.idle() {
            return Task::none();
        }
        if self.dry_run {
            let line = "[dry run] would open Kōon Performance";
            println!("{line}");
            self.log.info(line);
            self.details_open = true;
            return Task::none();
        }
        Task::perform(async { backend::open_performance() }, Message::PerformanceOpened)
    }

    fn show_mok_steps(&self) -> bool {
        self.secure_boot == Some(SecureBootOutcome::Queued)
    }

    fn idle(&self) -> bool {
        self.job.is_none() && !self.verifying
    }

    fn set_status(&mut self, kind: BadgeKind, key: &str) {
        self.status = Some((kind, self.lang.t(key).to_owned()));
    }

    fn start(&mut self, action: Action) -> Task<Message> {
        let Some(spec) = self.command_for(action).filter(|_| self.idle()) else { return Task::none() };
        self.copied = false;
        self.secure_boot = None;
        if self.dry_run {
            let line = format!("[dry run] would run: {}", spec.display());
            println!("{line}");
            self.log.info(line);
            self.details_open = true;
            self.set_status(BadgeKind::Info, "hub.alert.dry_run_nothing_was_changed");
            return Task::none();
        }
        self.log.info(format!("$ {}", spec.display()));
        self.details_open = true;
        self.status = None;
        self.next_job_id += 1;
        self.job = Some((self.next_job_id, action, spec));
        Task::none()
    }

    fn open_maintenance(&mut self) -> Task<Message> {
        if !self.idle() {
            return Task::none();
        }
        if self.dry_run {
            let line = "[dry run] would open Kōon Hub on System & Maintenance";
            println!("{line}");
            self.log.info(line);
            self.details_open = true;
            return Task::none();
        }
        Task::perform(backend::open_maintenance(), Message::Opened)
    }

    fn space_measured(&mut self, code: i32, filesystem: Option<Filesystem>) {
        self.verifying = false;
        let cleanup = match code {
            0 => "",
            PKEXEC_DISMISSED => self.lang.t("hub.alert.log_cleanup_was_skipped_because"),
            _ => self.lang.t("hub.alert.some_cleanup_steps_failed_see"),
        };
        let Some(fs) = filesystem else {
            let text = self.lang.t("hub.alert.free_space_could_not_be");
            self.status = Some((BadgeKind::Warn, format!("{cleanup}{text}")));
            return;
        };
        let severity = disk::severity(fs.avail, fs.size);
        if let Failure::LowDiskSpace { free_bytes, critical, .. } = &mut self.payload.failure {
            *free_bytes = fs.avail;
            *critical = severity == Some(Severity::Critical);
        }
        self.resolved = severity.is_none();
        let (kind, key) = if self.resolved {
            (BadgeKind::Ok, "hub.alert.there_is_enough_free_space")
        } else {
            (BadgeKind::Warn, "hub.alert.space_is_still_low_delete")
        };
        self.status = Some((kind, format!("{cleanup}{}", self.lang.t(key))));
    }

    fn enrolled(&mut self) {
        let (kind, key) = match self.secure_boot {
            Some(SecureBootOutcome::Queued) => {
                self.resolved = true;
                self.offer_reboot = true;
                (BadgeKind::Warn, "common.key_queued_finish_on_next")
            }
            Some(SecureBootOutcome::AlreadyEnrolled) => {
                self.offer_reboot = true;
                (BadgeKind::Info, "hub.alert.key_is_already_enrolled_reboot")
            }
            Some(SecureBootOutcome::Off) => (BadgeKind::Info, "hub.alert.secure_boot_is_off_so"),
            None => (BadgeKind::Info, "hub.alert.task_finished_without_reporting_result"),
        };
        self.set_status(kind, key);
    }

    fn finished(&mut self, action: Action, code: i32) -> Task<Message> {
        // The first step needs no password, so measure however it ended.
        if let (Action::CleanCaches, Failure::LowDiskSpace { mount, .. }) = (action, &self.payload.failure) {
            let mount = mount.clone();
            self.verifying = true;
            return Task::perform(async move { disk::read_filesystem(&mount).await }, move |fs| {
                Message::SpaceMeasured(code, fs)
            });
        }
        if code == PKEXEC_DISMISSED {
            self.set_status(BadgeKind::Idle, "hub.alert.cancelled_nothing_was_changed");
            return Task::none();
        }
        if code != 0 {
            let text = self.lang.tf("hub.alert.failed_with_exit_code", &[("code", &code.to_string())]);
            self.status = Some((BadgeKind::Err, text));
            return Task::none();
        }
        match (action, &self.payload.failure) {
            // systemctl returns before a service that crashes again does.
            (Action::RestartService, Failure::UnitFailed { unit, scope }) => {
                let (unit, scope) = (unit.clone(), *scope);
                self.verifying = true;
                return Task::perform(
                    async move {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        model::is_active(&unit, scope).await
                    },
                    Message::Verified,
                );
            }
            (Action::RollbackOs, _) => {
                self.resolved = true;
                self.offer_reboot = true;
                self.set_status(BadgeKind::Warn, "common.previous_version_will_start_at");
            }
            (Action::EnrollKey, _) => self.enrolled(),
            // It helps the hardware cool down; it does not fix the cause.
            (Action::PowerSaver, _) => self.set_status(BadgeKind::Ok, "hub.alert.power_saver_active"),
            (Action::RebuildDriver, _) => {
                self.resolved = true;
                self.offer_reboot = true;
                self.set_status(BadgeKind::Warn, "hub.alert.driver_was_rebuilt_reboot_to");
            }
            _ => {
                self.resolved = true;
                if self.payload.failure.is_os_update() {
                    self.set_status(BadgeKind::Ok, "common.update_finished_new_system_image");
                    return Task::perform(backend::system_image(self.tools), Message::SystemLoaded);
                }
                self.offer_reboot = self.show_mok_steps();
                self.set_status(BadgeKind::Ok, "hub.alert.done");
            }
        }
        Task::none()
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Accent(palette) => {
                self.accent.apply(palette);
            }
            Message::SystemLoaded(system) => {
                self.system = Some(system);
                if self.resolved && self.payload.failure.is_os_update() {
                    self.offer_reboot = self.image().is_some_and(SystemImage::reboot_required);
                }
            }
            Message::JournalLoaded(journal) => {
                for line in journal.lines() {
                    self.log.push(LogStream::Stdout, line);
                }
            }
            Message::Press(Action::Dismiss) => return iced::exit(),
            Message::Press(Action::RollbackOs) => self.confirming = self.idle(),
            Message::Press(Action::OpenMaintenance) => return self.open_maintenance(),
            Message::Press(Action::OpenPerformance) => return self.open_performance(),
            Message::Press(action) => return self.start(action),
            Message::ConfirmRollback => {
                self.confirming = false;
                return self.start(Action::RollbackOs);
            }
            Message::CancelRollback => self.confirming = false,
            Message::Job((id, event)) => {
                let Some(&(current, action, _)) = self.job.as_ref() else { return Task::none() };
                if id != current {
                    return Task::none();
                }
                let code = match event {
                    CmdEvent::Line(stream, line) => {
                        self.secure_boot = recipes::secure_boot_outcome(&line).or(self.secure_boot);
                        self.log.push(stream.into(), line);
                        return Task::none();
                    }
                    CmdEvent::Exited(code) => {
                        self.log.info(format!("Finished with exit code {code}"));
                        code
                    }
                    CmdEvent::SpawnFailed(err) => {
                        self.log.push(LogStream::Stderr, err);
                        -1
                    }
                };
                self.job = None;
                return self.finished(action, code);
            }
            Message::Verified(active) => {
                self.verifying = false;
                if active {
                    self.resolved = true;
                    self.set_status(BadgeKind::Ok, "hub.alert.service_is_running_again");
                } else {
                    self.set_status(BadgeKind::Err, "hub.alert.service_stopped_again_see_technical");
                }
            }
            Message::SpaceMeasured(code, filesystem) => self.space_measured(code, filesystem),
            // The hub took over.
            Message::Opened(Ok(())) => return iced::exit(),
            Message::Opened(Err(err)) | Message::PerformanceOpened(Err(err)) => {
                self.status = Some((BadgeKind::Err, err));
            }
            // The warning stays, with its advice.
            Message::PerformanceOpened(Ok(())) => {}
            Message::ToggleDetails => self.details_open = !self.details_open,
            Message::CopyLog => {
                self.copied = true;
                return iced::clipboard::write(self.log_text());
            }
            Message::Reboot => {
                if self.dry_run {
                    println!("[dry run] would run: systemctl reboot");
                    return Task::none();
                }
                return Task::perform(backend::reboot(), Message::RebootRequested);
            }
            Message::RebootRequested(Err(err)) => self.status = Some((BadgeKind::Err, err)),
            Message::RebootRequested(Ok(())) => {}
            Message::Spin => self.spin = self.spin.wrapping_add(1),
        }
        Task::none()
    }

    pub fn log_text(&self) -> String {
        self.log.lines().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    fn action_label(&self, action: Action) -> &'static str {
        let os = self.payload.failure.is_os_update();
        let key = match action {
            Action::Retry if os => "hub.alert.retry_update",
            Action::Retry => "hub.alert.retry",
            Action::RestartService => "hub.alert.restart_service",
            Action::RollbackOs => "hub.alert.rollback_os",
            Action::CleanCaches => "hub.alert.clean_caches",
            Action::OpenMaintenance => "hub.alert.open_system_maintenance",
            Action::PowerSaver => "hub.alert.use_power_saver",
            Action::OpenPerformance => "hub.alert.open_koon_performance",
            Action::EnrollKey => "hub.alert.enroll_secure_boot_key",
            Action::RebuildDriver => "hub.alert.rebuild_gpu_driver",
            Action::Dismiss if self.resolved => "common.close",
            Action::Dismiss => "hub.alert.dismiss",
        };
        self.lang.t(key)
    }

    fn actions_row(&self) -> Element<'_, Message> {
        let mut buttons = row![].spacing(spacing::SM).align_y(Alignment::Center);
        let running = self.job.as_ref().map(|(_, action, _)| *action);
        for action in self.actions() {
            let label = self.action_label(action);
            if action == Action::Dismiss {
                buttons = buttons.push(space::horizontal());
                if self.offer_reboot {
                    buttons =
                        buttons.push(accent_button(self.lang.t("common.reboot_now"), Some(Message::Reboot)));
                }
                buttons =
                    buttons.push(ghost_button(label, self.idle().then_some(Message::Press(action)), None));
            } else if running == Some(action)
                || (self.verifying && matches!(action, Action::RestartService | Action::CleanCaches))
            {
                buttons = buttons.push(ghost_button(label, None, Some(self.spin)));
            } else {
                // Which updater applies is only known once the system is read.
                let known = self.system.is_some() || !self.payload.failure.is_os_update();
                // Opening another window changes nothing, so it stays available.
                let opens = matches!(action, Action::OpenMaintenance | Action::OpenPerformance);
                let enabled = if opens {
                    self.idle()
                } else {
                    known && self.idle() && !self.resolved && self.command_for(action).is_some()
                };
                let on_press = enabled.then_some(Message::Press(action));
                buttons = if opens || action == Action::RollbackOs {
                    buttons.push(ghost_button(label, on_press, None))
                } else {
                    buttons.push(accent_button(label, on_press))
                };
            }
        }
        buttons.into()
    }

    fn details(&self) -> Element<'_, Message> {
        let chevron = if self.details_open { "▾" } else { "▸" };
        let copy =
            if self.copied { self.lang.t("hub.alert.copied") } else { self.lang.t("hub.alert.copy_log") };
        let header = row![
            button(
                row![text(chevron), body(self.lang.t("hub.alert.technical_details"))]
                    .spacing(spacing::SM)
                    .align_y(Alignment::Center)
            )
            .padding(0)
            .style(theme::link_button)
            .on_press(Message::ToggleDetails),
            space::horizontal(),
            ghost_button(copy, (!self.log.is_empty()).then_some(Message::CopyLog), None),
        ]
        .align_y(Alignment::Center);

        if !self.details_open {
            return header.into();
        }

        let mut meta = Vec::new();
        if let Some(subject) = self.payload.failure.subject() {
            meta.push(subject.to_owned());
        }
        if let Some(code) = self.payload.exit_code {
            meta.push(format!("exit code {code}"));
        }
        let content = if self.log.is_empty() {
            self.lang.t("hub.alert.no_output_was_recorded").to_owned()
        } else {
            self.log_text()
        };
        let output = container(
            scrollable(
                container(text(content).font(Font::MONOSPACE).size(SIZE_MONO))
                    .padding(spacing::SM)
                    .width(Length::Fill),
            )
            .anchor_bottom()
            .style(theme::scrollbar)
            .height(Length::Fixed(240.0)),
        )
        .style(theme::sunken)
        .width(Length::Fill);

        column![header, caption(meta.join(" · ")), output].spacing(spacing::SM).into()
    }

    pub fn view(&self) -> Element<'_, Message> {
        let badge = if self.resolved {
            status_badge(BadgeKind::Ok, self.lang.t("hub.alert.resolved"))
        } else {
            status_badge(BadgeKind::Err, self.lang.t("hub.alert.problem"))
        };
        let mut page = column![
            row![badge, space::horizontal(), caption(self.payload.failure.subject().unwrap_or(""))]
                .align_y(Alignment::Center),
            title(self.payload.failure.title(self.lang)),
            body(self.payload.failure.explanation(self.lang)),
        ]
        .spacing(spacing::MD);
        if let Some(detail) = self.payload.failure.detail(self.lang) {
            page = page.push(body(detail));
        }
        let actions = self.actions();
        if let Some(tool) = actions.into_iter().find_map(|a| self.missing_tool(a)) {
            page = page.push(caption(format!("`{tool}` {}", self.lang.t("hub.alert.is_not_installed"))));
        }

        if self.job.is_some() || self.verifying {
            page = page.push(caption(format!("{} {}", spinner(self.spin), self.lang.t("hub.alert.working"))));
        }
        if let Some((kind, message)) = &self.status {
            page = page.push(banner(*kind, message.as_str(), None::<Message>));
        }
        if self.show_mok_steps() {
            let steps = recipes::mok_steps(self.lang);
            page = page.push(
                column(steps.into_iter().enumerate().map(|(i, s)| body(format!("{}. {s}", i + 1)).into()))
                    .spacing(spacing::XS),
            );
        }
        page = page.push(self.actions_row()).push(self.details());

        let base = scrollable(container(page).padding(spacing::XL).width(Length::Fill))
            .style(theme::scrollbar)
            .width(Length::Fill)
            .height(Length::Fill);

        let dialog = self.confirming.then(|| {
            confirm_card(
                self.lang.t("common.go_back_to_previous_version"),
                crate::app::rollback_explanation(self.lang),
                self.lang.t("common.cancel"),
                self.lang.t("common.roll_back"),
                Message::CancelRollback,
                Message::ConfirmRollback,
            )
        });
        modal(base, dialog, Message::CancelRollback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{assert_shows, click, snapshot};
    use iced::Size;

    const SIZE: Size = Size::new(640.0, 600.0);
    const OS_UPDATE: &str = include_str!("../../testdata/os-update.json");
    const BLUETOOTH: &str = include_str!("../../testdata/bluetooth.json");
    const PIPEWIRE: &str = include_str!("../../testdata/pipewire.json");
    const LOW_DISK: &str = include_str!("../../testdata/low-disk.json");
    const SECURE_BOOT: &str = include_str!("../../testdata/nvidia-secureboot.json");
    const GPU_DRIVER: &str = include_str!("../../testdata/nvidia-driver.json");
    const OVERHEATING: &str = include_str!("../../testdata/cpu-overheating.json");
    const MEMORY: &str = include_str!("../../testdata/memory-pressure.json");
    const DRIVE: &str = include_str!("../../testdata/drive-health.json");

    /// A dry-run dialog on a machine without bootc or rpm-ostree.
    fn dialog(json: &str, lang: Lang) -> App {
        let (mut app, _) = App::new(Payload::parse(json).unwrap(), lang, true);
        app.tools = Tools::default();
        let _ = app.update(Message::SystemLoaded(None));
        app
    }

    /// Clicks `label` and applies whatever messages that produced.
    fn press(app: &mut App, label: &str) -> usize {
        let messages = click(app.view(), SIZE, label);
        let count = messages.len();
        for message in messages {
            let _ = app.update(message);
        }
        count
    }

    #[test]
    fn os_update_dialog_retries_and_rolls_back() {
        let mut app = dialog(OS_UPDATE, Lang::En);
        assert_shows(app.view(), SIZE, "Background OS update failed");
        snapshot(app.view(), SIZE, &app.theme(), "alert-os-update");

        assert_eq!(press(&mut app, "Retry Update"), 1);
        assert!(app.log_text().ends_with("bootc upgrade"), "{}", app.log_text());
        assert!(app.job.is_none(), "a dry run starts nothing");

        // Rollback asks first.
        assert_eq!(press(&mut app, "Rollback OS"), 1);
        assert!(app.confirming);
        assert!(!app.log_text().contains("koon-rollback"));
        snapshot(app.view(), SIZE, &app.theme(), "alert-rollback-confirm");
        press(&mut app, "Cancel");
        assert!(!app.confirming && !app.log_text().contains("koon-rollback"));
        press(&mut app, "Rollback OS");
        press(&mut app, "Roll Back");
        assert!(app.log_text().ends_with("koon-rollback bootc rollback"), "{}", app.log_text());
    }

    #[test]
    fn service_dialogs_restart_the_right_manager() {
        let mut app = dialog(BLUETOOTH, Lang::En);
        assert_shows(app.view(), SIZE, "Bluetooth stopped working");
        press(&mut app, "Restart Service");
        assert!(app.log_text().ends_with("systemctl restart bluetooth.service"), "{}", app.log_text());
        assert!(!app.log_text().contains("--user"));

        let mut app = dialog(PIPEWIRE, Lang::En);
        press(&mut app, "Restart Service");
        assert!(app.log_text().ends_with("systemctl --user restart pipewire.service"));
        assert!(!app.log_text().contains("pkexec systemctl"));
    }

    #[test]
    fn details_copy_and_dismiss() {
        let mut app = dialog(BLUETOOTH, Lang::En);
        assert!(!app.details_open);
        press(&mut app, "Technical Details");
        assert!(app.details_open);
        snapshot(app.view(), SIZE, &app.theme(), "alert-bluetooth-details");
        press(&mut app, "Copy Log");
        assert!(app.copied);
        assert!(app.log_text().contains("Failed to access management interface"));
        assert!(matches!(click(app.view(), SIZE, "Dismiss").as_slice(), [Message::Press(Action::Dismiss)]));
    }

    fn filesystem(avail: u64) -> Filesystem {
        Filesystem { source: "/dev/sda3".into(), size: 100 * disk::GIB, avail, path: "/sysroot".into() }
    }

    #[test]
    fn low_disk_dialog_cleans_and_opens_maintenance() {
        let mut app = dialog(LOW_DISK, Lang::En);
        assert_shows(app.view(), SIZE, "Disk space is critically low");
        assert_shows(app.view(), SIZE, "Free space on /sysroot: 1.5 GB");
        snapshot(app.view(), SIZE, &app.theme(), "alert-low-disk");

        assert_eq!(press(&mut app, "Clean Caches"), 1);
        assert!(app.log_text().contains("flatpak uninstall --unused -y"), "{}", app.log_text());
        assert!(app.log_text().ends_with("journalctl --vacuum-size=200M"), "{}", app.log_text());
        assert_eq!(press(&mut app, "Open System & Maintenance"), 1);
        assert!(app.log_text().ends_with("System & Maintenance"));
        assert!(matches!(click(app.view(), SIZE, "Dismiss").as_slice(), [Message::Press(Action::Dismiss)]));

        let app = dialog(LOW_DISK, Lang::Tr);
        assert_shows(app.view(), SIZE, "Disk alanı kritik düzeyde az");
        snapshot(app.view(), SIZE, &app.theme(), "alert-low-disk-tr");
    }

    #[test]
    fn cleanup_reports_the_space_left() {
        let mut app = dialog(LOW_DISK, Lang::En);
        let status = |app: &App| app.status.clone().unwrap().1;

        let _ = app.finished(Action::CleanCaches, PKEXEC_DISMISSED);
        assert!(app.verifying, "measures even after a closed password prompt");
        let _ = app.update(Message::SpaceMeasured(PKEXEC_DISMISSED, Some(filesystem(3 * disk::GIB))));
        assert!(!app.resolved && !app.verifying);
        assert!(status(&app).starts_with("The log cleanup was skipped"), "{}", status(&app));
        assert_shows(app.view(), SIZE, "Free space on /sysroot: 3.0 GB");
        assert_shows(app.view(), SIZE, "Disk space is running low");

        let _ = app.update(Message::SpaceMeasured(0, Some(filesystem(40 * disk::GIB))));
        assert!(app.resolved);
        assert_eq!(status(&app), "There is enough free space now.");
        assert!(click(app.view(), SIZE, "Clean Caches").is_empty());
        assert_eq!(click(app.view(), SIZE, "Open System & Maintenance").len(), 1);
    }

    #[test]
    fn secure_boot_dialog_enrols_the_key() {
        let mut app = dialog(SECURE_BOOT, Lang::En);
        assert_shows(app.view(), SIZE, "Secure Boot blocked the NVIDIA driver");
        snapshot(app.view(), SIZE, &app.theme(), "alert-secure-boot");
        assert_eq!(press(&mut app, "Enroll Secure Boot Key"), 1);
        assert!(app.log_text().ends_with("ujust koon-secureboot"), "{}", app.log_text());

        app.secure_boot = Some(SecureBootOutcome::AlreadyEnrolled);
        let _ = app.finished(Action::EnrollKey, 0);
        assert!(!app.resolved && app.offer_reboot);
        app.secure_boot = Some(SecureBootOutcome::Queued);
        let _ = app.finished(Action::EnrollKey, 0);
        assert!(app.resolved);
        assert_shows(app.view(), SIZE, "Reboot Now");
        snapshot(app.view(), SIZE, &app.theme(), "alert-secure-boot-queued");

        // Without `ujust` a real dialog cannot offer it.
        app.dry_run = false;
        app.resolved = false;
        assert!(app.command_for(Action::EnrollKey).is_none());
        assert_shows(app.view(), SIZE, "`ujust` is not installed");
    }

    #[test]
    fn driver_dialog_rebuilds_or_rolls_back() {
        let mut app = dialog(GPU_DRIVER, Lang::En);
        assert_shows(app.view(), SIZE, "There is a problem with the NVIDIA driver");
        snapshot(app.view(), SIZE, &app.theme(), "alert-gpu-driver");
        assert_eq!(press(&mut app, "Rebuild GPU Driver"), 1);
        assert!(app.log_text().ends_with("akmods --force"), "{}", app.log_text());
        press(&mut app, "Rollback OS");
        press(&mut app, "Roll Back");
        assert!(app.log_text().ends_with("koon-rollback bootc rollback"), "{}", app.log_text());
        let _ = app.finished(Action::RebuildDriver, 0);
        assert!(app.resolved && app.offer_reboot);

        let mut app = dialog(GPU_DRIVER, Lang::Tr);
        snapshot(app.view(), SIZE, &app.theme(), "alert-gpu-driver-tr");
        assert_eq!(press(&mut app, "Ekran Kartı Sürücüsünü Derle"), 1);
    }

    #[test]
    fn overheating_dialog_offers_power_saver_and_performance() {
        let mut app = dialog(OVERHEATING, Lang::En);
        assert_shows(app.view(), SIZE, "The processor is overheating");
        assert_shows(app.view(), SIZE, "CPU temperature: 96 °C");
        snapshot(app.view(), SIZE, &app.theme(), "alert-overheating");
        assert_eq!(press(&mut app, "Use Power Saver"), 1);
        assert!(app.log_text().ends_with("powerprofilesctl set power-saver"), "{}", app.log_text());
        assert_eq!(press(&mut app, "Open Kōon Performance"), 1);
        assert!(app.log_text().ends_with("would open Kōon Performance"));

        // Switching profiles is not reported as having fixed it.
        let _ = app.finished(Action::PowerSaver, 0);
        assert!(!app.resolved);
        assert!(app.status.as_ref().unwrap().1.starts_with("Power Saver is on."));

        // A real dialog without koon-perf or power profiles hides both.
        app.dry_run = false;
        assert_eq!(app.actions(), [Action::Dismiss]);
        app.tools.koon_perf = true;
        assert_eq!(app.actions(), [Action::OpenPerformance, Action::Dismiss]);

        let app = dialog(OVERHEATING, Lang::Tr);
        assert_shows(app.view(), SIZE, "İşlemci aşırı ısınıyor");
        snapshot(app.view(), SIZE, &app.theme(), "alert-overheating-tr");
    }

    #[test]
    fn memory_and_drive_dialogs() {
        let mut app = dialog(MEMORY, Lang::En);
        assert_shows(app.view(), SIZE, "Memory is almost full");
        press(&mut app, "Technical Details");
        assert!(app.log_text().contains("firefox"));
        snapshot(app.view(), SIZE, &app.theme(), "alert-memory");

        let app = dialog(DRIVE, Lang::En);
        assert_shows(app.view(), SIZE, "Drive health warning");
        assert_shows(app.view(), SIZE, "Example SSD 1TB");
        assert_eq!(app.actions(), [Action::Dismiss]);
        snapshot(app.view(), SIZE, &app.theme(), "alert-drive");
    }

    #[test]
    fn turkish_dialog() {
        let mut app = dialog(OS_UPDATE, Lang::Tr);
        assert_shows(app.view(), SIZE, "Arka plan sistem güncellemesi başarısız oldu");
        press(&mut app, "Teknik Ayrıntılar");
        snapshot(app.view(), SIZE, &app.theme(), "alert-os-update-tr");
        press(&mut app, "Güncellemeyi Yeniden Dene");
        assert!(app.log_text().ends_with("bootc upgrade"));
    }

    #[test]
    fn os_actions_wait_for_the_system_state() {
        let (mut app, _) = App::new(Payload::parse(OS_UPDATE).unwrap(), Lang::En, true);
        app.tools = Tools::default();
        assert!(click(app.view(), SIZE, "Retry Update").is_empty());
        let _ = app.update(Message::SystemLoaded(None));
        assert_eq!(click(app.view(), SIZE, "Retry Update").len(), 1);
    }

    #[test]
    fn dismissed_password_prompt_is_not_an_error() {
        let mut app = dialog(BLUETOOTH, Lang::En);
        let _ = app.finished(Action::RestartService, PKEXEC_DISMISSED);
        assert!(matches!(app.status, Some((BadgeKind::Idle, _))));
        assert!(!app.resolved);
    }
}
