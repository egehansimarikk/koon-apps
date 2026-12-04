//! The Kōon accent colour, kept in step with the wallpaper.
//!
//! `koon-wall` writes `~/.config/koon/theme.json` and emits `ThemeUpdated` on
//! `org.koon.Wall`. A thread listens to both; changes recolour Chromium's UI
//! and any open `koon://` page at once. Only the accent follows: the base
//! stays Kōon's. A preset pinned in `shell.toml` (`[appearance] accent`) wins
//! over the wallpaper, as in `koon-shell`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use cef::*;
use futures::StreamExt;
use koon_ipc::ThemePalette;

use crate::{pages, tabs};

/// Kōon Sky, `#38bdf8`.
pub const DEFAULT_ACCENT: u32 = 0x38bdf8;

const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Not a colour (colours are 24-bit): no preset is pinned.
const NOT_PINNED: u32 = u32::MAX;

static WALL: AtomicU32 = AtomicU32::new(DEFAULT_ACCENT);
static PINNED: AtomicU32 = AtomicU32::new(NOT_PINNED);

/// The current accent as `0xRRGGBB`.
pub fn accent() -> u32 {
    match PINNED.load(Ordering::Relaxed) {
        NOT_PINNED => WALL.load(Ordering::Relaxed),
        pinned => pinned,
    }
}

/// `koon-shell`'s accent presets; `auto` and unknown names follow the wallpaper.
fn preset(name: &str) -> Option<u32> {
    match name {
        "sky" => Some(DEFAULT_ACCENT),
        "indigo" => Some(0x6366f1),
        "emerald" => Some(0x10b981),
        "rose" => Some(0xf43f5e),
        "amber" => Some(0xf59e0b),
        _ => None,
    }
}

/// Where `koon-shell` looks for its config, highest priority first.
fn shell_files() -> [PathBuf; 3] {
    [
        koon_sys::config_dir().join("koon/shell.toml"),
        PathBuf::from("/etc/xdg/koon/shell.toml"),
        PathBuf::from("/usr/share/koon-shell/shell.toml"),
    ]
}

/// The preset pinned by the first readable file, as `koon-shell` reads it.
fn read_pinned(files: &[PathBuf]) -> Option<u32> {
    let raw = files.iter().find_map(|path| std::fs::read_to_string(path).ok())?;
    preset(raw.parse::<toml::Table>().ok()?.get("appearance")?.get("accent")?.as_str()?)
}

fn store_pinned() {
    PINNED.store(read_pinned(&shell_files()).unwrap_or(NOT_PINNED), Ordering::Relaxed);
}

pub fn hex(accent: u32) -> String {
    format!("#{accent:06x}")
}

/// `#rrggbb` (the form `koon-wall` writes).
fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().strip_prefix('#').unwrap_or(text.trim());
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

fn theme_file() -> PathBuf {
    koon_sys::config_dir().join("koon/theme.json")
}

fn read_accent(path: &Path) -> Option<u32> {
    let palette: ThemePalette = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    parse_hex(&palette.accent_hex)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Reads the saved accent. Call before the first window.
pub fn load() {
    store_pinned();
    if let Some(accent) = read_accent(&theme_file()) {
        WALL.store(accent, Ordering::Relaxed);
    }
}

/// Follows changes for as long as the browser runs.
pub fn watch() {
    let spawned = std::thread::Builder::new().name("koon-theme".into()).spawn(|| {
        match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime.block_on(follow()),
            Err(err) => tracing::warn!("theme: no async runtime: {err}"),
        }
    });
    if let Err(err) = spawned {
        tracing::warn!("could not start the theme thread: {err}");
    }
}

async fn follow() {
    let theme = theme_file();
    let shell = shell_files();
    let stamps = || (modified(&theme), shell.each_ref().map(|p| modified(p)));
    let mut signals = Box::pin(koon_ipc::theme_updates().fuse());
    let mut last = stamps();
    let mut poll = tokio::time::interval(POLL_INTERVAL);
    loop {
        let before = accent();
        let wall = tokio::select! {
            Some(palette) = signals.next() => parse_hex(&palette.accent_hex),
            _ = poll.tick() => {
                let now = stamps();
                if now == last {
                    continue;
                }
                let theme_changed = now.0 != last.0;
                last = now;
                store_pinned();
                theme_changed.then(|| read_accent(&theme)).flatten()
            }
        };
        if let Some(wall) = wall {
            WALL.store(wall, Ordering::Relaxed);
        }
        if accent() != before {
            let mut task = ApplyAccent::new();
            post_task(ThreadId::UI, Some(&mut task));
        }
    }
}

/// Recolours Chromium and the open Kōon pages. UI thread only.
pub fn apply() {
    let accent = accent();
    if let Some(context) = request_context_get_global_context() {
        context.set_chrome_color_scheme(ColorVariant::DARK, 0xff00_0000 | accent);
    }
    // Set through CSSOM, which the pages' content policy allows.
    let script = format!(
        "document.documentElement.style.setProperty('--accent', '{0}');\
         const shown = document.getElementById('accent'); if (shown) shown.textContent = '{0}';",
        hex(accent)
    );
    tabs::for_each(|browser| {
        let Some(frame) = browser.main_frame() else { return };
        let url = CefString::from(&frame.url()).to_string();
        if url.starts_with(&format!("{}://", pages::SCHEME)) {
            frame.execute_java_script(Some(&CefString::from(script.as_str())), None, 0);
        }
    });
}

wrap_task! {
    struct ApplyAccent;

    impl Task {
        fn execute(&self) {
            apply();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_parsing() {
        assert_eq!(parse_hex("#38bdf8"), Some(DEFAULT_ACCENT));
        assert_eq!(parse_hex(" FF8800 "), Some(0xff8800));
        for bad in ["#fff", "#38bdf", "#38bdf8a", "+8bdf8", "red", ""] {
            assert_eq!(parse_hex(bad), None, "{bad:?}");
        }
        assert_eq!(hex(0x00ab12), "#00ab12");
    }

    #[test]
    fn pinned_presets() {
        let dir = std::env::temp_dir().join(format!("koon-browser-shell-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = [dir.join("missing.toml"), dir.join("user.toml"), dir.join("system.toml")];
        std::fs::write(&files[2], "[appearance]\naccent = \"rose\"\n").unwrap();
        assert_eq!(read_pinned(&files), Some(0xf43f5e));
        // The first readable file decides, even when it pins nothing.
        for (user, expected) in [
            ("[appearance]\naccent = \"amber\"\n", Some(0xf59e0b)),
            ("[appearance]\naccent = \"auto\"\n", None),
            ("[dock]\nicon_size = 42\n", None),
            ("not toml [", None),
        ] {
            std::fs::write(&files[1], user).unwrap();
            assert_eq!(read_pinned(&files), expected, "{user:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_theme_json() {
        let path = std::env::temp_dir().join(format!("koon-browser-theme-{}.json", std::process::id()));
        std::fs::write(&path, r##"{"accent_hex":"#a855f7","surface_hex":"#000000","bg_hex":"#000000"}"##)
            .unwrap();
        let accent = read_accent(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(accent, Some(0xa855f7));
        assert_eq!(read_accent(&path), None);
    }
}
