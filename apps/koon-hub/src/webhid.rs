//! WebHID access for one device.
//!
//! * `koon-hub --webhid-access VVVV:PPPP` asks the user, in a small window,
//!   whether this session may open the device, for a website that could not
//!   open it for lack of permission. Nothing in this repository calls it:
//!   it is run by hand or by whatever program wants to ask.
//! * `koon-hub --webhid-apply VVVV:PPPP` (root, through `pkexec`) adds the
//!   device's line to the udev rules and applies it.

use std::path::Path;
use std::time::Duration;

use koon_i18n::Lang;
use koon_m3::appearance::{Colors, Shared};
use koon_m3::{Dispatch, Kind, Task};
use koon_sys::hidraw::{self, DeviceId};
use slint::ComponentHandle;

use crate::alert::app::PKEXEC_DISMISSED;
use crate::{Access, WebhidWindow, bind_shared, sync_shared};

/// Waiting for the password prompt and udev.
const APPLY_TIMEOUT: Duration = Duration::from_secs(300);

// --- --webhid-apply (root) -------------------------------------------------------

/// Adds `id` to [`hidraw::USER_RULES_FILE`] (if missing) and makes udev
/// apply it to the connected device now.
pub fn apply(id: DeviceId) -> Result<(), String> {
    if !koon_sys::is_root() {
        return Err("--webhid-apply must run as root (koon-hub --webhid-access asks for it)".into());
    }
    let path = Path::new(hidraw::USER_RULES_FILE);
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    if let Some(rules) = hidraw::add_rule(&existing, id) {
        write_atomic(path, &rules)?;
        println!("added {id} to {}", path.display());
    } else {
        println!("{id} is already in {}", path.display());
    }
    udevadm(&["control", "--reload"])?;
    udevadm(&["trigger", "--subsystem-match=hidraw", "--action=change", "--settle"])
}

fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let dir = path.parent().ok_or("the rules file has no directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join(".70-koon-webhid-user.rules.tmp");
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&tmp)
        .and_then(|mut file| file.write_all(contents.as_bytes()).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(|e| format!("{}: {e}", path.display()))
}

fn udevadm(args: &[&str]) -> Result<(), String> {
    let status = std::process::Command::new("udevadm")
        .args(args)
        .status()
        .map_err(|e| format!("cannot run udevadm: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("udevadm {} failed ({status})", args.join(" "))) }
}

// --- --webhid-access (window) -------------------------------------------------

#[derive(Debug, Clone)]
pub enum Message {
    Palette(koon_ipc::ThemePalette),
    SetLang(Lang),
    NextAppearance,
    Allow,
    Close,
    /// Exit code of `pkexec koon-hub --webhid-apply`, or why it did not run.
    Applied(Result<i32, String>),
    Saved,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Ask,
    Working,
    /// Granted; `false` if the device's nodes still refuse (replug needed).
    Done {
        usable: bool,
    },
}

pub struct App {
    shared: Shared,
    id: DeviceId,
    /// What the device calls itself, if connected.
    name: Option<String>,
    phase: Phase,
    status: Option<(Kind, String)>,
}

impl App {
    pub fn new(id: DeviceId, shared: Shared) -> (Self, Task<Message>) {
        let name = hidraw::nodes_of(id).into_iter().map(|n| n.name).find(|n| !n.is_empty());
        let app = Self { shared, id, name, phase: Phase::Ask, status: None };
        (app, Task::run(koon_ipc::palette::updates(), Message::Palette))
    }

    fn device(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} ({})", self.id),
            None => self.id.to_string(),
        }
    }

    fn applied(&mut self, result: Result<i32, String>) {
        let lang = self.shared.lang();
        match result {
            Ok(0) => {
                let nodes = hidraw::nodes_of(self.id);
                let usable = nodes.iter().all(|n| hidraw::is_accessible(&n.node));
                self.phase = Phase::Done { usable };
            }
            Ok(PKEXEC_DISMISSED) => {
                self.phase = Phase::Ask;
                self.status =
                    Some((Kind::Warn, lang.t("hub.webhid.password_prompt_was_closed_nothing").into()));
            }
            Ok(code) => {
                self.phase = Phase::Ask;
                self.status = Some((
                    Kind::Err,
                    format!("{} ({code})", lang.t("hub.webhid.access_could_not_be_granted")),
                ));
            }
            Err(err) => {
                self.phase = Phase::Ask;
                self.status = Some((Kind::Err, err));
            }
        }
    }
}

