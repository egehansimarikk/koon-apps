//! Error dialogs. Failures are described by a [`Payload`] and shown by a
//! separate `koon-hub --alert` process, so the watcher needs no GUI stack and
//! the hub window and the dialog never block each other.

pub mod app;
mod model;

use std::io::{Read, Write};
use std::process::{Command, Stdio};

pub use model::{Failure, Payload, Scope, power_saver_command, valid_unit_name};

use crate::cli::AlertSource;
use koon_i18n::Lang;
use koon_ipc::notify::{Notice, notify_critical_and_wait};

/// Desktop file id, so notifications carry the hub's name and icon.
const APP_ID: &str = "org.koon.Hub";
const MAX_PAYLOAD_BYTES: u64 = 1024 * 1024;
/// How many trailing output lines a failed task hands to its dialog.
pub const MAX_LOG_LINES: usize = 300;

/// Builds the payload named on the command line.
pub fn load(source: AlertSource) -> Result<Payload, String> {
    let (path, reader): (String, Box<dyn Read>) = match source {
        AlertSource::Unit { name, user } => {
            let scope = if user { Scope::User } else { Scope::System };
            let payload = Payload::new(Failure::UnitFailed { unit: name, scope });
            payload.validate()?;
            return Ok(payload);
        }
        AlertSource::Payload(path) if path == "-" => (path, Box::new(std::io::stdin())),
        AlertSource::Payload(path) => {
            let file = std::fs::File::open(&path).map_err(|e| format!("{path}: {e}"))?;
            (path, Box::new(file))
        }
    };
    let mut json = String::new();
    reader.take(MAX_PAYLOAD_BYTES).read_to_string(&mut json).map_err(|e| format!("{path}: {e}"))?;
    Payload::parse(&json)
}

/// Opens the dialog in a new process and waits until it is closed. Blocking:
/// call it off the UI thread and outside the async executor.
pub fn show_and_wait(payload: &Payload, dry_run: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let json = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let mut command = Command::new(exe);
    command.args(["--alert", "--payload", "-"]).stdin(Stdio::piped());
    if dry_run {
        command.arg("--dry-run");
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let sent = child.stdin.take().map_or(Ok(()), |mut stdin| stdin.write_all(&json));
    let status = child.wait().map_err(|e| e.to_string())?;
    sent.map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("the alert window exited with {status}")) }
}

/// A notification's text: the measured values, then what to do.
fn notification_body(failure: &Failure, lang: Lang) -> String {
    let body = failure.explanation(lang);
    if let Some(detail) = failure.detail(lang) {
        format!("{detail}. {body}")
    } else if let Some(subject) = failure.subject() {
        format!("{subject}: {body}")
    } else {
        body.to_owned()
    }
}

/// Button keys of [`notify_with_buttons`].
pub const SHOW_DETAILS: &str = "details";
pub const USE_POWER_SAVER: &str = "power-saver";

/// A critical notification with its suggested actions as buttons, for problems
/// that arrive without a dialog. Returns the pressed button's key, or `None`
/// once it is closed.
pub async fn notify_with_buttons(
    payload: &Payload,
    lang: Lang,
    power_saver: bool,
) -> Result<Option<String>, String> {
    let failure = &payload.failure;
    let mut actions = Vec::new();
    if power_saver && matches!(failure, Failure::Overheating { .. }) {
        actions.push((USE_POWER_SAVER, lang.t("hub.alert.use_power_saver")));
    }
    actions.push((SHOW_DETAILS, lang.t("hub.alert.show_details")));
    let body = notification_body(failure, lang);
    let notice = Notice {
        app_name: "Kōon Hub",
        app_id: APP_ID,
        icon: "dialog-warning",
        summary: failure.title(lang),
        body: &body,
        actions: &actions,
        timeout_ms: 0,
    };
    notify_critical_and_wait(&notice).await.map_err(|e| e.to_string())
}

/// The desktop notification that accompanies a dialog, in case the window is
/// not noticed (or cannot open).
pub async fn notify(payload: &Payload, lang: Lang) {
    let failure = &payload.failure;
    let body = notification_body(failure, lang);
    if let Err(err) = koon_ipc::notify::notify_error(APP_ID, failure.title(lang), &body).await {
        tracing::warn!("could not send a notification: {err}");
    }
}
