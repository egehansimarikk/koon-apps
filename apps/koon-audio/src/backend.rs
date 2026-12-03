//! PipeWire queries and actions for `koon-audio`.

use std::path::PathBuf;
use std::time::Duration;

use koon_sys::{CommandSpec, config_dir, remove_file, run, run_ok, which, write_file};
use tracing::debug;

use crate::eq::{EqConfig, live_params, render_filter_chain};
use crate::parsers::{Graph, parse_pw_dump, parse_wpctl_status, parse_wpctl_volume};

const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// Which PipeWire tools exist (probed once at startup).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tools {
    pub pw_dump: bool,
    pub wpctl: bool,
    pub pactl: bool,
    pub pw_cli: bool,
    pub systemctl: bool,
}

impl Tools {
    pub fn detect() -> Self {
        Self {
            pw_dump: which("pw-dump").is_some(),
            wpctl: which("wpctl").is_some(),
            pactl: which("pactl").is_some(),
            pw_cli: which("pw-cli").is_some(),
            systemctl: which("systemctl").is_some(),
        }
    }
}

/// Where the graph snapshot came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    PwDump,
    Wpctl,
}

/// Reads the audio graph via `pw-dump`, falling back to `wpctl status`.
pub async fn snapshot(tools: Tools) -> Result<(Graph, Source), String> {
    let mut first_err = None;
    if tools.pw_dump {
        match run_ok("pw-dump", &["--no-colors"], QUERY_TIMEOUT).await {
            Ok(json) => match parse_pw_dump(&json) {
                Ok(graph) => return Ok((graph, Source::PwDump)),
                Err(e) => first_err = Some(e.to_string()),
            },
            Err(e) => first_err = Some(e.to_string()),
        }
        debug!("pw-dump failed ({first_err:?}); trying wpctl");
    }
    if tools.wpctl {
        let text = run_ok("wpctl", &["status"], QUERY_TIMEOUT).await.map_err(|e| e.to_string())?;
        let mut graph = parse_wpctl_status(&text);
        // `status` rounds and may omit mute state; ask for the default sink precisely.
        if let Ok(vol) = run_ok("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"], QUERY_TIMEOUT).await
            && let Some((pct, muted)) = parse_wpctl_volume(&vol)
            && let Some(name) = graph.default_sink.clone()
            && let Some(sink) = graph.sinks.iter_mut().find(|n| n.name == name)
        {
            sink.volume_percent = Some(pct);
            sink.muted = muted;
        }
        return Ok((graph, Source::Wpctl));
    }
    Err(first_err.unwrap_or_else(|| "neither pw-dump nor wpctl is installed".into()))
}

async fn wpctl(args: &[&str]) -> Result<(), String> {
    run_ok("wpctl", args, QUERY_TIMEOUT).await.map(drop).map_err(|e| e.to_string())
}

/// Sets a node's volume (percent on wpctl's scale).
pub async fn set_volume(id: u32, percent: u32) -> Result<(), String> {
    let level = format!("{:.2}", f64::from(percent.min(150)) / 100.0);
    wpctl(&["set-volume", &id.to_string(), &level]).await
}

/// Sets the default sink volume, addressing it by the `@DEFAULT_AUDIO_SINK@` alias.
pub async fn set_default_sink_volume(percent: u32) -> Result<(), String> {
    let level = format!("{:.2}", f64::from(percent.min(150)) / 100.0);
    wpctl(&["set-volume", "@DEFAULT_AUDIO_SINK@", &level]).await
}

pub async fn set_mute(id: u32, muted: bool) -> Result<(), String> {
    wpctl(&["set-mute", &id.to_string(), if muted { "1" } else { "0" }]).await
}

pub async fn set_default_sink_mute(muted: bool) -> Result<(), String> {
    wpctl(&["set-mute", "@DEFAULT_AUDIO_SINK@", if muted { "1" } else { "0" }]).await
}

pub async fn set_default(id: u32) -> Result<(), String> {
    wpctl(&["set-default", &id.to_string()]).await
}

// ---------------------------------------------------------------------------
// EQ
// ---------------------------------------------------------------------------

/// The PipeWire drop-in that loads the EQ filter-chain.
pub fn eq_conf_path() -> PathBuf {
    config_dir().join("pipewire/pipewire.conf.d/90-koon-eq.conf")
}

/// koon-audio's own settings (the last saved EQ, including when disabled).
pub fn settings_path() -> PathBuf {
    config_dir().join("koon/audio-eq.json")
}

/// Loads saved EQ settings; defaults when missing or invalid.
pub async fn load_settings() -> EqConfig {
    let installed = tokio::fs::try_exists(eq_conf_path()).await.unwrap_or(false);
    let mut cfg = match tokio::fs::read_to_string(settings_path()).await {
        Ok(json) => serde_json::from_str::<EqConfig>(&json).map(|c| c.clamped()).unwrap_or_default(),
        Err(_) => EqConfig::default(),
    };
    // The drop-in on disk is the source of truth for "enabled".
    cfg.enabled = installed;
    cfg
}

pub async fn save_settings(cfg: EqConfig) -> Result<(), String> {
    let json = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    write_file(&settings_path(), &json).await
}

/// Writes (or removes, when disabled) the filter-chain drop-in and saves settings.
pub async fn write_eq(cfg: EqConfig) -> Result<(), String> {
    if cfg.enabled {
        write_file(&eq_conf_path(), &render_filter_chain(&cfg)).await?;
    } else {
        remove_file(&eq_conf_path()).await?;
    }
    save_settings(cfg).await
}

/// Pushes all EQ controls to the running filter-chain node.
pub async fn apply_live(node_id: u32, cfg: EqConfig) -> Result<(), String> {
    let props = live_params(&cfg);
    let out = run("pw-cli", &["set-param", &node_id.to_string(), "Props", &props], QUERY_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    // pw-cli reports some errors on stdout with exit code 0.
    if !out.success() || out.stdout.contains("Error") || out.stderr.contains("Error") {
        return Err(format!("pw-cli set-param failed: {}", out.detail()));
    }
    Ok(())
}

/// Restarts the user's PipeWire services so a new drop-in is loaded.
pub fn restart_command() -> CommandSpec {
    CommandSpec::new("systemctl", &["--user", "restart", "pipewire.service", "pipewire-pulse.service"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_under_config_dir() {
        assert!(eq_conf_path().ends_with("pipewire/pipewire.conf.d/90-koon-eq.conf"));
        assert!(settings_path().ends_with("koon/audio-eq.json"));
        assert!(eq_conf_path().starts_with(config_dir()));
    }

    #[test]
    fn restart_targets_user_units() {
        assert_eq!(
            restart_command().display(),
            "systemctl --user restart pipewire.service pipewire-pulse.service"
        );
    }
}
