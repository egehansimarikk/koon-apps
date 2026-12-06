//! Whether `koon-hub --background` starts at login: the per-user switch
//! behind the toggle in the hub window.
//!
//! The release ships `etc/xdg/autostart/org.koon.Hub.Background.desktop`. A
//! file of the same name in `~/.config/autostart` takes its place, so turning
//! the setting off writes one with `Hidden=true` and turning it on writes one
//! that starts the service.

use std::path::PathBuf;

use koon_sys::{config_dir, write_file};

pub const ENTRY: &str = "org.koon.Hub.Background.desktop";

const ENABLED: &str = "\
[Desktop Entry]
Type=Application
Name=Kōon Hub (background)
Comment=Keeps Kōon Hub in the system tray and notifies about OS and Flatpak updates
Exec=koon-hub --background
TryExec=koon-hub
Icon=org.koon.Hub
Terminal=false
NoDisplay=true
X-GNOME-Autostart-enabled=true
X-KDE-autostart-phase=2
";

const DISABLED: &str = "\
[Desktop Entry]
Type=Application
Name=Kōon Hub (background)
Exec=koon-hub --background
Hidden=true
X-GNOME-Autostart-enabled=false
";

fn user_entry() -> PathBuf {
    config_dir().join("autostart").join(ENTRY)
}

/// `$XDG_CONFIG_DIRS` (default `/etc/xdg`), where the shipped entry lives.
fn system_entries() -> Vec<PathBuf> {
    let dirs = std::env::var("XDG_CONFIG_DIRS").ok().filter(|d| !d.is_empty());
    dirs.as_deref()
        .unwrap_or("/etc/xdg")
        .split(':')
        .filter(|d| d.starts_with('/'))
        .map(|d| PathBuf::from(d).join("autostart").join(ENTRY))
        .collect()
}

/// The per-user entry (if any) overrides the shipped one.
pub fn decide(user: Option<&str>, shipped: bool) -> bool {
    let Some(text) = user else { return shipped };
    let value = |key: &str| {
        text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == key).map(|(_, v)| v.trim())
    };
    value("Hidden") != Some("true") && value("X-GNOME-Autostart-enabled") != Some("false")
}

pub fn enabled() -> bool {
    let user = std::fs::read_to_string(user_entry()).ok();
    decide(user.as_deref(), system_entries().iter().any(|p| p.is_file()))
}

pub async fn set_enabled(on: bool) -> Result<(), String> {
    write_file(&user_entry(), if on { ENABLED } else { DISABLED }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_entry_overrides_the_shipped_one() {
        assert!(decide(None, true));
        assert!(!decide(None, false));
        assert!(!decide(Some(DISABLED), true));
        assert!(decide(Some(ENABLED), false));
        assert!(!decide(Some("[Desktop Entry]\nHidden = true\n"), true));
    }
}
