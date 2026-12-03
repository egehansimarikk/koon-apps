//! Async system command runners for `koon-perf`.
//!
//! Everything here is `async` (tokio) and returns cloneable errors so results
//! can be carried straight into iced messages without blocking the UI.

use std::collections::HashMap;
use std::time::Duration;

use koon_ipc::zbus::{self, Connection, zvariant::OwnedValue};
use koon_ipc::{GpuMode, PowerProfile};
use koon_sys::{SysError, which};
use tokio::sync::OnceCell;
use tracing::debug;

use crate::parsers::{
    self, NVIDIA_QUERY, NvidiaGpu, PendingAction, parse_nvidia_smi_csv, parse_supergfx_mode,
    parse_supergfx_pending, parse_supergfx_supported,
};

const NVIDIA_TIMEOUT: Duration = Duration::from_secs(1);
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const GPU_SWITCH_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error(transparent)]
    Sys(#[from] SysError),
    #[error("unexpected output from `{0}`")]
    Parse(String),
    #[error("D-Bus error: {0}")]
    DBus(String),
}

impl From<zbus::Error> for BackendError {
    fn from(err: zbus::Error) -> Self {
        Self::DBus(err.to_string())
    }
}

pub type Result<T, E = BackendError> = std::result::Result<T, E>;

/// Which optional tools are available on this system (probed once at startup).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tools {
    pub nvidia_smi: bool,
    pub supergfxctl: bool,
    pub powerprofilesctl: bool,
}

impl Tools {
    pub fn detect() -> Self {
        Self {
            nvidia_smi: which("nvidia-smi").is_some(),
            supergfxctl: which("supergfxctl").is_some(),
            powerprofilesctl: which("powerprofilesctl").is_some(),
        }
    }
}

/// Runs a command to completion and returns its stdout; non-zero exits are errors.
async fn run(program: &str, args: &[&str], timeout: Duration) -> Result<String> {
    Ok(koon_sys::run_ok(program, args, timeout).await?)
}

// ---------------------------------------------------------------------------
// NVIDIA
// ---------------------------------------------------------------------------

/// Queries all NVIDIA GPUs via `nvidia-smi` (1 s timeout).
pub async fn query_nvidia() -> Result<Vec<NvidiaGpu>> {
    let query = format!("--query-gpu={NVIDIA_QUERY}");
    let out = run("nvidia-smi", &[&query, "--format=csv,noheader,nounits"], NVIDIA_TIMEOUT).await?;
    let gpus = parse_nvidia_smi_csv(&out);
    if gpus.is_empty() {
        return Err(BackendError::Parse("nvidia-smi".into()));
    }
    Ok(gpus)
}

// ---------------------------------------------------------------------------
// Power profiles
// ---------------------------------------------------------------------------

#[zbus::proxy(
    interface = "org.freedesktop.UPower.PowerProfiles",
    default_service = "org.freedesktop.UPower.PowerProfiles",
    default_path = "/org/freedesktop/UPower/PowerProfiles"
)]
trait PowerProfiles {
    #[zbus(property)]
    fn active_profile(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn set_active_profile(&self, profile: &str) -> zbus::Result<()>;

    #[zbus(property)]
    fn profiles(&self) -> zbus::Result<Vec<HashMap<String, OwnedValue>>>;

    #[zbus(property)]
    fn performance_degraded(&self) -> zbus::Result<String>;
}

static SYSTEM_BUS: OnceCell<Connection> = OnceCell::const_new();

async fn system_bus() -> Result<&'static Connection> {
    SYSTEM_BUS.get_or_try_init(Connection::system).await.map_err(BackendError::from)
}

async fn power_proxy() -> Result<PowerProfilesProxy<'static>> {
    let conn = system_bus().await?;
    Ok(PowerProfilesProxy::builder(conn).cache_properties(zbus::proxy::CacheProperties::No).build().await?)
}

/// Where power-profile information came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSource {
    DBus,
    Cli,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PowerInfo {
    pub active: PowerProfile,
    pub available: Vec<PowerProfile>,
    /// Reason the performance profile is degraded (e.g. `lap-detected`), if any.
    pub degraded: Option<String>,
    pub source: PowerSource,
}

async fn dbus_power_state() -> Result<PowerInfo> {
    let proxy = power_proxy().await?;
    let active_raw = proxy.active_profile().await?;
    let active = active_raw.parse().map_err(|_| BackendError::Parse("PowerProfiles.ActiveProfile".into()))?;

    let mut available: Vec<PowerProfile> = proxy
        .profiles()
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| entry.get("Profile")?.downcast_ref::<&str>().ok()?.parse().ok())
        .collect();
    if available.is_empty() {
        available = PowerProfile::ALL.to_vec();
    }
    available.sort_by_key(|p| PowerProfile::ALL.iter().position(|q| q == p));

    let degraded = proxy.performance_degraded().await.ok().filter(|s| !s.is_empty());
    Ok(PowerInfo { active, available, degraded, source: PowerSource::DBus })
}

