//! Dynamic accent colour shared by every Kōon app.
//!
//! `koon-wall` writes the wallpaper-derived palette to
//! `~/.config/koon/theme.json` and broadcasts it as the `ThemeUpdated` signal
//! of `org.koon.Wall`. Apps keep an [`Accent`], build their theme from it and
//! listen with [`accent_subscription`]:
//!
//! ```text
//! fn theme(&self) -> Theme { self.accent.theme() }
//! // subscription:
//! koon_ui::accent_subscription().map(Message::Accent)
//! // update:
//! Message::Accent(palette) => { self.accent.apply(palette); }
//! ```

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use iced::{Color, Subscription, Theme};
use koon_ipc::ThemePalette;

use crate::theme::{self, Surfaces};

/// How often `theme.json` is checked when D-Bus signals are unavailable.
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// `~/.config/koon/theme.json`.
pub fn theme_file() -> PathBuf {
    koon_sys::config_dir().join("koon/theme.json")
}

/// Parses `#rrggbb` / `rrggbb` (and `#rgb`) into an opaque colour.
pub fn parse_hex(hex: &str) -> Option<Color> {
    let h = hex.trim().trim_start_matches('#');
    let digits = match h.len() {
        6 => h.to_owned(),
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        _ => return None,
    };
    let v = u32::from_str_radix(&digits, 16).ok()?;
    Some(Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// Formats an opaque colour as `#rrggbb`.
pub fn to_hex(color: Color) -> String {
    let [r, g, b, _] = color.into_rgba8();
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Parses `theme.json` contents; invalid colours are rejected.
pub fn parse_palette(json: &str) -> Option<ThemePalette> {
    let palette: ThemePalette = serde_json::from_str(json).ok()?;
    [&palette.accent_hex, &palette.surface_hex, &palette.bg_hex]
        .iter()
        .all(|h| parse_hex(h).is_some())
        .then_some(palette)
}

/// Reads the saved palette, if any.
pub fn load_palette() -> Option<ThemePalette> {
    parse_palette(&std::fs::read_to_string(theme_file()).ok()?)
}

/// Builds the Kōon theme for `palette`; the stock palette yields exactly
/// [`koon_theme`](crate::koon_theme).
pub fn koon_theme_with(palette: &ThemePalette) -> Theme {
    if palette.is_koon_default() {
        return theme::koon_theme();
    }
    let accent = parse_hex(&palette.accent_hex).unwrap_or(theme::ACCENT);
    let bg = parse_hex(&palette.bg_hex).unwrap_or(theme::BG);
    let surface = parse_hex(&palette.surface_hex).unwrap_or(theme::SURFACE);
    let surfaces = Surfaces {
        surface: theme::with_alpha(surface, 0.85),
        raised: theme::with_alpha(theme::mix(surface, Color::WHITE, 0.07), 0.70),
        sunken: theme::with_alpha(theme::mix(bg, Color::BLACK, 0.5), 0.75),
    };
    let palette = iced::theme::Palette { background: bg, primary: accent, ..theme::PALETTE };
    theme::build_theme("Kōon Dynamic", palette, surfaces)
}

/// An app's current palette plus the theme built from it.
#[derive(Debug, Clone)]
pub struct Accent {
    palette: ThemePalette,
    theme: Theme,
}

impl Default for Accent {
    fn default() -> Self {
        Self::new(ThemePalette::default())
    }
}

impl Accent {
    pub fn new(palette: ThemePalette) -> Self {
        let theme = koon_theme_with(&palette);
        Self { palette, theme }
    }

    /// The saved palette, or the stock one.
    pub fn load() -> Self {
        load_palette().map(Self::new).unwrap_or_default()
    }

    pub fn palette(&self) -> &ThemePalette {
        &self.palette
    }

    pub fn theme(&self) -> Theme {
        self.theme.clone()
    }

    /// Accent colour of the current palette.
    pub fn color(&self) -> Color {
        self.theme.palette().primary
    }

    /// Switches to `palette`; returns whether the colours changed.
    pub fn apply(&mut self, palette: ThemePalette) -> bool {
        if palette == self.palette {
            return false;
        }
        *self = Self::new(palette);
        true
    }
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

fn accent_stream() -> impl futures::Stream<Item = ThemePalette> + Send + 'static {
    futures::stream::select(koon_ipc::theme_updates(), file_updates())
}

/// Palette changes from `org.koon.Wall` signals and `theme.json` edits.
/// Duplicates are possible; [`Accent::apply`] ignores them.
pub fn accent_subscription() -> Subscription<ThemePalette> {
    Subscription::run(accent_stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex("#38bdf8"), Some(theme::ACCENT));
        assert_eq!(parse_hex("38BDF8"), Some(theme::ACCENT));
        assert_eq!(parse_hex("#fff"), Some(Color::WHITE));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#zzzzzz"), None);
        assert_eq!(to_hex(theme::ACCENT), "#38bdf8");
        assert_eq!(to_hex(parse_hex("#f97316").unwrap()), "#f97316");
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

    #[test]
    fn theme_follows_palette() {
        let stock = koon_theme_with(&ThemePalette::default());
        assert_eq!(stock.palette(), theme::PALETTE);

        let orange = ThemePalette {
            accent_hex: "#f97316".into(),
            surface_hex: "#1c1410".into(),
            bg_hex: "#120c08".into(),
            wallpaper: String::new(),
        };
        let themed = koon_theme_with(&orange);
        assert_eq!(themed.palette().primary, parse_hex("#f97316").unwrap());
        assert_eq!(themed.palette().background, parse_hex("#120c08").unwrap());
        let t = theme::tokens(&themed);
        assert_eq!(t.accent, parse_hex("#f97316").unwrap());
        assert_eq!(t.surface, theme::with_alpha(parse_hex("#1c1410").unwrap(), 0.85));
        assert_eq!(t.border, theme::with_alpha(t.accent, 0.2));
    }

    #[test]
    fn accent_apply_detects_changes() {
        let mut accent = Accent::default();
        assert_eq!(accent.color(), theme::ACCENT);
        assert!(!accent.apply(ThemePalette::default()));
        let p = ThemePalette { accent_hex: "#a855f7".into(), ..ThemePalette::default() };
        assert!(accent.apply(p.clone()));
        assert_eq!(accent.color(), parse_hex("#a855f7").unwrap());
        assert!(!accent.apply(p));
    }
}
