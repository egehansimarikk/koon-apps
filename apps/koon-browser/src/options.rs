//! Settings for what Kōon adds, from `koon://settings`, in
//! `~/.config/koon/browser.json`. Chromium's own settings stay in its profile.

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// `false` adds `--disable-gpu` at the next start.
    pub hardware_acceleration: bool,
    /// Look for updates and say when one is waiting.
    pub update_check: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { hardware_acceleration: true, update_check: true }
    }
}

impl Options {
    /// The saved options; defaults for anything missing or unreadable.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).map(|text| Self::parse(&text)).unwrap_or_default()
    }

    fn parse(json: &str) -> Self {
        let value: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let flag = |key: &str| value[key].as_bool().unwrap_or(true);
        Self { hardware_acceleration: flag("hardware_acceleration"), update_check: flag("update_check") }
    }

    /// Writes the options atomically.
    pub fn save(self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::json!({
            "hardware_acceleration": self.hardware_acceleration,
            "update_check": self.update_check,
        });
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        std::fs::write(&tmp, format!("{json:#}\n"))?;
        std::fs::rename(&tmp, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_roundtrip() {
        assert!(Options::parse("junk").hardware_acceleration);
        assert!(Options::parse("{}").hardware_acceleration);
        let path = std::env::temp_dir().join(format!("koon-browser-options-{}.json", std::process::id()));
        Options { hardware_acceleration: false, update_check: false }.save(&path).unwrap();
        let loaded = Options::load(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(!loaded.hardware_acceleration && !loaded.update_check);
        assert!(Options::load(&path).hardware_acceleration);
    }
}
