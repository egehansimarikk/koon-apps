//! The error dialog window (`koon-hub --alert`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use koon_m3::appearance::{Colors, Shared};
use koon_m3::{Dispatch, Kind, LogBuffer, LogModel, LogStream, Task, sync_model};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::model::{self, Action, Failure, Payload, Scope};
use crate::backend::{self, CmdEvent, CommandSpec, Tools};
use crate::bootc::{Engine, SystemImage};
use crate::health::disk::{self, Filesystem, Severity};
use crate::recipes::{self, SecureBootOutcome};
use crate::{Act, Alert, AlertWindow, ButtonStyle, LogRow, bind_shared, sync_shared};
use koon_i18n::Lang;
/// Exit status of `pkexec` when the user closes the password prompt.
pub const PKEXEC_DISMISSED: i32 = 126;

#[derive(Debug, Clone)]
pub enum Message {
    Palette(koon_ipc::ThemePalette),
    SetLang(Lang),
    NextAppearance,
    Saved,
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
    /// The window copied the log to the clipboard.
    Copied,
    Reboot,
    RebootRequested(Result<(), String>),
}

pub struct App {
    shared: Shared,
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
    status: Option<(Kind, String)>,
    /// What the window's buttons stand for, by id.
    acts: Rc<RefCell<Vec<Message>>>,
    lines: LogModel<LogRow>,
    actions: Rc<VecModel<Act>>,
    closing: Rc<VecModel<Act>>,
    steps: Rc<VecModel<SharedString>>,
}

impl App {
    pub fn new(payload: Payload, shared: Shared, dry_run: bool) -> (Self, Task<Message>) {
        let lang = shared.lang();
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
        let boot = Task::batch([
            Task::perform(backend::system_image(tools), Message::SystemLoaded),
            Task::run(koon_ipc::palette::updates(), Message::Palette),
            journal,
        ]);

        let app = Self {
            shared,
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
            acts: Rc::default(),
            lines: LogModel::default(),
            actions: Rc::default(),
            closing: Rc::default(),
            steps: Rc::default(),
        };
        (app, boot)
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

    fn set_status(&mut self, kind: Kind, key: &str) {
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
            self.set_status(Kind::Info, "hub.alert.dry_run_nothing_was_changed");
            return Task::none();
        }
        self.log.info(format!("$ {}", spec.display()));
        self.details_open = true;
        self.status = None;
        self.next_job_id += 1;
        let id = self.next_job_id;
        self.job = Some((id, action, spec.clone()));
        Task::run(backend::stream_command(spec), move |event| Message::Job((id, event)))
    }

    fn open_maintenance(&mut self) -> Task<Message> {
        if !self.idle() {
            return Task::none();
        }
        if self.dry_run {
            let line = "[dry run] would open Kōon Hub";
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
            self.status = Some((Kind::Warn, format!("{cleanup}{text}")));
            return;
        };
        let severity = disk::severity(fs.avail, fs.size);
        if let Failure::LowDiskSpace { free_bytes, critical, .. } = &mut self.payload.failure {
            *free_bytes = fs.avail;
            *critical = severity == Some(Severity::Critical);
        }
        self.resolved = severity.is_none();
        let (kind, key) = if self.resolved {
            (Kind::Ok, "hub.alert.there_is_enough_free_space")
        } else {
            (Kind::Warn, "hub.alert.space_is_still_low_delete")
        };
        self.status = Some((kind, format!("{cleanup}{}", self.lang.t(key))));
    }

