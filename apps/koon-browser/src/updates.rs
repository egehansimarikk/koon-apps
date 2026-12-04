//! Telling the user an update is waiting.
//!
//! The browser never updates itself: it ships in the OS image. A thread looks
//! for two things and points to Kōon Hub:
//!
//! * a staged deployment (`rpm-ostree status --json`): restart to apply it;
//! * a newer `browser-v*` release on GitHub, asked once a day: the user
//!   should check for system updates, which is how it arrives.
//!
//! Each new state raises one notification and stays on the new tab page. The
//! request carries no identifier, and `koon://settings` turns all of it off.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use koon_ipc::notify::Notice;

use crate::locale;
use crate::options::Options;
use crate::paths::{APP_ID, Paths};

const RELEASES_URL: &str = "https://api.github.com/repos/egehansimarikk/koon-apps/releases?per_page=50";
const TAG_PREFIX: &str = "browser-v";
/// Leaves the start of a session alone.
const FIRST_CHECK: Duration = Duration::from_secs(30);
/// How often the local deployment is looked at.
const LOCAL_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// How often GitHub is asked, in seconds.
const RELEASE_INTERVAL: u64 = 24 * 60 * 60;

/// An update waiting for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// A deployment is staged; `id` is its checksum.
    Restart { id: String },
    /// A newer release exists but is not staged here.
    Release { version: String },
}

impl Update {
    /// Identifies the state, so it is announced once.
    fn key(&self) -> String {
        match self {
            Self::Restart { id } => format!("staged:{id}"),
            Self::Release { version } => format!("release:{version}"),
        }
    }
}

static CURRENT: Mutex<Option<Update>> = Mutex::new(None);
static WAKE: OnceLock<Sender<()>> = OnceLock::new();

/// What the new tab page shows.
pub fn current() -> Option<Update> {
    CURRENT.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

fn set_current(update: Option<Update>) {
    *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = update;
}

/// `X.Y.Z`.
fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.').map(|p| p.parse().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// The newest published `browser-v*` version in GitHub's release list. The
/// suite's releases, drafts and pre-releases are skipped. `None` when the
/// answer is not a release list.
fn latest_release(json: &str) -> Option<Option<String>> {
    let releases: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    Some(
        releases
            .iter()
            .filter(|r| r["draft"] != true && r["prerelease"] != true)
            .filter_map(|r| r["tag_name"].as_str()?.strip_prefix(TAG_PREFIX))
            .filter_map(|v| Some((parse_version(v)?, v)))
            .max_by_key(|(parsed, _)| *parsed)
            .map(|(_, v)| v.to_owned()),
    )
}

/// The checksum of the staged deployment, from `rpm-ostree status --json`.
fn staged_deployment(json: &str) -> Option<String> {
    let status: serde_json::Value = serde_json::from_str(json).ok()?;
    status["deployments"]
        .as_array()?
        .iter()
        .find(|d| d["staged"] == true)
        .map(|d| d["checksum"].as_str().unwrap_or_default().to_owned())
}

/// A staged deployment comes first: restarting is all that is left to do.
fn decide(staged: Option<String>, latest: Option<&str>, running: &str) -> Option<Update> {
    if let Some(id) = staged {
        return Some(Update::Restart { id });
    }
    let latest = latest?;
    (parse_version(latest)? > parse_version(running)?).then(|| Update::Release { version: latest.to_owned() })
}

/// What is remembered between runs (`updates.json` in the profile).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct State {
    /// Unix seconds of the last answer from GitHub.
    checked: u64,
    latest: Option<String>,
    /// [`Update::key`] of the last notification.
    notified: Option<String>,
}

impl State {
    fn load(path: &Path) -> Self {
        let value: serde_json::Value = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            checked: value["checked"].as_u64().unwrap_or(0),
            latest: value["latest"].as_str().map(str::to_owned),
            notified: value["notified"].as_str().map(str::to_owned),
        }
    }

    fn save(&self, path: &Path) {
        let json = serde_json::json!({
            "checked": self.checked, "latest": self.latest, "notified": self.notified,
        });
        if let Err(err) = std::fs::write(path, format!("{json:#}\n")) {
            tracing::warn!("could not save {}: {err}", path.display());
        }
    }

    /// Also when the clock went backwards.
    fn release_check_due(&self, now: u64) -> bool {
        now.checked_sub(self.checked).is_none_or(|age| age >= RELEASE_INTERVAL)
    }
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn fetch_releases() -> Option<String> {
    output(
        "curl",
        &[
            "--fail",
            "--silent",
            "--location",
            "--proto",
            "=https",
            "--max-time",
            "30",
            "--header",
            "Accept: application/vnd.github+json",
            RELEASES_URL,
        ],
    )
}

fn check(state_file: &Path) {
    let mut state = State::load(state_file);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if state.release_check_due(now) {
        // A failed request is tried again in an hour.
        if let Some(latest) = fetch_releases().as_deref().and_then(latest_release) {
            state.checked = now;
            state.latest = latest;
            state.save(state_file);
        }
    }
    let staged = output("rpm-ostree", &["status", "--json"]).as_deref().and_then(staged_deployment);
    let update = decide(staged, state.latest.as_deref(), env!("CARGO_PKG_VERSION"));
    set_current(update.clone());
    if let Some(update) = update
        && state.notified.as_deref() != Some(update.key().as_str())
    {
        state.notified = Some(update.key());
        state.save(state_file);
        announce(update);
    }
}

fn runtime() -> Option<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .inspect_err(|err| tracing::warn!("updates: no async runtime: {err}"))
        .ok()
}

