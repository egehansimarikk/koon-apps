//! Async system command runners for `koon-hub`.
//!
//! Process execution lives in [`koon_sys`]; this module holds the hub-specific
//! queries (update checks, recipes, gaming stack). Privileged commands are
//! wrapped with [`elevate`] so they prompt through polkit instead of a TTY.

use std::path::{Path, PathBuf};
use std::time::Duration;

use koon_sys::LogStream;
pub use koon_sys::{CmdEvent, CommandSpec, Output, elevate, run_ok, stream_command};
use koon_sys::{SysError, config_dir, remove_file, run, spawn_detached, which, write_file};
use tracing::debug;

use crate::bootc::{self, SystemImage};
use crate::parsers::{
    self, JustRecipe, OstreeStatus, parse_flatpak_updates, parse_rpm_installed, parse_rpm_ostree_status,
    parse_rpm_ostree_status_json, parse_upgrade_check,
};

/// Justfile that ships the Kōon setup recipes.
pub const KOON_JUSTFILE: &str = "/usr/share/ublue-os/just/60-koon.just";
pub const STEAM_FLATPAK: &str = "com.valvesoftware.Steam";
const QUERY_TIMEOUT: Duration = Duration::from_secs(20);
const CHECK_TIMEOUT: Duration = Duration::from_secs(180);

/// Exists on systems booted from an ostree deployment, which includes bootc.
pub const OSTREE_MARKER: &str = "/run/ostree-booted";

/// Which optional tools exist on this system (probed once at startup).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tools {
    pub bootc: bool,
    pub rpm_ostree: bool,
    pub flatpak: bool,
    pub ujust: bool,
    pub rpm: bool,
    pub systemctl: bool,
    pub akmods: bool,
    pub gamemoderun: bool,
    pub mangohud: bool,
    pub curl: bool,
    pub powerprofilesctl: bool,
    pub koon_perf: bool,
}

impl Tools {
    pub fn detect() -> Self {
        Self::detect_with(Path::new(OSTREE_MARKER).exists())
    }

    fn detect_with(image_booted: bool) -> Self {
        let tools = Self {
            bootc: which("bootc").is_some(),
            rpm_ostree: which("rpm-ostree").is_some(),
            flatpak: which("flatpak").is_some(),
            ujust: which("ujust").is_some(),
            rpm: which("rpm").is_some(),
            systemctl: which("systemctl").is_some(),
            akmods: which("akmods").is_some(),
            gamemoderun: which("gamemoderun").is_some(),
            mangohud: which("mangohud").is_some(),
            curl: which("curl").is_some(),
            powerprofilesctl: which("powerprofilesctl").is_some(),
            koon_perf: which("koon-perf").is_some(),
        };
        tools.for_boot(image_booted)
    }

    /// `bootc` and `rpm-ostree` manage the image the system was booted from.
    /// On any other system (a development machine such as PikaOS, a
    /// container), even when they are installed they have nothing to
    /// report, and asking them only produces errors.
    fn for_boot(self, image_booted: bool) -> Self {
        Self { bootc: self.bootc && image_booted, rpm_ostree: self.rpm_ostree && image_booted, ..self }
    }

    /// `true` if the component's launcher is already on `PATH`.
    fn has_binary(self, c: Component) -> bool {
        match c {
            Component::GameMode => self.gamemoderun,
            Component::MangoHud => self.mangohud,
            Component::Steam => false,
        }
    }
}

/// Shows the Updates tab: in the running hub, or else in a new
/// one, which opens there.
pub async fn open_maintenance() -> Result<(), String> {
    if koon_ipc::request_show_maintenance().await.is_ok() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    spawn_detached(&exe.to_string_lossy(), &[]).map(|_| ()).map_err(|e| e.to_string())
}

/// Starts Kōon Performance.
pub fn open_performance() -> Result<(), String> {
    spawn_detached("koon-perf", &[]).map(|_| ()).map_err(|e| e.to_string())
}

