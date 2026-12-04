//! Where the browser keeps its files. Everything the user owns is under the
//! XDG directories in their home, so OS image updates (which replace /usr)
//! never touch it.

use std::path::{Path, PathBuf};

/// The app_id on Wayland and WM_CLASS on X11; matches the desktop entry.
pub const APP_ID: &str = "org.koon.Browser";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// CEF's `root_cache_path`: the Chromium profile (bookmarks, history,
    /// cookies, passwords, permissions) and `WidevineCdm/`.
    pub profile: PathBuf,
    /// The HTTP disk cache (`--disk-cache-dir`), safe to delete.
    pub cache: PathBuf,
    /// Extra Chromium switches chosen by the user.
    pub flags_file: PathBuf,
    /// `koon://settings` choices.
    pub options_file: PathBuf,
    /// The directory of the binary and the CEF runtime files.
    pub install_dir: PathBuf,
}

impl Paths {
    pub fn from_env() -> Self {
        let install_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("/usr/lib/koon-browser"));
        Self::from_dirs(&koon_sys::data_dir(), &koon_sys::cache_dir(), &koon_sys::config_dir(), install_dir)
    }

    pub fn from_dirs(data: &Path, cache: &Path, config: &Path, install_dir: PathBuf) -> Self {
        Self {
            profile: data.join("koon-browser"),
            cache: cache.join("koon-browser"),
            flags_file: config.join("koon/browser-flags.conf"),
            options_file: config.join("koon/browser.json"),
            install_dir,
        }
    }

    /// Where the shipped licenses are, next to the install directory
    /// (`/usr/lib/koon-browser` → `/usr/share/licenses/koon-browser`).
    pub fn licenses_dir(&self) -> PathBuf {
        let prefix = self.install_dir.parent().and_then(Path::parent).unwrap_or(Path::new("/usr"));
        prefix.join("share/licenses/koon-browser")
    }

    /// Chrome policies shipped with the browser (`policies/managed/*.json`
    /// and `policies/recommended/*.json`), if installed.
    pub fn policy_dir(&self) -> Option<PathBuf> {
        let dir = self.install_dir.join("policies");
        dir.is_dir().then_some(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_layout() {
        let p = Paths::from_dirs(
            Path::new("/h/.local/share"),
            Path::new("/h/.cache"),
            Path::new("/h/.config"),
            PathBuf::from("/usr/lib/koon-browser"),
        );
        assert_eq!(p.profile, Path::new("/h/.local/share/koon-browser"));
        assert_eq!(p.cache, Path::new("/h/.cache/koon-browser"));
        assert_eq!(p.flags_file, Path::new("/h/.config/koon/browser-flags.conf"));
        assert_eq!(p.policy_dir(), None);
    }
}