impl koon_m3::App for App {
    type Message = Message;
    type Window = WebhidWindow;

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Palette(palette) => self.shared.colors = Colors::new(&palette),
            Message::SetLang(lang) => self.shared.lang.set(lang),
            Message::NextAppearance => {
                self.shared.mode = self.shared.mode.next();
                return Task::perform(self.shared.mode.save(), |_| Message::Saved);
            }
            Message::Saved => {}
            Message::Close => return Task::exit(),
            Message::Allow if self.phase == Phase::Ask => {
                self.phase = Phase::Working;
                self.status = None;
                return Task::perform(run_apply(self.id), Message::Applied);
            }
            Message::Allow => {}
            Message::Applied(result) => self.applied(result),
        }
        Task::none()
    }

    fn sync(&self, ui: &WebhidWindow) {
        sync_shared(ui, &self.shared);
        let access = ui.global::<Access>();
        access.set_device(self.device().into());
        access.set_phase(match self.phase {
            Phase::Ask => 0,
            Phase::Working => 1,
            Phase::Done { .. } => 2,
        });
        access.set_usable(matches!(self.phase, Phase::Done { usable: true }));
        let (kind, text) = self.status.clone().unwrap_or((Kind::Idle, String::new()));
        access.set_status(text.into());
        access.set_status_kind(kind.into());
    }
}

pub fn window(app: &App, dispatch: Dispatch<Message>) -> Result<WebhidWindow, slint::PlatformError> {
    let ui = WebhidWindow::new()?;
    let access = ui.global::<Access>();
    let send = dispatch.clone();
    access.on_allow(move || send.send(Message::Allow));
    let send = dispatch.clone();
    access.on_close(move || send.send(Message::Close));
    let (language, appearance) = (dispatch.clone(), dispatch);
    bind_shared(
        &ui,
        &app.shared,
        move |lang| language.send(Message::SetLang(lang)),
        move || appearance.send(Message::NextAppearance),
    );
    Ok(ui)
}

/// Runs `pkexec koon-hub --webhid-apply ID` and returns its exit code.
async fn run_apply(id: DeviceId) -> Result<i32, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find koon-hub: {e}"))?;
    let id = id.to_string();
    let spec =
        koon_sys::elevate(koon_sys::CommandSpec::new(&exe.to_string_lossy(), &["--webhid-apply", &id]));
    let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
    let output = koon_sys::run(&spec.program, &args, APPLY_TIMEOUT).await.map_err(|e| e.to_string())?;
    if !output.success() && output.code != PKEXEC_DISMISSED {
        tracing::warn!("webhid-apply failed: {}", output.detail());
    }
    Ok(output.code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::Ui;

    fn dialog(lang: Lang) -> Ui<App> {
        let (mut app, _) = App::new(DeviceId::new(0x1234, 0xabcd), Shared::plain(lang));
        app.name = Some("Test Keyboard".into());
        Ui::new(app, window)
    }

    #[test]
    fn asks_then_reports() {
        let mut ui = dialog(Lang::En);
        ui.assert_shows("Allow access to this device?");
        ui.assert_shows("Test Keyboard (1234:abcd)");

        ui.click("Allow Access");
        assert_eq!(ui.app.phase, Phase::Working);
        // A second press while working does nothing.
        ui.send(Message::Allow);
        assert_eq!(ui.app.phase, Phase::Working);

        ui.send(Message::Applied(Ok(PKEXEC_DISMISSED)));
        assert_eq!(ui.app.phase, Phase::Ask);
        ui.assert_shows("The password prompt was closed. Nothing changed.");

        ui.send(Message::Allow);
        ui.send(Message::Applied(Ok(1)));
        ui.assert_shows("Access could not be granted (1)");

        ui.send(Message::Allow);
        ui.send(Message::Applied(Ok(0)));
        // Not connected in the test: nothing refuses, so no replug is asked.
        assert_eq!(ui.app.phase, Phase::Done { usable: true });
        ui.assert_shows("Access granted");
        assert_eq!(ui.click("Close"), [koon_m3::task::WindowCommand::Exit]);
    }

    #[test]
    fn turkish() {
        let ui = dialog(Lang::Tr);
        ui.assert_shows("Bu cihaza erişime izin verilsin mi?");
        ui.assert_shows("Erişime İzin Ver");
    }

    #[test]
    fn apply_needs_root() {
        if !koon_sys::is_root() {
            assert!(apply(DeviceId::new(1, 2)).unwrap_err().contains("root"));
        }
    }
}
