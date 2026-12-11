//! The accent palette shared by every Kōon app, without a GUI dependency.
//!
//! `koon-wall` writes it to `~/.config/koon/theme.json` and broadcasts it as
//! the `ThemeUpdated` signal of `org.koon.Wall`.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use crate::ThemePalette;

/// How often `theme.json` is checked when D-Bus signals are unavailable.
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// `~/.config/koon/theme.json`.
pub fn theme_file() -> PathBuf {
    koon_sys::config_dir().join("koon/theme.json")
}

/// Parses `#rrggbb` / `rrggbb` (and `#rgb`) into its red, green and blue.
pub fn parse_rgb(hex: &str) -> Option<[u8; 3]> {
    let h = hex.trim().trim_start_matches('#');
    let digits = match h.len() {
        6 => h.to_owned(),
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        _ => return None,
    };
    let v = u32::from_str_radix(&digits, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Parses `theme.json` contents; invalid colours are rejected.
pub fn parse_palette(json: &str) -> Option<ThemePalette> {
    let palette: ThemePalette = serde_json::from_str(json).ok()?;
    [&palette.accent_hex, &palette.surface_hex, &palette.bg_hex]
        .iter()
        .all(|h| parse_rgb(h).is_some())
        .then_some(palette)
}

/// Reads the saved palette, if any.
pub fn load_palette() -> Option<ThemePalette> {
    parse_palette(&std::fs::read_to_string(theme_file()).ok()?)
}

fn modified() -> Option<SystemTime> {
    std::fs::metadata(theme_file()).and_then(|m| m.modified()).ok()
}

/// Palettes from `theme.json` whenever its modification time changes.
fn file_updates() -> impl futures::Stream<Item = ThemePalette> + Send + 'static {
    futures::stream::unfold(modified(), |mut last| async move {
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            let now = modified();
            if now != last {
                last = now;
                if let Some(palette) = load_palette() {
                    return Some((palette, last));
                }
            }
        }
    })
}

/// Palette changes from `org.koon.Wall` signals and `theme.json` edits.
/// Duplicates are possible.
pub fn updates() -> impl futures::Stream<Item = ThemePalette> + Send + 'static {
    futures::stream::select(crate::theme_updates(), file_updates())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_parsing() {
        assert_eq!(parse_rgb("#38bdf8"), Some([0x38, 0xbd, 0xf8]));
        assert_eq!(parse_rgb("38BDF8"), Some([0x38, 0xbd, 0xf8]));
        assert_eq!(parse_rgb("#fff"), Some([255; 3]));
        assert_eq!(parse_rgb("#12345"), None);
        assert_eq!(parse_rgb("#zzzzzz"), None);
    }

    #[test]
    fn palette_json_validation() {
        let ok =
            r##"{"accent_hex":"#f97316","surface_hex":"#1c1410","bg_hex":"#120c08","wallpaper":"/w.png"}"##;
        assert_eq!(parse_palette(ok).unwrap().wallpaper, "/w.png");
        let bad = r##"{"accent_hex":"orange","surface_hex":"#1c1410","bg_hex":"#120c08"}"##;
        assert!(parse_palette(bad).is_none());
        assert!(parse_palette("not json").is_none());
    }
}