pub async fn reboot() -> Result<(), String> {
    run_ok("systemctl", &["reboot"], Duration::from_secs(30)).await.map(|_| ()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Update checks
// ---------------------------------------------------------------------------

/// Result of checking for OS and Flatpak updates.
#[derive(Debug, Clone, Default)]
pub struct UpdateCheck {
    pub bootc: Option<Result<SystemImage, String>>,
    pub ostree: Option<Result<OstreeStatus, String>>,
    /// `Some(true)` if an OS update is available.
    pub os_update: Option<Result<Option<bool>, String>>,
    /// Which update `os_update` found (version and digest), when it names one.
    pub os_update_id: Option<String>,
    pub flatpak: Option<Result<Vec<String>, String>>,
    /// What the Flatpak updates download, when the remote says.
    pub flatpak_bytes: Option<u64>,
    /// Transcript to append to the updates log.
    pub log: Vec<(LogStream, String)>,
}

fn transcript(log: &mut Vec<(LogStream, String)>, cmd: &str, result: &Result<Output, SysError>) {
    log.push((LogStream::Info, format!("$ {cmd}")));
    match result {
        Ok(out) => {
            log.extend(
                out.stdout
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| (LogStream::Stdout, l.to_owned())),
            );
            log.extend(
                out.stderr
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| (LogStream::Stderr, l.to_owned())),
            );
            if !out.success() {
                log.push((LogStream::Info, format!("exit code {}", out.code)));
            }
        }
        Err(err) => log.push((LogStream::Stderr, err.to_string())),
    }
}

/// Reads deployment status (JSON first, text fallback).
pub async fn ostree_status() -> Result<OstreeStatus, String> {
    let json = run_ok("rpm-ostree", &["status", "--json"], QUERY_TIMEOUT).await.map_err(|e| e.to_string())?;
    match parse_rpm_ostree_status_json(&json) {
        Ok(status) => Ok(status),
        Err(err) => {
            debug!("{err}; falling back to text status");
            let text = run_ok("rpm-ostree", &["status"], QUERY_TIMEOUT).await.map_err(|e| e.to_string())?;
            parse_rpm_ostree_status(&text).map_err(|e| e.to_string())
        }
    }
}

/// Reads `bootc status`. This fails where bootc only answers to root; callers
/// then rely on rpm-ostree (see [`bootc::resolve`]).
pub async fn bootc_status() -> Result<SystemImage, String> {
    let json =
        run_ok("bootc", &["status", "--format=json"], QUERY_TIMEOUT).await.map_err(|e| e.to_string())?;
    bootc::parse_status(&json)
}

/// The system image state from whichever tools exist.
pub async fn system_image(tools: Tools) -> Option<Result<SystemImage, String>> {
    let bootc = async { if tools.bootc { Some(bootc_status().await) } else { None } };
    let ostree = async { if tools.rpm_ostree { Some(ostree_status().await) } else { None } };
    let (bootc, ostree) = tokio::join!(bootc, ostree);
    bootc::resolve(bootc.as_ref(), ostree.as_ref())
}

const FLATPAK_UPDATES: [&str; 3] = ["remote-ls", "--updates", "--columns=application,download-size"];

