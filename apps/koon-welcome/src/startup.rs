//! "Show on startup". Shared with the earlier welcome window of Kōon OS:
//!
//! * `~/.config/koon-os/welcome.conf`, `[Welcome] ShowOnStartup=true|false`,
//!   decides when it exists;
//! * else `~/.local/state/koon/welcome-done` (its "Finish" button) means no;
//! * else yes.
//!
//! The login entry in `/etc/xdg/autostart` runs `koon-welcome --autostart`,
//! which opens the window only when the setting is on. The earlier window
//! copied an entry to `~/.config/autostart/koon-welcome.desktop` instead;
//! turning the setting off removes that copy too.

use std::path::{Path, PathBuf};

/// Where the files are, so tests can use a folder of their own.
#[derive(Debug, Clone)]
pub struct Paths {
    pub settings: PathBuf,
    pub done_marker: PathBuf,
    pub user_autostart: PathBuf,
}

impl Paths {
    pub fn user() -> Self {
        let home = koon_sys::fs::home_dir();
        let xdg = |var: &str, fallback: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
        };
        let (config, state) = (xdg("XDG_CONFIG_HOME", ".config"), xdg("XDG_STATE_HOME", ".local/state"));
        Self {
            settings: config.join("koon-os/welcome.conf"),
            done_marker: state.join("koon/welcome-done"),
            user_autostart: config.join("autostart/koon-welcome.desktop"),
        }
    }

    pub fn show_on_startup(&self) -> bool {
        if let Some(value) = std::fs::read_to_string(&self.settings).ok().as_deref().and_then(parse) {
            return value;
        }
        !self.done_marker.exists()
    }

    /// Saves the setting.
    pub fn set_show_on_startup(&self, show: bool) -> Result<(), String> {
        let text = format!(
            "# Written by the Kōon OS welcome window.\n[Welcome]\nShowOnStartup={}\n",
            if show { "true" } else { "false" }
        );
        write_atomic(&self.settings, &text).map_err(|e| format!("{}: {e}", self.settings.display()))?;
        if !show {
            match std::fs::remove_file(&self.user_autostart) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", self.user_autostart.display()));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// `ShowOnStartup` in the `[Welcome]` section, read as Python's configparser
/// reads booleans.
pub fn parse(text: &str) -> Option<bool> {
    let mut section = "";
    for line in text.lines().map(str::trim) {
        if line.starts_with(['#', ';']) || line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim();
            continue;
        }
        let Some((key, value)) = line.split_once(['=', ':']) else { continue };
        if section == "Welcome" && key.trim().eq_ignore_ascii_case("ShowOnStartup") {
            return match value.trim().to_ascii_lowercase().as_str() {
                "1" | "yes" | "true" | "on" => Some(true),
                "0" | "no" | "false" | "off" => Some(false),
                _ => None,
            };
        }
    }
    None
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("conf.part");
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_setting() {
        assert_eq!(parse("[Welcome]\nShowOnStartup=false\n"), Some(false));
        assert_eq!(parse("# c\n[Welcome]\nshowonstartup = Yes\n"), Some(true));
        assert_eq!(parse("[Other]\nShowOnStartup=false\n"), None);
        assert_eq!(parse("[Welcome]\nShowOnStartup=maybe\n"), None);
    }

    #[test]
    fn setting_marker_and_autostart_copy() {
        let root = std::env::temp_dir().join(format!("koon-welcome-startup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths {
            settings: root.join("config/koon-os/welcome.conf"),
            done_marker: root.join("state/koon/welcome-done"),
            user_autostart: root.join("config/autostart/koon-welcome.desktop"),
        };
        assert!(paths.show_on_startup(), "shown until turned off");
        std::fs::create_dir_all(paths.done_marker.parent().unwrap()).unwrap();
        std::fs::write(&paths.done_marker, "").unwrap();
        assert!(!paths.show_on_startup(), "the old Finish button counts");

        paths.set_show_on_startup(true).unwrap();
        assert!(paths.show_on_startup(), "the setting wins over the marker");

        std::fs::create_dir_all(paths.user_autostart.parent().unwrap()).unwrap();
        std::fs::write(&paths.user_autostart, "[Desktop Entry]\n").unwrap();
        paths.set_show_on_startup(false).unwrap();
        assert!(!paths.show_on_startup());
        assert!(!paths.user_autostart.exists(), "the old login entry goes too");
        let text = std::fs::read_to_string(&paths.settings).unwrap();
        assert!(text.contains("[Welcome]\nShowOnStartup=false\n"), "{text}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
