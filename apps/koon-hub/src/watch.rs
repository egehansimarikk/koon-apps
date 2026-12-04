//! `koon-hub --watch-errors`: a headless user-session service that raises an
//! alert when a critical systemd unit fails or a [`crate::health`] check finds a
//! problem. It uses only standard system tools, sysfs, D-Bus and freedesktop
//! notifications, so it behaves the same on every desktop.
//!
//! Overheating and memory pressure happen while the computer is in use, so they
//! only send a notification with buttons; its dialog opens on request.

use std::collections::HashSet;
use std::sync::mpsc::Sender;
use std::time::Duration;

use futures::{FutureExt, StreamExt, stream};
use koon_ipc::HUB_WATCH_BUS_NAME;
use koon_ipc::zbus::{
    self, Connection,
    fdo::{DBusProxy, RequestNameFlags},
};
use koon_sys::{run, run_ok, which};
use tracing::{info, warn};

use crate::alert::{self, Failure, Payload, Scope};
use crate::health::{self, Health};
use koon_i18n::Lang;

const SYSTEM_UNITS: [&str; 5] = [
    "bootc-fetch-apply-updates.service",
    "supergfxd.service",
    "nvidia-powerd.service",
    "bluetooth.service",
    "NetworkManager.service",
];
const USER_UNITS: [&str; 3] = ["pipewire.service", "pipewire-pulse.service", "wireplumber.service"];
/// Comma-separated additional user units, for testing the watcher.
const EXTRA_USER_UNITS_ENV: &str = "KOON_HUB_EXTRA_USER_UNITS";

/// Lets the desktop's notification service come up after login.
const STARTUP_DELAY: Duration = Duration::from_secs(5);
/// Re-check even without a signal, in case one was missed. The health checks
/// run at this pace only.
const FALLBACK_POLL: Duration = Duration::from_secs(60);
/// Collects the burst of signals a single state change produces.
const SETTLE: Duration = Duration::from_millis(500);
const QUERY_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct UnitState {
    id: String,
    active_state: String,
    result: String,
}

/// Parses `systemctl show -p Id -p ActiveState -p Result a b …`: one block of
/// `Key=value` lines per unit, separated by blank lines.
fn parse_show(output: &str) -> Vec<UnitState> {
    output
        .split("\n\n")
        .filter_map(|block| {
            let mut unit = UnitState::default();
            for (key, value) in block.lines().filter_map(|l| l.split_once('=')) {
                match key {
                    "Id" => unit.id = value.to_owned(),
                    "ActiveState" => unit.active_state = value.to_owned(),
                    "Result" => unit.result = value.to_owned(),
                    _ => {}
                }
            }
            (!unit.id.is_empty()).then_some(unit)
        })
        .collect()
}

/// Units that already raised an alert and have not recovered since, so one
/// failure (including its failed retries) alerts once.
#[derive(Debug, Default)]
struct Episodes(HashSet<(Scope, String)>);

impl Episodes {
    /// `true` if this state starts a new failure.
    fn observe(&mut self, scope: Scope, unit: &UnitState) -> bool {
        let key = (scope, unit.id.clone());
        match unit.active_state.as_str() {
            "failed" => return self.0.insert(key),
            "active" => {
                self.0.remove(&key);
            }
            // A finished one-shot service (the updater) that succeeded.
            "inactive" if unit.result == "success" => {
                self.0.remove(&key);
            }
            _ => {}
        }
        false
    }
}

async fn read_states(scope: Scope, units: &[String]) -> Vec<UnitState> {
    let mut args = Vec::new();
    if scope == Scope::User {
        args.push("--user");
    }
    args.extend(["show", "--property=Id", "--property=ActiveState", "--property=Result"]);
    args.extend(units.iter().map(String::as_str));
    match run("systemctl", &args, QUERY_TIMEOUT).await {
        Ok(out) => parse_show(&out.stdout),
        Err(err) => {
            warn!("cannot read unit states: {err}");
            Vec::new()
        }
    }
}