/// Checks the system image and Flatpak for pending updates (concurrently).
pub async fn check_updates(tools: Tools) -> UpdateCheck {
    let mut check = UpdateCheck::default();

    let ostree = async {
        if !tools.rpm_ostree {
            return None;
        }
        let status = ostree_status().await;
        let upgrade = run("rpm-ostree", &["upgrade", "--check"], CHECK_TIMEOUT).await;
        Some((status, upgrade))
    };
    let flatpak = async {
        if !tools.flatpak {
            return None;
        }
        Some(run("flatpak", &FLATPAK_UPDATES, CHECK_TIMEOUT).await)
    };
    let bootc = async { if tools.bootc { Some(bootc_status().await) } else { None } };
    let (ostree, flatpak, bootc) = tokio::join!(ostree, flatpak, bootc);

    if let Some(result) = bootc {
        check.log.push((LogStream::Info, "$ bootc status --format=json".into()));
        if let Err(err) = &result {
            check.log.push((LogStream::Info, err.clone()));
        }
        check.bootc = Some(result);
    }

    if let Some((status, upgrade)) = ostree {
        check.log.push((LogStream::Info, "$ rpm-ostree status --json".into()));
        match &status {
            Ok(s) => {
                for d in &s.deployments {
                    let marker = if d.booted {
                        "●"
                    } else if d.staged {
                        "↑"
                    } else {
                        " "
                    };
                    check.log.push((
                        LogStream::Stdout,
                        format!("{marker} {} {}", d.version.as_deref().unwrap_or("?"), d.origin),
                    ));
                }
            }
            Err(e) => check.log.push((LogStream::Stderr, e.clone())),
        }
        check.ostree = Some(status);

        transcript(&mut check.log, "rpm-ostree upgrade --check", &upgrade);
        check.os_update_id = upgrade
            .as_ref()
            .ok()
            .and_then(|out| parsers::upgrade_fingerprint(&format!("{}\n{}", out.stdout, out.stderr)));
        check.os_update = Some(upgrade.map_err(|e| e.to_string()).and_then(|out| {
            let text = format!("{}\n{}", out.stdout, out.stderr);
            match parse_upgrade_check(&text) {
                Some(v) => Ok(Some(v)),
                // rpm-ostree exits 77 when there is nothing new.
                None if out.code == 77 => Ok(Some(false)),
                None if out.success() => Ok(None),
                None => Err(format!("rpm-ostree upgrade --check failed ({})", out.code)),
            }
        }));
    }

    if let Some(result) = flatpak {
        transcript(&mut check.log, &format!("flatpak {}", FLATPAK_UPDATES.join(" ")), &result);
        if let Ok(out) = result.as_ref()
            && out.success()
        {
            check.flatpak_bytes = parsers::flatpak_download_size(&out.stdout);
        }
        check.flatpak = Some(result.map_err(|e| e.to_string()).and_then(|out| {
            if out.success() {
                Ok(parse_flatpak_updates(&out.stdout))
            } else {
                Err(format!("flatpak exited with {}: {}", out.code, out.stderr.trim()))
            }
        }));
    }

    check
}

// ---------------------------------------------------------------------------
// Setup recipes
// ---------------------------------------------------------------------------

/// Reads and parses the Kōon justfile; `None` if it is missing.
pub async fn koon_recipes() -> Option<Vec<JustRecipe>> {
    let source = tokio::fs::read_to_string(KOON_JUSTFILE).await.ok()?;
    Some(parsers::parse_just_recipes(&source))
}

// ---------------------------------------------------------------------------
// Gaming stack
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Component {
    GameMode,
    MangoHud,
    Steam,
}

impl Component {
    pub const ALL: [Component; 3] = [Self::GameMode, Self::MangoHud, Self::Steam];

    pub fn label(self) -> &'static str {
        match self {
            Self::GameMode => "GameMode",
            Self::MangoHud => "MangoHud",
            Self::Steam => "Steam",
        }
    }

    /// What the toggle controls: a `koon-i18n` key.
    pub fn toggle_description(self) -> &'static str {
        match self {
            Self::GameMode => "hub.main.gamemode_description",
            Self::MangoHud => "hub.main.mangohud_description",
            Self::Steam => "hub.main.steam_description",
        }
    }

    fn rpm_name(self) -> &'static str {
        match self {
            Self::GameMode => "gamemode",
            Self::MangoHud => "mangohud",
            Self::Steam => "steam",
        }
    }
}

