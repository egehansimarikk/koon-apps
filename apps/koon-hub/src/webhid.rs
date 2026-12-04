//! WebHID access for one device.
//!
//! * `koon-hub --webhid-access VVVV:PPPP` asks the user, in a small window,
//!   whether this session may open the device. Kōon Browser starts it when a
//!   website could not open a device for lack of permission.
//! * `koon-hub --webhid-apply VVVV:PPPP` (root, through `pkexec`) adds the
//!   device's line to the udev rules and applies it.

use std::path::Path;
use std::time::Duration;

use iced::widget::{column, container, row, space};
use iced::{Alignment, Element, Length, Subscription, Task, Theme};
use koon_sys::hidraw::{self, DeviceId};
use koon_ui::theme::spacing;
use koon_ui::typography::{body, caption, title};
use koon_ui::{BadgeKind, accent_button, banner, ghost_button, spinner};

use crate::alert::app::PKEXEC_DISMISSED;
use crate::i18n::Lang;

/// Waiting for the password prompt and udev.
const APPLY_TIMEOUT: Duration = Duration::from_secs(300);
const SPINNER_INTERVAL: Duration = Duration::from_millis(90);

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
    Accent(koon_ui::ThemePalette),
    Allow,
    Close,
    /// Exit code of `pkexec koon-hub --webhid-apply`, or why it did not run.
    Applied(Result<i32, String>),
    Spin,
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
    accent: koon_ui::Accent,
    lang: Lang,
    id: DeviceId,
    /// What the device calls itself, if connected.
    name: Option<String>,
    phase: Phase,
    status: Option<(BadgeKind, String)>,
    spin: usize,
}

impl App {
    pub fn new(id: DeviceId, lang: Lang) -> (Self, Task<Message>) {
        let name = hidraw::nodes_of(id).into_iter().map(|n| n.name).find(|n| !n.is_empty());
        let app = Self {
            accent: koon_ui::Accent::load(),
            lang,
            id,
            name,
            phase: Phase::Ask,
            status: None,
            spin: 0,
        };
        (app, Task::none())
    }

    pub fn window_title(&self) -> String {
        format!("Kōon Hub — {}", self.lang.pick("Device access", "Cihaz erişimi"))
    }

    pub fn theme(&self) -> Theme {
        self.accent.theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![koon_ui::accent_subscription().map(Message::Accent)];
        if self.phase == Phase::Working {
            subs.push(iced::time::every(SPINNER_INTERVAL).map(|_| Message::Spin));
        }
        Subscription::batch(subs)
    }