fn user_units(extra: Option<String>) -> Vec<String> {
    let extra = extra.unwrap_or_default();
    USER_UNITS
        .iter()
        .map(|u| (*u).to_owned())
        .chain(extra.split(',').map(str::trim).filter(|u| alert::valid_unit_name(u)).map(str::to_owned))
        .collect()
}

/// Notifies about a hardware warning and follows its buttons, without holding
/// up the watcher.
fn announce(payload: Payload, lang: Lang, dialogs: Sender<Payload>, dry_run: bool) {
    tokio::spawn(async move {
        let power_saver = which("powerprofilesctl").is_some() || dry_run;
        match alert::notify_with_buttons(&payload, lang, power_saver).await {
            Ok(Some(key)) if key == alert::SHOW_DETAILS => {
                let _ = dialogs.send(payload);
            }
            Ok(Some(key)) if key == alert::USE_POWER_SAVER => {
                let command = alert::power_saver_command();
                if dry_run {
                    println!("[dry run] would run: {}", command.display());
                    return;
                }
                let args: Vec<&str> = command.args.iter().map(String::as_str).collect();
                if let Err(err) = run_ok(&command.program, &args, QUERY_TIMEOUT).await {
                    warn!("cannot switch to Power Saver: {err}");
                    // The dialog can retry and shows why it fails.
                    let _ = dialogs.send(payload);
                }
            }
            Ok(_) => {}
            // No notification service: the dialog is the only way to say it.
            Err(err) => {
                warn!("could not send a notification: {err}");
                let _ = dialogs.send(payload);
            }
        }
    });
}

/// What woke the watcher.
enum Wake {
    /// The fallback timer: units and the slow health checks.
    Poll,
    Units,
    /// Time to read temperatures and memory.
    Sample,
}

/// Claims the watcher's bus name. A watcher started by a newer session takes
/// it over, so a leftover one (with a stale display) exits.
async fn claim_name(session: &Connection) -> zbus::Result<()> {
    // No methods are served; creating the (empty) object server first tells
    // zbus that no incoming call can be missed.
    session.object_server();
    let flags =
        RequestNameFlags::AllowReplacement | RequestNameFlags::ReplaceExisting | RequestNameFlags::DoNotQueue;
    session.request_name_with_flags(HUB_WATCH_BUS_NAME, flags).await?;
    Ok(())
}