    fn enrolled(&mut self) {
        let (kind, key) = match self.secure_boot {
            Some(SecureBootOutcome::Queued) => {
                self.resolved = true;
                self.offer_reboot = true;
                (Kind::Warn, "common.key_queued_finish_on_next")
            }
            Some(SecureBootOutcome::AlreadyEnrolled) => {
                self.offer_reboot = true;
                (Kind::Info, "hub.alert.key_is_already_enrolled_reboot")
            }
            Some(SecureBootOutcome::Off) => (Kind::Info, "hub.alert.secure_boot_is_off_so"),
            None => (Kind::Info, "hub.alert.task_finished_without_reporting_result"),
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
            self.set_status(Kind::Idle, "hub.alert.cancelled_nothing_was_changed");
            return Task::none();
        }
        if code != 0 {
            let text = self.lang.tf("hub.alert.failed_with_exit_code", &[("code", &code.to_string())]);
            self.status = Some((Kind::Err, text));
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
                self.set_status(Kind::Warn, "common.previous_version_will_start_at");
            }
            (Action::EnrollKey, _) => self.enrolled(),
            // It helps the hardware cool down; it does not fix the cause.
            (Action::PowerSaver, _) => self.set_status(Kind::Ok, "hub.alert.power_saver_active"),
            (Action::RebuildDriver, _) => {
                self.resolved = true;
                self.offer_reboot = true;
                self.set_status(Kind::Warn, "hub.alert.driver_was_rebuilt_reboot_to");
            }
            _ => {
                self.resolved = true;
                if self.payload.failure.is_os_update() {
                    self.set_status(Kind::Ok, "common.update_finished_new_system_image");
                    return Task::perform(backend::system_image(self.tools), Message::SystemLoaded);
                }
                self.offer_reboot = self.show_mok_steps();
                self.set_status(Kind::Ok, "hub.alert.done");
            }
        }
        Task::none()
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Palette(palette) => self.shared.colors = Colors::new(&palette),
            Message::SetLang(lang) => {
                self.shared.lang.set(lang);
                self.lang = lang;
            }
            Message::NextAppearance => {
                self.shared.mode = self.shared.mode.next();
                return Task::perform(self.shared.mode.save(), |_| Message::Saved);
            }
            Message::Saved => {}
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
            Message::Press(Action::Dismiss) => return Task::exit(),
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
                    self.set_status(Kind::Ok, "hub.alert.service_is_running_again");
                } else {
                    self.set_status(Kind::Err, "hub.alert.service_stopped_again_see_technical");
                }
            }
            Message::SpaceMeasured(code, filesystem) => self.space_measured(code, filesystem),
            // The hub took over.
            Message::Opened(Ok(())) => return Task::exit(),
            Message::Opened(Err(err)) | Message::PerformanceOpened(Err(err)) => {
                self.status = Some((Kind::Err, err));
            }
            // The warning stays, with its advice.
            Message::PerformanceOpened(Ok(())) => {}
            Message::ToggleDetails => self.details_open = !self.details_open,
            Message::Copied => self.copied = true,
            Message::Reboot => {
                if self.dry_run {
                    println!("[dry run] would run: systemctl reboot");
                    return Task::none();
                }
                return Task::perform(backend::reboot(), Message::RebootRequested);
            }
            Message::RebootRequested(Err(err)) => self.status = Some((Kind::Err, err)),
            Message::RebootRequested(Ok(())) => {}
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

    /// Fixing actions and the closing ones (reboot, dismiss).
    fn buttons(&self, acts: &mut Vec<Message>) -> (Vec<Act>, Vec<Act>) {
        let mut act = |label: &str, style: ButtonStyle, message: Option<Message>, busy: bool| {
            let id = message.clone().map_or(-1, |m| {
                acts.push(m);
                i32::try_from(acts.len() - 1).unwrap_or(-1)
            });
            Act { label: label.into(), id, style, enabled: message.is_some(), busy }
        };
        let (mut fixing, mut closing) = (Vec::new(), Vec::new());
        let running = self.job.as_ref().map(|(_, action, _)| *action);
        for action in self.actions() {
            let label = self.action_label(action);
            if action == Action::Dismiss {
                if self.offer_reboot {
                    let reboot = self.lang.t("common.reboot_now");
                    closing.push(act(reboot, ButtonStyle::Filled, Some(Message::Reboot), false));
                }
                let style = ButtonStyle::Outlined;
                closing.push(act(label, style, self.idle().then_some(Message::Press(action)), false));
            } else if running == Some(action)
                || (self.verifying && matches!(action, Action::RestartService | Action::CleanCaches))
            {
                fixing.push(act(label, ButtonStyle::Tonal, None, true));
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
                let style = if opens || action == Action::RollbackOs {
                    ButtonStyle::Outlined
                } else {
                    ButtonStyle::Filled
                };
                fixing.push(act(label, style, enabled.then_some(Message::Press(action)), false));
            }
        }
        (fixing, closing)
    }
}