/// Title and text for `update`, in the user's language.
pub fn describe(update: &Update, lang: koon_i18n::Lang) -> (String, String) {
    match update {
        Update::Restart { .. } => (
            lang.t("browser.update.restart_title").to_owned(),
            lang.t("browser.update.restart_body").to_owned(),
        ),
        Update::Release { version } => (
            lang.tf("browser.update.release_title", &[("version", version)]),
            lang.t("browser.update.release_body").to_owned(),
        ),
    }
}

/// Notifies, and opens Kōon Hub when its button is pressed.
fn announce(update: Update) {
    // On its own thread: it waits for as long as the notification is open.
    let spawned = std::thread::Builder::new().name("koon-update-notice".into()).spawn(move || {
        let Some(runtime) = runtime() else { return };
        let lang = locale::current();
        let (summary, body) = describe(&update, lang);
        let actions = [("hub", lang.t("browser.settings.open_hub"))];
        let notice = Notice {
            app_name: lang.t("browser.name"),
            app_id: APP_ID,
            icon: APP_ID,
            summary: &summary,
            body: &body,
            actions: &actions,
            timeout_ms: -1,
        };
        match runtime.block_on(koon_ipc::notify::notify_and_wait(&notice)) {
            Ok(Some(_)) => open_maintenance(),
            Ok(None) => {}
            Err(err) => tracing::info!("could not show the update notification: {err}"),
        }
    });
    if let Err(err) = spawned {
        tracing::warn!("could not start the update notification thread: {err}");
    }
}

/// Brings up Kōon Hub's System & Maintenance: the running hub, or a new one,
/// which opens there.
pub fn open_maintenance() {
    let spawned = std::thread::Builder::new().name("koon-open-hub".into()).spawn(|| {
        let shown = runtime().is_some_and(|rt| rt.block_on(koon_ipc::request_show_maintenance()).is_ok());
        if !shown && let Err(err) = locale::spawn_in_session("koon-hub", &[]) {
            tracing::warn!("could not start koon-hub: {err}");
        }
    });
    if let Err(err) = spawned {
        tracing::warn!("could not open Kōon Hub: {err}");
    }
}

/// Checks again now, after the setting changed.
pub fn wake() {
    if let Some(sender) = WAKE.get() {
        let _ = sender.send(());
    }
}

fn run(paths: &Paths, wake: &Receiver<()>) {
    let state_file = paths.profile.join("updates.json");
    let mut wait = FIRST_CHECK;
    loop {
        if wake.recv_timeout(wait) == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        wait = LOCAL_INTERVAL;
        if Options::load(&paths.options_file).update_check {
            check(&state_file);
        } else {
            set_current(None);
        }
    }
}

/// Starts checking for as long as the browser runs.
pub fn start(paths: Paths) {
    let (sender, receiver) = mpsc::channel();
    if WAKE.set(sender).is_err() {
        return;
    }
    let spawned =
        std::thread::Builder::new().name("koon-updates".into()).spawn(move || run(&paths, &receiver));
    if let Err(err) = spawned {
        tracing::warn!("could not start the update thread: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_browser_release_only() {
        let json = r#"[
            {"tag_name": "v9.0.0"},
            {"tag_name": "browser-v0.1.2"},
            {"tag_name": "browser-v0.10.0", "draft": false, "prerelease": false},
            {"tag_name": "browser-v0.9.1"},
            {"tag_name": "browser-v1.0.0", "prerelease": true},
            {"tag_name": "browser-v2.0.0", "draft": true},
            {"tag_name": "browser-vnext"}
        ]"#;
        assert_eq!(latest_release(json), Some(Some("0.10.0".into())));
        assert_eq!(latest_release("[]"), Some(None));
        // A rate limit answer is not "no releases".
        assert_eq!(latest_release(r#"{"message": "API rate limit exceeded"}"#), None);
    }

    #[test]
    fn staged_from_rpm_ostree() {
        let json = r#"{"deployments": [
            {"staged": true, "checksum": "abc"},
            {"booted": true, "checksum": "def"}
        ]}"#;
        assert_eq!(staged_deployment(json), Some("abc".into()));
        assert_eq!(staged_deployment(r#"{"deployments": [{"booted": true}]}"#), None);
        assert_eq!(staged_deployment("not json"), None);
    }

    #[test]
    fn what_to_tell() {
        let release = Some(Update::Release { version: "0.2.0".into() });
        assert_eq!(decide(None, Some("0.2.0"), "0.1.0"), release);
        assert_eq!(decide(None, Some("0.1.0"), "0.1.0"), None);
        assert_eq!(decide(None, Some("0.1.0"), "0.2.0"), None);
        assert_eq!(decide(None, None, "0.1.0"), None);
        assert_eq!(
            decide(Some("abc".into()), Some("0.2.0"), "0.1.0"),
            Some(Update::Restart { id: "abc".into() })
        );
    }

    #[test]
    fn github_is_asked_once_a_day() {
        let state = State { checked: 1_000_000, ..State::default() };
        assert!(!state.release_check_due(1_000_000 + RELEASE_INTERVAL - 1));
        assert!(state.release_check_due(1_000_000 + RELEASE_INTERVAL));
        assert!(state.release_check_due(999_999));
        assert!(State::default().release_check_due(1_796_000_000));
    }

    #[test]
    fn state_roundtrip() {
        let path = std::env::temp_dir().join(format!("koon-browser-updates-{}.json", std::process::id()));
        let state =
            State { checked: 5, latest: Some("0.2.0".into()), notified: Some("release:0.2.0".into()) };
        state.save(&path);
        let loaded = State::load(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded, state);
        assert_eq!(State::load(&path), State::default());
    }
}
