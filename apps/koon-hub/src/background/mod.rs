//! `koon-hub --background`: Kōon Hub in the system tray, without a window.
//!
//! It checks for OS and Flatpak updates shortly after login and every four
//! hours, sends a desktop notification when there is an update it has not
//! announced yet, and opens the hub on the System & Maintenance tab when the
//! notification or the tray icon is clicked. Closing the hub window hands over
//! to this service (see `App::update`, `Message::CloseRequested`).
//!
//! Only one runs per user: it owns `org.koon.Hub.Background`, which also lets
//! the hub's settings switch tell it to quit.

pub mod autostart;
mod tray;
pub mod updates;

use std::time::Duration;

use koon_i18n::Lang;
use koon_ipc::notify::{Notice, notify_and_wait};
use koon_ipc::{HUB_BACKGROUND_BUS_NAME, HUB_BACKGROUND_OBJECT_PATH};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tracing::{info, warn};
use zbus::fdo::RequestNameFlags;
use zbus::{self, Connection, interface};

use crate::backend::{self, Tools};
use tray::{Labels, Tray};
use updates::{Notified, Report};

/// Lets the session, its network and the notification service come up.
const STARTUP_DELAY: Duration = Duration::from_secs(45);
const CHECK_EVERY: Duration = Duration::from_secs(4 * 60 * 60);
const APP_ID: &str = "org.koon.Hub";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Open,
    /// "Check for Updates": always answers, even with "up to date".
    Check,
    Quit,
}

/// `org.koon.Hub.Background`, so the hub's settings can stop the service.
struct Control(UnboundedSender<Command>);

#[interface(name = "org.koon.Hub.Background")]
impl Control {
    fn quit(&self) {
        let _ = self.0.send(Command::Quit);
    }
}

/// Starts the service unless one runs already (it exits quietly then).
pub fn ensure_running() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    koon_sys::spawn_detached(&exe.to_string_lossy(), &["--background"]).map(|_| ()).map_err(|e| e.to_string())
}

/// Asks a running service to quit. Nothing running is fine.
pub async fn stop() {
    let result = async {
        let conn = Connection::session().await?;
        conn.call_method(
            Some(HUB_BACKGROUND_BUS_NAME),
            HUB_BACKGROUND_OBJECT_PATH,
            Some("org.koon.Hub.Background"),
            "Quit",
            &(),
        )
        .await
    };
    if let Err(err) = result.await {
        tracing::debug!("no background service to stop: {err}");
    }
}

pub async fn run() -> Result<(), String> {
    let failed = |e: zbus::Error| format!("cannot start the background service: {e}");
    let conn = Connection::session().await.map_err(failed)?;
    let (commands, mut inbox) = unbounded_channel();

    conn.object_server().at(HUB_BACKGROUND_OBJECT_PATH, Control(commands.clone())).await.map_err(failed)?;
    match conn.request_name_with_flags(HUB_BACKGROUND_BUS_NAME, RequestNameFlags::DoNotQueue.into()).await {
        Ok(_) => {}
        Err(zbus::Error::NameTaken) => {
            info!("Kōon Hub already runs in the background");
            return Ok(());
        }
        Err(err) => return Err(failed(err)),
    }

    let tray = match Tray::start(&conn, commands.clone(), Labels::new(Lang::detect())).await {
        Ok(tray) => Some(tray),
        Err(err) => {
            warn!("no tray icon: {err}");
            None
        }
    };

    let tools = Tools::detect();
    let mut notified = Notified::load();
    let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + STARTUP_DELAY, CHECK_EVERY);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let (done, mut results) = unbounded_channel::<(Report, bool)>();
    let mut checking = false;
    info!("running in the background");

    loop {
        tokio::select! {
            _ = timer.tick() => {
                if !std::mem::replace(&mut checking, true) {
                    spawn_check(tools, false, done.clone());
                }
            }
            Some(command) = inbox.recv() => match command {
                Command::Quit => return Ok(()),
                Command::Open => open_hub(),
                Command::Check => {
                    if !std::mem::replace(&mut checking, true) {
                        spawn_check(tools, true, done.clone());
                    }
                }
            },
            Some((report, manual)) = results.recv() => {
                checking = false;
                let lang = Lang::detect();
                if let Some(tray) = &tray {
                    show_in_tray(tray, &report, lang).await;
                }
                if report.failed() {
                    warn!("could not check for updates");
                    if manual {
                        announce(lang.t("hub.background.check_failed"), String::new(), false, &commands);
                    }
                    continue;
                }
                let news = notified.is_news(&report);
                let (pending_os, pending_flatpak) = report.pending();
                if news || (manual && pending_os + pending_flatpak > 0) {
                    let (title, body) = updates::message(&report, lang);
                    announce(title, body, true, &commands);
                } else if manual {
                    let title = lang.t("hub.background.up_to_date_title");
                    announce(title, lang.t("hub.background.up_to_date_body").to_owned(), false, &commands);
                }
                let after = notified.after(&report);
                if after != notified {
                    after.save().await;
                    notified = after;
                }
            }
        }
    }
}

fn spawn_check(tools: Tools, manual: bool, done: UnboundedSender<(Report, bool)>) {
    tokio::spawn(async move {
        let check = backend::check_updates(tools).await;
        let _ = done.send((Report::from_check(&check), manual));
    });
}

async fn show_in_tray(tray: &Tray, report: &Report, lang: Lang) {
    let (os, flatpak) = report.pending();
    let total = os + flatpak;
    let text = (total > 0).then(|| lang.plural("hub.main.updates_pending", u64::from(total), &[]));
    tray.show_pending(total, text.clone().unwrap_or_default(), text, Labels::new(lang)).await;
}

/// Shows a notification; with `open`, a click on it opens the hub.
fn announce(title: &'static str, body: String, open: bool, commands: &UnboundedSender<Command>) {
    let commands = commands.clone();
    tokio::spawn(async move {
        let label = Lang::detect().t("hub.background.notify_open");
        // "default" is the click on the notification itself; the named
        // action is the button for servers that show buttons.
        let actions: &[(&str, &str)] = if open { &[("default", label), ("open", label)] } else { &[] };
        let notice = Notice {
            app_name: "Kōon Hub",
            app_id: APP_ID,
            icon: if open { "software-update-available" } else { APP_ID },
            summary: title,
            body: &body,
            actions,
            timeout_ms: -1,
        };
        match notify_and_wait(&notice).await {
            Ok(Some(_)) => {
                let _ = commands.send(Command::Open);
            }
            Ok(None) => {}
            Err(err) => warn!("could not send a notification: {err}"),
        }
    });
}

/// Opens the running hub on System & Maintenance, or starts one.
fn open_hub() {
    tokio::spawn(async {
        if let Err(err) = backend::open_maintenance().await {
            warn!("cannot open Kōon Hub: {err}");
        }
    });
}