impl koon_m3::App for App {
    type Message = Message;
    type Window = AlertWindow;

    fn update(&mut self, message: Message) -> Task<Message> {
        App::update(self, message)
    }

    fn sync(&self, ui: &AlertWindow) {
        sync_shared(ui, &self.shared);
        let lang = self.lang;
        let alert = ui.global::<Alert>();
        let failure = &self.payload.failure;
        alert.set_title(failure.title(lang).into());
        alert.set_explanation(failure.explanation(lang).into());
        alert.set_detail(failure.detail(lang).unwrap_or_default().into());
        alert.set_subject(failure.subject().unwrap_or_default().into());
        alert.set_resolved(self.resolved);
        let missing = self.actions().into_iter().find_map(|a| self.missing_tool(a));
        let missing = missing.map(|tool| format!("`{tool}` {}", lang.t("hub.alert.is_not_installed")));
        alert.set_missing(missing.unwrap_or_default().into());
        alert.set_working(self.job.is_some() || self.verifying);
        let (kind, status) = self.status.clone().unwrap_or((Kind::Idle, String::new()));
        alert.set_status(status.into());
        alert.set_status_kind(kind.into());
        let steps = if self.show_mok_steps() { recipes::mok_steps(lang).to_vec() } else { Vec::new() };
        sync_model(&self.steps, steps.into_iter().map(SharedString::from).collect());

        let mut acts = self.acts.borrow_mut();
        acts.clear();
        let (fixing, closing) = self.buttons(&mut acts);
        sync_model(&self.actions, fixing);
        sync_model(&self.closing, closing);

        alert.set_details_open(self.details_open);
        let mut meta = Vec::new();
        if let Some(subject) = failure.subject() {
            meta.push(subject.to_owned());
        }
        if let Some(code) = self.payload.exit_code {
            meta.push(format!("exit code {code}"));
        }
        alert.set_meta(meta.join(" · ").into());
        self.lines
            .sync(&self.log, self.details_open, |text, kind| LogRow { text: text.into(), kind: kind.into() });
        let text = if self.log.is_empty() { String::new() } else { self.log_text() };
        if alert.get_log_text() != text.as_str() {
            alert.set_log_text(text.into());
        }
        let copy = if self.copied { lang.t("hub.alert.copied") } else { lang.t("hub.alert.copy_log") };
        alert.set_copy_label(copy.into());
        alert.set_confirm_open(self.confirming);
        alert.set_confirm_message(crate::app::rollback_explanation(lang).into());
    }
}

