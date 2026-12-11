//! The choice of light or dark, the wallpaper's accent and the language.
//!
//! The accent comes from `~/.config/koon/theme.json` (see
//! [`koon_ipc::palette`]) and is adjusted until it is readable on the
//! surfaces it is drawn on. The choice between light, dark and the system's
//! setting is kept in `~/.config/koon/appearance.json`.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use koon_i18n::Lang;
use koon_ipc::ThemePalette;
use koon_ipc::palette::{load_palette, parse_rgb};
use slint::Color;

type Rgb = [u8; 3];

/// `surface-high` of the dark and `surface-highest` of the light theme in
/// `theme.slint`: where accent-coloured text is hardest to read.
const DARK_SURFACE: Rgb = [0x1b, 0x21, 0x33];
const LIGHT_SURFACE: Rgb = [0xdd, 0xe6, 0xf2];
const INK: Rgb = [0x0b, 0x0e, 0x17];
const WHITE: Rgb = [0xff; 3];
/// WCAG AA for normal text.
const MIN_CONTRAST: f64 = 4.5;

fn luminance(rgb: Rgb) -> f64 {
    let channel = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Mixes `color` towards `target` until it is readable on `surface`.
fn readable(color: Rgb, surface: Rgb, target: Rgb) -> Rgb {
    (0..=20)
        .map(|step| {
            let t = f64::from(step) / 20.0;
            let mix = |i: usize| (f64::from(color[i]) * (1.0 - t) + f64::from(target[i]) * t).round() as u8;
            [mix(0), mix(1), mix(2)]
        })
        .find(|c| contrast(*c, surface) >= MIN_CONTRAST)
        .unwrap_or(target)
}

fn color([r, g, b]: Rgb) -> Color {
    Color::from_rgb_u8(r, g, b)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    pub accent: Color,
    pub on_accent: Color,
}

impl Tone {
    fn new(accent: Rgb) -> Self {
        let on = if contrast(accent, INK) >= contrast(accent, WHITE) { INK } else { WHITE };
        Self { accent: color(accent), on_accent: color(on) }
    }
}

/// The accent in both themes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    pub dark: Tone,
    pub light: Tone,
}

impl Colors {
    pub fn new(palette: &ThemePalette) -> Self {
        let accent = parse_rgb(&palette.accent_hex)
            .or_else(|| parse_rgb(ThemePalette::DEFAULT_ACCENT))
            .unwrap_or(WHITE);
        Self {
            dark: Tone::new(readable(accent, DARK_SURFACE, WHITE)),
            light: Tone::new(readable(accent, LIGHT_SURFACE, [0; 3])),
        }
    }

    /// The saved palette's colours, or Kōon Sky.
    pub fn load() -> Self {
        Self::new(&load_palette().unwrap_or_default())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    System,
    Light,
    Dark,
}

impl Mode {
    /// The value of `Theme.appearance`.
    pub fn index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn parse(json: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        let name = value["mode"].as_str()?;
        [Self::System, Self::Light, Self::Dark].into_iter().find(|m| m.name() == name)
    }

    pub fn load() -> Self {
        std::fs::read_to_string(appearance_file()).ok().and_then(|t| Self::parse(&t)).unwrap_or_default()
    }

    pub async fn save(self) -> Result<(), String> {
        let json = serde_json::json!({ "mode": self.name() });
        koon_sys::write_file(&appearance_file(), &format!("{json}\n")).await
    }
}

/// `~/.config/koon/appearance.json`.
fn appearance_file() -> PathBuf {
    koon_sys::config_dir().join("koon/appearance.json")
}

/// What the windows of an app have in common. `lang` is shared with the
/// translation callback, which is asked while the window is drawn.
#[derive(Debug, Clone)]
pub struct Shared {
    pub lang: Rc<Cell<Lang>>,
    pub mode: Mode,
    pub colors: Colors,
}

impl Shared {
    pub fn load() -> Self {
        Self { lang: Rc::new(Cell::new(Lang::detect())), mode: Mode::load(), colors: Colors::load() }
    }

    /// Fixed values, for tests.
    pub fn plain(lang: Lang) -> Self {
        Self {
            lang: Rc::new(Cell::new(lang)),
            mode: Mode::System,
            colors: Colors::new(&ThemePalette::default()),
        }
    }

    pub fn lang(&self) -> Lang {
        self.lang.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_accent_is_kept_in_the_dark_theme() {
        let colors = Colors::new(&ThemePalette::default());
        assert_eq!(colors.dark.accent, Color::from_rgb_u8(0x38, 0xbd, 0xf8));
        assert_eq!(colors.dark.on_accent, color(INK));
    }

    #[test]
    fn any_accent_is_readable_in_both_themes() {
        for hex in ["#38bdf8", "#000000", "#ffffff", "#f97316", "#1e1b4b", "#fde047", "#808080"] {
            let colors = Colors::new(&ThemePalette { accent_hex: hex.into(), ..ThemePalette::default() });
            let rgb = |c: Color| [c.red(), c.green(), c.blue()];
            for (tone, surface) in [(colors.dark, DARK_SURFACE), (colors.light, LIGHT_SURFACE)] {
                assert!(contrast(rgb(tone.accent), surface) >= MIN_CONTRAST, "{hex} on {surface:?}");
                assert!(contrast(rgb(tone.accent), rgb(tone.on_accent)) >= MIN_CONTRAST, "{hex}");
            }
        }
    }

    #[test]
    fn modes() {
        assert_eq!(Mode::parse(r#"{"mode":"light"}"#), Some(Mode::Light));
        assert_eq!(Mode::parse(r#"{"mode":"blue"}"#), None);
        assert_eq!(Mode::System.next().next().next(), Mode::System);
    }
}