/// Runs until the session ends or another watcher replaces this one.
pub async fn run_watcher(dry_run: bool) -> Result<(), String> {
    let failed = |e: zbus::Error| format!("cannot start the watcher: {e}");
    let session = Connection::session().await.map_err(failed)?;
    // Subscribe before claiming the name, so losing it cannot be missed.
    let bus = DBusProxy::new(&session).await.map_err(failed)?;
    let mut name_lost = bus.receive_name_lost().await.map_err(failed)?;
    claim_name(&session).await.map_err(failed)?;

    let system_units: Vec<String> = SYSTEM_UNITS.iter().map(|u| (*u).to_owned()).collect();
    let user_units = user_units(std::env::var(EXTRA_USER_UNITS_ENV).ok());

    let mut signals = Vec::new();
    let system = match Connection::system().await {
        Ok(system) => Some(system),
        Err(err) => {
            warn!("no system bus, polling instead: {err}");
            None
        }
    };
    if let Some(system) = &system {
        match koon_ipc::systemd::unit_changes(system, &system_units).await {
            Ok(stream) => signals.push(stream),
            Err(err) => warn!("no system unit signals, polling instead: {err}"),
        }
    }
    match koon_ipc::systemd::unit_changes(&session, &user_units).await {
        Ok(stream) => signals.push(stream),
        Err(err) => warn!("no user unit signals, polling instead: {err}"),
    }
    let mut changes = stream::select_all(signals).chain(stream::pending());

    // Dialogs open one at a time on their own thread, so a burst of failures
    // does not bury the screen and exiting never waits for an open window.
    let (dialogs, queue) = std::sync::mpsc::channel::<Payload>();
    std::thread::spawn(move || {
        for payload in queue {
            if let Err(err) = alert::show_and_wait(&payload, dry_run) {
                warn!("cannot show the alert window: {err}");
            }
        }
    });

    let lang = Lang::detect();
    let mut episodes = Episodes::default();
    let mut health = Health::default();
    tokio::time::sleep(STARTUP_DELAY).await;
    let mut poll = tokio::time::interval(FALLBACK_POLL);
    let mut sample = tokio::time::interval(health::SAMPLE_INTERVAL);
    info!("watching {} system and {} user units", system_units.len(), user_units.len());

    loop {
        let wake = tokio::select! {
            _ = poll.tick() => Wake::Poll,
            _ = sample.tick() => Wake::Sample,
            Some(()) = changes.next() => {
                tokio::time::sleep(SETTLE).await;
                while changes.next().now_or_never().flatten().is_some() {}
                Wake::Units
            }
            _ = name_lost.next() => return Ok(()),
        };
        if matches!(wake, Wake::Sample) {
            for (failure, log) in health.sample().await {
                warn!("health check: {failure:?}");
                let payload = Payload { log, ..Payload::new(failure) };
                announce(payload, lang, dialogs.clone(), dry_run);
            }
            continue;
        }
        for (scope, units) in [(Scope::System, &system_units), (Scope::User, &user_units)] {
            for state in read_states(scope, units).await {
                if !episodes.observe(scope, &state) || !alert::valid_unit_name(&state.id) {
                    continue;
                }
                warn!("unit failed: {} ({scope:?}, result {})", state.id, state.result);
                let payload = Payload::new(Failure::UnitFailed { unit: state.id, scope });
                alert::notify(&payload, lang).await;
                let _ = dialogs.send(payload);
            }
        }
        if matches!(wake, Wake::Poll) {
            for failure in health.check(system.as_ref()).await {
                warn!("health check: {failure:?}");
                let payload = Payload::new(failure);
                alert::notify(&payload, lang).await;
                let _ = dialogs.send(payload);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(active_state: &str, result: &str) -> UnitState {
        UnitState { id: "a.service".into(), active_state: active_state.into(), result: result.into() }
    }

    #[test]
    fn parses_systemctl_show() {
        let out = "Result=exit-code\nId=a.service\nActiveState=failed\n\nId=b.service\nActiveState=active\nResult=success\n";
        let units = parse_show(out);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0], state("failed", "exit-code"));
        assert_eq!(units[1].id, "b.service");
        assert!(parse_show("").is_empty());
    }

    #[test]
    fn one_alert_per_failure_episode() {
        let mut episodes = Episodes::default();
        let failed = state("failed", "exit-code");
        assert!(episodes.observe(Scope::System, &failed));
        assert!(!episodes.observe(Scope::System, &failed));
        // A retry that fails again belongs to the same episode.
        assert!(!episodes.observe(Scope::System, &state("activating", "success")));
        assert!(!episodes.observe(Scope::System, &failed));
        // The same name on the user manager is a different unit.
        assert!(episodes.observe(Scope::User, &failed));
        // Recovery re-arms it.
        assert!(!episodes.observe(Scope::System, &state("inactive", "success")));
        assert!(episodes.observe(Scope::System, &failed));
        assert!(!episodes.observe(Scope::System, &state("active", "success")));
        assert!(episodes.observe(Scope::System, &failed));
    }

    #[test]
    fn extra_units_are_validated() {
        let units = user_units(Some(" koon-fail-test.service ,--bad,x.timer".into()));
        assert_eq!(units.len(), USER_UNITS.len() + 1);
        assert_eq!(units.last().unwrap(), "koon-fail-test.service");
    }
}