pub fn window(app: &App, dispatch: Dispatch<Message>) -> Result<AlertWindow, slint::PlatformError> {
    let ui = AlertWindow::new()?;
    let alert = ui.global::<Alert>();
    alert.set_lines(app.lines.model());
    alert.set_actions(ModelRc::from(app.actions.clone()));
    alert.set_closing(ModelRc::from(app.closing.clone()));
    alert.set_steps(ModelRc::from(app.steps.clone()));
    let (acts, send) = (app.acts.clone(), dispatch.clone());
    alert.on_act(move |id| {
        let message = usize::try_from(id).ok().and_then(|i| acts.borrow().get(i).cloned());
        if let Some(message) = message {
            send.send(message);
        }
    });
    let send = dispatch.clone();
    alert.on_toggle_details(move || send.send(Message::ToggleDetails));
    let send = dispatch.clone();
    alert.on_copied(move || send.send(Message::Copied));
    let send = dispatch.clone();
    alert.on_confirmed(move || send.send(Message::ConfirmRollback));
    let send = dispatch.clone();
    alert.on_confirm_cancelled(move || send.send(Message::CancelRollback));
    let (language, appearance) = (dispatch.clone(), dispatch);
    bind_shared(
        &ui,
        &app.shared,
        move |lang| language.send(Message::SetLang(lang)),
        move || appearance.send(Message::NextAppearance),
    );
    Ok(ui)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::Ui;
    use koon_m3::task::WindowCommand;

    const OS_UPDATE: &str = include_str!("../../testdata/os-update.json");
    const BLUETOOTH: &str = include_str!("../../testdata/bluetooth.json");
    const PIPEWIRE: &str = include_str!("../../testdata/pipewire.json");
    const LOW_DISK: &str = include_str!("../../testdata/low-disk.json");
    const SECURE_BOOT: &str = include_str!("../../testdata/nvidia-secureboot.json");
    const GPU_DRIVER: &str = include_str!("../../testdata/nvidia-driver.json");
    const OVERHEATING: &str = include_str!("../../testdata/cpu-overheating.json");
    const MEMORY: &str = include_str!("../../testdata/memory-pressure.json");
    const DRIVE: &str = include_str!("../../testdata/drive-health.json");

    /// A dry-run dialog on a machine without bootc or rpm-ostree, before the
    /// system is read.
    fn unread(json: &str, lang: Lang) -> Ui<App> {
        let (mut app, _) = App::new(Payload::parse(json).unwrap(), Shared::plain(lang), true);
        app.tools = Tools::default();
        Ui::new(app, window)
    }

    fn dialog(json: &str, lang: Lang) -> Ui<App> {
        let mut ui = unread(json, lang);
        ui.send(Message::SystemLoaded(None));
        ui
    }

    /// Clicks `label` and returns how many messages that sent.
    fn press(ui: &mut Ui<App>, label: &str) -> usize {
        let messages = ui.press(label);
        let count = messages.len();
        for message in messages {
            ui.send(message);
        }
        count
    }

    fn log(ui: &Ui<App>) -> String {
        ui.app.log_text()
    }

    /// Runs `f` on the app and shows the result.
    fn with(ui: &mut Ui<App>, f: impl FnOnce(&mut App)) {
        f(&mut ui.app);
        ui.sync();
    }

    #[test]
    fn os_update_dialog_retries_and_rolls_back() {
        let mut ui = dialog(OS_UPDATE, Lang::En);
        ui.assert_shows("Background OS update failed");

        assert_eq!(press(&mut ui, "Retry Update"), 1);
        assert!(log(&ui).ends_with("bootc upgrade"), "{}", log(&ui));
        assert!(ui.app.job.is_none(), "a dry run starts nothing");

        // Rollback asks first.
        assert_eq!(press(&mut ui, "Rollback OS"), 1);
        assert!(ui.app.confirming);
        assert!(!log(&ui).contains("koon-rollback"));
        ui.assert_shows("Go back to the previous version?");
        press(&mut ui, "Cancel");
        assert!(!ui.app.confirming && !log(&ui).contains("koon-rollback"));
        press(&mut ui, "Rollback OS");
        press(&mut ui, "Roll Back");
        assert!(log(&ui).ends_with("koon-rollback bootc rollback"), "{}", log(&ui));
    }

    #[test]
    fn service_dialogs_restart_the_right_manager() {
        let mut ui = dialog(BLUETOOTH, Lang::En);
        ui.assert_shows("Bluetooth stopped working");
        press(&mut ui, "Restart Service");
        assert!(log(&ui).ends_with("systemctl restart bluetooth.service"), "{}", log(&ui));
        assert!(!log(&ui).contains("--user"));

        let mut ui = dialog(PIPEWIRE, Lang::En);
        press(&mut ui, "Restart Service");
        assert!(log(&ui).ends_with("systemctl --user restart pipewire.service"));
        assert!(!log(&ui).contains("pkexec systemctl"));
    }

    #[test]
    fn details_copy_and_dismiss() {
        let mut ui = dialog(BLUETOOTH, Lang::En);
        assert!(!ui.app.details_open);
        press(&mut ui, "Technical Details");
        assert!(ui.app.details_open);
        assert!(log(&ui).contains("Failed to access management interface"));
        press(&mut ui, "Copy Log");
        assert!(ui.app.copied);
        ui.assert_shows("Copied");
        assert!(matches!(ui.press("Dismiss").as_slice(), [Message::Press(Action::Dismiss)]));
        assert!(ui.send(Message::Press(Action::Dismiss)).contains(&WindowCommand::Exit));
    }

    fn filesystem(avail: u64) -> Filesystem {
        Filesystem { source: "/dev/sda3".into(), size: 100 * disk::GIB, avail, path: "/sysroot".into() }
    }

    #[test]
    fn low_disk_dialog_cleans_and_opens_the_hub() {
        let mut ui = dialog(LOW_DISK, Lang::En);
        ui.assert_shows("Disk space is critically low");
        ui.assert_shows("Free space on /sysroot: 1.5 GB");

        assert_eq!(press(&mut ui, "Clean Caches"), 1);
        assert!(log(&ui).contains("flatpak uninstall --unused -y"), "{}", log(&ui));
        assert!(log(&ui).ends_with("journalctl --vacuum-size=200M"), "{}", log(&ui));
        assert_eq!(press(&mut ui, "Open Kōon Hub"), 1);
        assert!(log(&ui).ends_with("would open Kōon Hub"), "{}", log(&ui));
        assert_eq!(ui.press("Dismiss").len(), 1);

        let ui = dialog(LOW_DISK, Lang::Tr);
        ui.assert_shows("Disk alanı kritik düzeyde az");
    }

    #[test]
    fn cleanup_reports_the_space_left() {
        let mut ui = dialog(LOW_DISK, Lang::En);
        let status = |ui: &Ui<App>| ui.app.status.clone().unwrap().1;

        with(&mut ui, |app| drop(app.finished(Action::CleanCaches, PKEXEC_DISMISSED)));
        assert!(ui.app.verifying, "measures even after a closed password prompt");
        ui.send(Message::SpaceMeasured(PKEXEC_DISMISSED, Some(filesystem(3 * disk::GIB))));
        assert!(!ui.app.resolved && !ui.app.verifying);
        assert!(status(&ui).starts_with("The log cleanup was skipped"), "{}", status(&ui));
        ui.assert_shows("Free space on /sysroot: 3.0 GB");
        ui.assert_shows("Disk space is running low");

        ui.send(Message::SpaceMeasured(0, Some(filesystem(40 * disk::GIB))));
        assert!(ui.app.resolved);
        assert_eq!(status(&ui), "There is enough free space now.");
        assert!(ui.press("Clean Caches").is_empty());
        assert_eq!(ui.press("Open Kōon Hub").len(), 1);
    }

    #[test]
    fn secure_boot_dialog_enrols_the_key() {
        let mut ui = dialog(SECURE_BOOT, Lang::En);
        ui.assert_shows("Secure Boot blocked the NVIDIA driver");
        assert_eq!(press(&mut ui, "Enroll Secure Boot Key"), 1);
        assert!(log(&ui).ends_with("ujust koon-secureboot"), "{}", log(&ui));

        with(&mut ui, |app| {
            app.secure_boot = Some(SecureBootOutcome::AlreadyEnrolled);
            drop(app.finished(Action::EnrollKey, 0));
        });
        assert!(!ui.app.resolved && ui.app.offer_reboot);
        with(&mut ui, |app| {
            app.secure_boot = Some(SecureBootOutcome::Queued);
            drop(app.finished(Action::EnrollKey, 0));
        });
        assert!(ui.app.resolved);
        ui.assert_shows("Reboot Now");

        // Without `ujust` a real dialog cannot offer it.
        with(&mut ui, |app| (app.dry_run, app.resolved) = (false, false));
        assert!(ui.app.command_for(Action::EnrollKey).is_none());
        ui.assert_shows("`ujust` is not installed");
    }

    #[test]
    fn driver_dialog_rebuilds_or_rolls_back() {
        let mut ui = dialog(GPU_DRIVER, Lang::En);
        ui.assert_shows("There is a problem with the NVIDIA driver");
        assert_eq!(press(&mut ui, "Rebuild GPU Driver"), 1);
        assert!(log(&ui).ends_with("akmods --force"), "{}", log(&ui));
        press(&mut ui, "Rollback OS");
        press(&mut ui, "Roll Back");
        assert!(log(&ui).ends_with("koon-rollback bootc rollback"), "{}", log(&ui));
        with(&mut ui, |app| drop(app.finished(Action::RebuildDriver, 0)));
        assert!(ui.app.resolved && ui.app.offer_reboot);

        let mut ui = dialog(GPU_DRIVER, Lang::Tr);
        assert_eq!(press(&mut ui, "Ekran Kartı Sürücüsünü Derle"), 1);
    }

    #[test]
    fn overheating_dialog_offers_power_saver_and_performance() {
        let mut ui = dialog(OVERHEATING, Lang::En);
        ui.assert_shows("The processor is overheating");
        ui.assert_shows("CPU temperature: 96 °C");
        assert_eq!(press(&mut ui, "Use Power Saver"), 1);
        assert!(log(&ui).ends_with("powerprofilesctl set power-saver"), "{}", log(&ui));
        assert_eq!(press(&mut ui, "Open Kōon Performance"), 1);
        assert!(log(&ui).ends_with("would open Kōon Performance"));

        // Switching profiles is not reported as having fixed it.
        with(&mut ui, |app| drop(app.finished(Action::PowerSaver, 0)));
        assert!(!ui.app.resolved);
        assert!(ui.app.status.as_ref().unwrap().1.starts_with("Power Saver is on."));

        // A real dialog without koon-perf or power profiles hides both.
        ui.app.dry_run = false;
        assert_eq!(ui.app.actions(), [Action::Dismiss]);
        ui.app.tools.koon_perf = true;
        assert_eq!(ui.app.actions(), [Action::OpenPerformance, Action::Dismiss]);

        let ui = dialog(OVERHEATING, Lang::Tr);
        ui.assert_shows("İşlemci aşırı ısınıyor");
    }

    #[test]
    fn memory_and_drive_dialogs() {
        let mut ui = dialog(MEMORY, Lang::En);
        ui.assert_shows("Memory is almost full");
        press(&mut ui, "Technical Details");
        assert!(log(&ui).contains("firefox"));

        let ui = dialog(DRIVE, Lang::En);
        ui.assert_shows("Drive health warning");
        ui.assert_shows("Example SSD 1TB");
        assert_eq!(ui.app.actions(), [Action::Dismiss]);
    }

    #[test]
    fn turkish_dialog() {
        let mut ui = dialog(OS_UPDATE, Lang::Tr);
        ui.assert_shows("Arka plan sistem güncellemesi başarısız oldu");
        press(&mut ui, "Teknik Ayrıntılar");
        assert!(ui.app.details_open);
        press(&mut ui, "Güncellemeyi Yeniden Dene");
        assert!(log(&ui).ends_with("bootc upgrade"));
    }

    #[test]
    fn os_actions_wait_for_the_system_state() {
        let mut ui = unread(OS_UPDATE, Lang::En);
        assert!(ui.press("Retry Update").is_empty());
        ui.send(Message::SystemLoaded(None));
        assert_eq!(ui.press("Retry Update").len(), 1);
    }

    #[test]
    fn dismissed_password_prompt_is_not_an_error() {
        let mut ui = dialog(BLUETOOTH, Lang::En);
        with(&mut ui, |app| drop(app.finished(Action::RestartService, PKEXEC_DISMISSED)));
        assert!(matches!(ui.app.status, Some((Kind::Idle, _))));
        assert!(!ui.app.resolved);
        ui.assert_shows("Bluetooth stopped working");
    }
}