/// How a component is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    Missing,
    Rpm,
    Flatpak,
    /// On `PATH`: part of the system image, or installed some other way.
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentStatus {
    pub install: Install,
    /// Toggle state (see [`Component::toggle_description`]).
    pub enabled: bool,
    /// Currently running (daemon active / Steam process alive).
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamingStatus {
    pub gamemode: ComponentStatus,
    pub mangohud: ComponentStatus,
    pub steam: ComponentStatus,
}

impl GamingStatus {
    pub fn get(&self, c: Component) -> ComponentStatus {
        match c {
            Component::GameMode => self.gamemode,
            Component::MangoHud => self.mangohud,
            Component::Steam => self.steam,
        }
    }
}

fn mangohud_env_file() -> PathBuf {
    config_dir().join("environment.d/90-koon-mangohud.conf")
}

fn steam_autostart_file() -> PathBuf {
    config_dir().join("autostart/koon-steam.desktop")
}

async fn systemctl_user(args: &[&str]) -> Option<String> {
    let mut full = vec!["--user"];
    full.extend_from_slice(args);
    run("systemctl", &full, QUERY_TIMEOUT).await.ok().map(|o| o.stdout.trim().to_owned())
}

/// Detects install / enabled / running state of the gaming stack.
pub async fn gaming_status(tools: Tools) -> GamingStatus {
    let rpm_names = ["gamemode", "mangohud", "steam"];
    let rpm = async {
        if !tools.rpm {
            return Vec::new();
        }
        let mut args = vec!["-q", "--queryformat", "%{NAME}\n"];
        args.extend_from_slice(&rpm_names);
        match run("rpm", &args, QUERY_TIMEOUT).await {
            Ok(out) => parse_rpm_installed(&out.stdout, &rpm_names),
            Err(_) => Vec::new(),
        }
    };
    let steam_flatpak = async {
        tools.flatpak
            && run("flatpak", &["info", STEAM_FLATPAK], QUERY_TIMEOUT).await.is_ok_and(|o| o.success())
    };
    let gamemode_active = async {
        if !tools.systemctl {
            return (false, false);
        }
        let (enabled, active) = tokio::join!(
            systemctl_user(&["is-enabled", "gamemoded.service"]),
            systemctl_user(&["is-active", "gamemoded.service"]),
        );
        (enabled.as_deref() == Some("enabled"), active.as_deref() == Some("active"))
    };
    let steam_running =
        async { run("pgrep", &["-x", "steam"], QUERY_TIMEOUT).await.is_ok_and(|o| o.success()) };
    let (rpm, steam_flatpak, (gm_enabled, gm_active), steam_running) =
        tokio::join!(rpm, steam_flatpak, gamemode_active, steam_running);

    let rpm_install = |c: Component| component_install(c, tools, &rpm);
    let steam_install = match rpm_install(Component::Steam) {
        Install::Rpm => Install::Rpm,
        _ if steam_flatpak => Install::Flatpak,
        _ if which("steam").is_some() => Install::Rpm,
        _ => Install::Missing,
    };

    let mangohud_enabled = tokio::fs::read_to_string(mangohud_env_file())
        .await
        .is_ok_and(|s| s.lines().any(|l| l.trim() == "MANGOHUD=1"));
    let steam_autostart = tokio::fs::try_exists(steam_autostart_file()).await.unwrap_or(false);

    GamingStatus {
        gamemode: ComponentStatus {
            install: rpm_install(Component::GameMode),
            enabled: gm_enabled || gm_active,
            running: gm_active,
        },
        mangohud: ComponentStatus {
            install: rpm_install(Component::MangoHud),
            enabled: mangohud_enabled,
            running: mangohud_enabled,
        },
        steam: ComponentStatus { install: steam_install, enabled: steam_autostart, running: steam_running },
    }
}

fn component_install(c: Component, tools: Tools, rpm: &[&str]) -> Install {
    if tools.has_binary(c) {
        Install::System
    } else if rpm.contains(&c.rpm_name()) {
        Install::Rpm
    } else {
        Install::Missing
    }
}

/// The command that installs a missing component, if one applies here.
///
/// rpm-ostree layering is privileged and goes through [`elevate`]. It is never
/// offered on bootc systems, where a layered package stops image updates, or
/// for a component that is already there. Steam is a Flatpak, installed from
/// [`crate::launchers`].
pub fn install_command(c: Component, tools: Tools) -> Option<CommandSpec> {
    install_command_with(c, tools, elevate)
}

fn install_command_with(
    c: Component,
    tools: Tools,
    elevate: impl Fn(CommandSpec) -> CommandSpec,
) -> Option<CommandSpec> {
    match c {
        Component::GameMode | Component::MangoHud
            if tools.rpm_ostree && !tools.bootc && !tools.has_binary(c) =>
        {
            Some(elevate(CommandSpec::new("rpm-ostree", &["install", "-y", "--idempotent", c.rpm_name()])))
        }
        _ => None,
    }
}

/// Removes the Steam login entry if it starts the Flatpak, after the Flatpak
/// was uninstalled.
pub async fn remove_flatpak_steam_autostart() {
    let path = steam_autostart_file();
    let flatpak = tokio::fs::read_to_string(&path).await.is_ok_and(|s| s.contains(STEAM_FLATPAK));
    if flatpak && let Err(err) = remove_file(&path).await {
        tracing::warn!("cannot remove the Steam login entry: {err}");
    }
}

/// Applies a gaming toggle. Returns a short description of what was done.
pub async fn set_component_enabled(c: Component, enabled: bool, install: Install) -> Result<String, String> {
    match c {
        Component::GameMode => {
            let verb = if enabled { "enable" } else { "disable" };
            run_ok("systemctl", &["--user", verb, "--now", "gamemoded.service"], QUERY_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            Ok(format!("GameMode daemon {verb}d"))
        }
        Component::MangoHud => {
            let path = mangohud_env_file();
            if enabled {
                write_file(&path, "# Managed by koon-hub: enable MangoHud for all games\nMANGOHUD=1\n")
                    .await?;
                Ok("MangoHud overlay enabled globally — log out and back in to apply".into())
            } else {
                remove_file(&path).await?;
                Ok("MangoHud global overlay disabled — log out and back in to apply".into())
            }
        }
        Component::Steam => {
            let path = steam_autostart_file();
            if enabled {
                let exec = match install {
                    Install::Flatpak => format!("flatpak run {STEAM_FLATPAK} -silent"),
                    _ => "steam -silent".to_owned(),
                };
                let desktop = format!(
                    "[Desktop Entry]\nType=Application\nName=Steam (silent)\nComment=Added by koon-hub\nExec={exec}\nIcon=steam\nX-GNOME-Autostart-enabled=true\n"
                );
                write_file(&path, &desktop).await?;
                Ok("Steam will start minimised at login".into())
            } else {
                remove_file(&path).await?;
                Ok("Steam autostart disabled".into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_commands_depend_on_tools() {
        let pkexec = |spec| koon_sys::elevate_with(spec, false, true);
        let none = Tools::default();
        assert!(install_command_with(Component::GameMode, none, pkexec).is_none());
        let ostree = Tools { rpm_ostree: true, flatpak: true, ..none };
        assert_eq!(
            install_command_with(Component::GameMode, ostree, pkexec).unwrap().display(),
            "pkexec rpm-ostree install -y --idempotent gamemode"
        );
        // Steam is never layered; its launcher card installs the Flatpak.
        assert!(install_command_with(Component::Steam, ostree, pkexec).is_none());
    }

    #[test]
    fn image_tools_need_an_image_boot() {
        let tools = Tools { bootc: true, rpm_ostree: true, flatpak: true, ..Tools::default() };
        assert_eq!(tools.for_boot(true), tools);
        let off = tools.for_boot(false);
        assert!(!off.bootc && !off.rpm_ostree, "nothing to manage on a system not booted from an image");
        assert!(off.flatpak, "other tools are untouched");
        // With no image tool at all the gate changes nothing.
        let none = Tools { flatpak: true, ..Tools::default() };
        assert_eq!(none.for_boot(false), none);
    }

    #[test]
    fn present_or_bootc_components_are_never_layered() {
        let pkexec = |spec| koon_sys::elevate_with(spec, false, true);
        let ostree = Tools { rpm_ostree: true, flatpak: true, ..Tools::default() };
        let built_in = Tools { gamemoderun: true, mangohud: true, ..ostree };
        let bootc = Tools { bootc: true, ..ostree };
        for c in [Component::GameMode, Component::MangoHud] {
            assert_eq!(component_install(c, built_in, &[]), Install::System);
            assert!(install_command_with(c, built_in, pkexec).is_none());
            // Missing from a bootc image: still not layered.
            assert_eq!(component_install(c, bootc, &[]), Install::Missing);
            assert!(install_command_with(c, bootc, pkexec).is_none());
        }
        assert_eq!(component_install(Component::MangoHud, ostree, &["mangohud"]), Install::Rpm);
        assert_eq!(component_install(Component::Steam, built_in, &[]), Install::Missing);
    }
}