    fn device(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} ({})", self.id),
            None => self.id.to_string(),
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Accent(palette) => {
                self.accent.apply(palette);
            }
            Message::Spin => self.spin = self.spin.wrapping_add(1),
            Message::Close => return iced::exit(),
            Message::Allow if self.phase == Phase::Ask => {
                self.phase = Phase::Working;
                self.status = None;
                let id = self.id;
                return Task::perform(run_apply(id), Message::Applied);
            }
            Message::Allow => {}
            Message::Applied(result) => self.applied(result),
        }
        Task::none()
    }

    fn applied(&mut self, result: Result<i32, String>) {
        let lang = self.lang;
        match result {
            Ok(0) => {
                let nodes = hidraw::nodes_of(self.id);
                let usable = nodes.iter().all(|n| hidraw::is_accessible(&n.node));
                self.phase = Phase::Done { usable };
            }
            Ok(PKEXEC_DISMISSED) => {
                self.phase = Phase::Ask;
                self.status = Some((
                    BadgeKind::Warn,
                    lang.pick(
                        "The password prompt was closed. Nothing changed.",
                        "Parola penceresi kapatıldı. Hiçbir şey değişmedi.",
                    )
                    .into(),
                ));
            }
            Ok(code) => {
                self.phase = Phase::Ask;
                self.status = Some((
                    BadgeKind::Err,
                    format!("{} ({code})", lang.pick("Access could not be granted", "Erişim verilemedi")),
                ));
            }
            Err(err) => {
                self.phase = Phase::Ask;
                self.status = Some((BadgeKind::Err, err));
            }
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let mut page = column![].spacing(spacing::MD);
        match &self.phase {
            Phase::Ask | Phase::Working => {
                page = page
                    .push(title(lang.pick("Allow access to this device?", "Bu cihaza erişime izin verilsin mi?")))
                    .push(body(self.device()))
                    .push(body(lang.pick(
                        "A website in Kōon Browser could not open this device, because your account may not use it. \
                         Allowing it lets websites you approve configure the device, as its vendor's app would.",
                        "Kōon Tarayıcı'daki bir site bu cihazı açamadı, çünkü hesabınızın onu kullanma izni yok. \
                         İzin verirseniz, onayladığınız siteler cihazı üreticisinin uygulaması gibi yapılandırabilir.",
                    )))
                    .push(caption(lang.pick(
                        "Programs running in your session will also be able to read and change it. \
                         You will be asked for your password.",
                        "Oturumunuzda çalışan programlar da onu okuyup değiştirebilecek. Parolanız sorulacak.",
                    )));
                if self.phase == Phase::Working {
                    page = page.push(caption(format!(
                        "{} {}",
                        spinner(self.spin),
                        lang.pick("Waiting for the password…", "Parola bekleniyor…")
                    )));
                }
                if let Some((kind, message)) = &self.status {
                    page = page.push(banner(*kind, message.as_str(), None::<Message>));
                }
                let working = self.phase == Phase::Working;
                page = page.push(
                    row![
                        space::horizontal(),
                        ghost_button(
                            lang.pick("Cancel", "Vazgeç"),
                            (!working).then_some(Message::Close),
                            None
                        ),
                        accent_button(
                            lang.pick("Allow Access", "Erişime İzin Ver"),
                            (!working).then_some(Message::Allow)
                        ),
                    ]
                    .spacing(spacing::SM)
                    .align_y(Alignment::Center),
                );
            }
            Phase::Done { usable } => {
                page =
                    page.push(title(lang.pick("Access granted", "Erişim verildi"))).push(body(self.device()));
                let next = if *usable {
                    lang.pick(
                        "Go back to the browser and connect the device again on the website.",
                        "Tarayıcıya dönün ve cihazı sitede yeniden bağlayın.",
                    )
                } else {
                    lang.pick(
                        "Unplug the device and plug it back in, then connect it again on the website.",
                        "Cihazı çıkarıp yeniden takın, sonra sitede yeniden bağlayın.",
                    )
                };
                page = page.push(body(next)).push(
                    row![
                        space::horizontal(),
                        accent_button(lang.pick("Close", "Kapat"), Some(Message::Close))
                    ]
                    .align_y(Alignment::Center),
                );
            }
        }
        container(page).padding(spacing::XL).width(Length::Fill).height(Length::Fill).into()
    }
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
    use crate::test_support::{assert_shows, click, snapshot};
    use iced::Size;

    const SIZE: Size = Size::new(560.0, 420.0);

    fn dialog(lang: Lang) -> App {
        let (mut app, _) = App::new(DeviceId::new(0x1234, 0xabcd), lang);
        app.name = Some("Test Keyboard".into());
        app
    }

    fn press(app: &mut App, label: &str) {
        for message in click(app.view(), SIZE, label) {
            let _ = app.update(message);
        }
    }

    #[test]
    fn asks_then_reports() {
        let mut app = dialog(Lang::En);
        assert_shows(app.view(), SIZE, "Allow access to this device?");
        assert_shows(app.view(), SIZE, "Test Keyboard (1234:abcd)");
        snapshot(app.view(), SIZE, &app.theme(), "webhid-ask");

        press(&mut app, "Allow Access");
        assert_eq!(app.phase, Phase::Working);
        // A second press while working does nothing.
        let _ = app.update(Message::Allow);
        assert_eq!(app.phase, Phase::Working);

        let _ = app.update(Message::Applied(Ok(PKEXEC_DISMISSED)));
        assert_eq!(app.phase, Phase::Ask);
        assert_shows(app.view(), SIZE, "The password prompt was closed. Nothing changed.");

        let _ = app.update(Message::Allow);
        let _ = app.update(Message::Applied(Ok(1)));
        assert_shows(app.view(), SIZE, "Access could not be granted (1)");

        let _ = app.update(Message::Allow);
        let _ = app.update(Message::Applied(Ok(0)));
        // Not connected in the test: nothing refuses, so no replug is asked.
        assert_eq!(app.phase, Phase::Done { usable: true });
        assert_shows(app.view(), SIZE, "Access granted");
    }

    #[test]
    fn turkish() {
        let app = dialog(Lang::Tr);
        assert_shows(app.view(), SIZE, "Bu cihaza erişime izin verilsin mi?");
        assert_shows(app.view(), SIZE, "Erişime İzin Ver");
    }

    #[test]
    fn apply_needs_root() {
        if !koon_sys::is_root() {
            assert!(apply(DeviceId::new(1, 2)).unwrap_err().contains("root"));
        }
    }
}