async fn cli_power_state() -> Result<PowerInfo> {
    let out = run("powerprofilesctl", &["list"], QUERY_TIMEOUT).await?;
    let (mut available, active) = parsers::parse_powerprofilesctl_list(&out);
    let active = match active {
        Some(active) => active,
        None => {
            let out = run("powerprofilesctl", &["get"], QUERY_TIMEOUT).await?;
            parsers::parse_powerprofilesctl_get(&out)
                .ok_or_else(|| BackendError::Parse("powerprofilesctl get".into()))?
        }
    };
    if available.is_empty() {
        available = PowerProfile::ALL.to_vec();
    }
    available.sort_by_key(|p| PowerProfile::ALL.iter().position(|q| q == p));
    Ok(PowerInfo { active, available, degraded: None, source: PowerSource::Cli })
}

/// Reads the active power profile, preferring D-Bus and falling back to
/// `powerprofilesctl`.
pub async fn power_state() -> Result<PowerInfo> {
    match dbus_power_state().await {
        Ok(info) => Ok(info),
        Err(dbus_err) => {
            debug!("PowerProfiles D-Bus unavailable ({dbus_err}), trying powerprofilesctl");
            cli_power_state().await.map_err(|cli_err| match cli_err {
                BackendError::Sys(SysError::NotFound(_)) => dbus_err,
                other => other,
            })
        }
    }
}

/// Switches the power profile and returns the resulting state.
pub async fn set_power_profile(profile: PowerProfile) -> Result<PowerInfo> {
    let via_dbus =
        async { power_proxy().await?.set_active_profile(profile.as_str()).await.map_err(BackendError::from) }
            .await;
    if let Err(dbus_err) = via_dbus {
        debug!("setting profile over D-Bus failed ({dbus_err}), trying powerprofilesctl");
        run("powerprofilesctl", &["set", profile.as_str()], QUERY_TIMEOUT).await.map_err(|cli_err| {
            match cli_err {
                BackendError::Sys(SysError::NotFound(_)) => dbus_err,
                other => other,
            }
        })?;
    }
    power_state().await
}

// ---------------------------------------------------------------------------
// GPU mode (supergfxctl)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct GpuInfo {
    pub mode: GpuMode,
    pub supported: Vec<GpuMode>,
    pub pending_action: PendingAction,
    /// Mode that will become active after the pending action, if any.
    pub pending_mode: Option<GpuMode>,
}

impl GpuInfo {
    /// The mode the user should see as "selected".
    pub fn target_mode(&self) -> GpuMode {
        self.pending_mode.unwrap_or(self.mode)
    }
}

/// Reads the current, supported and pending GPU modes.
pub async fn gpu_state() -> Result<GpuInfo> {
    let (mode, supported, action, pending) = tokio::join!(
        run("supergfxctl", &["-g"], QUERY_TIMEOUT),
        run("supergfxctl", &["-s"], QUERY_TIMEOUT),
        run("supergfxctl", &["-p"], QUERY_TIMEOUT),
        run("supergfxctl", &["-P"], QUERY_TIMEOUT),
    );
    let mode = parse_supergfx_mode(&mode?).ok_or_else(|| BackendError::Parse("supergfxctl -g".into()))?;
    let mut supported = supported.map(|s| parse_supergfx_supported(&s)).unwrap_or_default();
    if !supported.contains(&mode) && mode != GpuMode::Unknown {
        supported.insert(0, mode);
    }
    let pending_action = action.map(|s| parse_supergfx_pending(&s)).unwrap_or_default();
    let pending_mode =
        pending.ok().and_then(|s| parse_supergfx_mode(&s)).filter(|m| *m != GpuMode::Unknown && *m != mode);
    Ok(GpuInfo { mode, supported, pending_action, pending_mode })
}

/// Requests a GPU mode switch and returns the resulting state.
pub async fn set_gpu_mode(mode: GpuMode) -> Result<GpuInfo> {
    run("supergfxctl", &["-m", mode.as_str()], GPU_SWITCH_TIMEOUT).await?;
    gpu_state().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_wraps_sys_errors() {
        let err = run("definitely-not-a-real-binary-koon", &[], QUERY_TIMEOUT).await.unwrap_err();
        assert_eq!(err, BackendError::Sys(SysError::NotFound("definitely-not-a-real-binary-koon".into())));
        assert_eq!(err.to_string(), "`definitely-not-a-real-binary-koon` is not installed");
        assert_eq!(run("sh", &["-c", "echo hi"], QUERY_TIMEOUT).await.unwrap(), "hi\n");
    }
}
