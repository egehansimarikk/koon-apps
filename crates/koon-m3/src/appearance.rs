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

const DARK_TEXT_MUTED: Rgb = [0x9c, 0xa7, 0xbf];
const LIGHT_TEXT_MUTED: Rgb = [0x4b, 0x56, 0x6c];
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

fn rgb(c: Color) -> Rgb {
    [c.red(), c.green(), c.blue()]
}

fn mix(from: Rgb, to: Rgb, t: f64) -> Rgb {
    let channel = |i: usize| (f64::from(from[i]) * (1.0 - t) + f64::from(to[i]) * t).round() as u8;
    [channel(0), channel(1), channel(2)]
}

/// How colourful `rgb` is, from 0 (grey) to 1 (fully saturated).
fn saturation([r, g, b]: Rgb) -> f64 {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max == 0 { 0.0 } else { f64::from(max - min) / f64::from(max) }
}

/// The surface colours of one theme, as `Theme` in `theme.slint` names them.
///
/// [`Surfaces::tinted`] lets the wallpaper's accent colour them: every role
/// moves a little towards the accent, more for the raised ones, and stays
/// readable under the muted text colour. Apps do not use this directly:
/// `sync_shared` hands the result to `Theme`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Surfaces {
    pub background: Color,
    pub rail: Color,
    pub surface: Color,
    pub surface_high: Color,
    pub surface_highest: Color,
    pub surface_lowest: Color,
    pub outline: Color,
}

/// One surface role: its stock colour and how far the accent may tint it.
type Role = (Rgb, f64);

/// The stock palette of one theme: every role and its strength of tint.
struct Base {
    background: Role,
    rail: Role,
    surface: Role,
    surface_high: Role,
    surface_highest: Role,
    surface_lowest: Role,
    outline: Role,
    /// The muted text colour that has to stay readable on every surface.
    text_muted: Rgb,
}

impl Base {
    const DARK: Self = Self {
        background: ([0x0b, 0x0e, 0x17], 0.04),
        rail: ([0x0f, 0x13, 0x20], 0.05),
        surface: ([0x13, 0x18, 0x26], 0.06),
        surface_high: ([0x1b, 0x21, 0x33], 0.08),
        surface_highest: ([0x26, 0x2e, 0x44], 0.10),
        surface_lowest: ([0x08, 0x0a, 0x11], 0.03),
        outline: ([0x2a, 0x32, 0x47], 0.10),
        text_muted: DARK_TEXT_MUTED,
    };
    const LIGHT: Self = Self {
        background: ([0xf4, 0xf7, 0xfc], 0.04),
        rail: ([0xe9, 0xef, 0xf8], 0.05),
        surface: ([0xff, 0xff, 0xff], 0.02),
        surface_high: ([0xee, 0xf3, 0xfa], 0.05),
        surface_highest: ([0xdd, 0xe6, 0xf2], 0.08),
        surface_lowest: ([0xf4, 0xf7, 0xfc], 0.04),
        outline: ([0xc9, 0xd3, 0xe3], 0.08),
        text_muted: LIGHT_TEXT_MUTED,
    };

    /// `role` moved towards `accent`: by its strength, less for a grey
    /// accent, and never so far that the muted text drops below
    /// [`MIN_CONTRAST`] (or below what the stock colour already gives).
    fn tint(&self, (base, strength): Role, accent: Rgb) -> Rgb {
        let floor = MIN_CONTRAST.min(contrast(self.text_muted, base));
        let full = strength * saturation(accent);
        (0..=10)
            .rev()
            .map(|step| mix(base, accent, full * f64::from(step) / 10.0))
            .find(|c| contrast(self.text_muted, *c) >= floor)
            .unwrap_or(base)
    }

    /// Every role, in the order of [`Surfaces`]'s fields.
    fn roles(&self) -> [Role; 7] {
        [
            self.background,
            self.rail,
            self.surface,
            self.surface_high,
            self.surface_highest,
            self.surface_lowest,
            self.outline,
        ]
    }

    fn surfaces(&self, accent: Option<Rgb>) -> Surfaces {
        let [background, rail, surface, surface_high, surface_highest, surface_lowest, outline] =
            self.roles().map(|role| color(accent.map_or(role.0, |a| self.tint(role, a))));
        Surfaces { background, rail, surface, surface_high, surface_highest, surface_lowest, outline }
    }
}

impl Surfaces {
    /// The stock dark surfaces.
    pub fn dark() -> Self {
        Base::DARK.surfaces(None)
    }

    /// The stock light surfaces.
    pub fn light() -> Self {
        Base::LIGHT.surfaces(None)
    }

    /// The stock surfaces, tinted by the wallpaper's accent. The stock accent
    /// (Kōon Sky) leaves them as they are, so the stock look is unchanged.
    pub fn tinted(palette: &ThemePalette, dark: bool) -> Self {
        let base = if dark { &Base::DARK } else { &Base::LIGHT };
        let accent = (!palette.is_koon_default()).then(|| parse_rgb(&palette.accent_hex)).flatten();
        base.surfaces(accent)
    }

    /// Where accent-coloured text is hardest to read: `surface-high` in the
    /// dark theme, `surface-highest` in the light one.
    fn hardest(&self, dark: bool) -> Rgb {
        rgb(if dark { self.surface_high } else { self.surface_highest })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    pub accent: Color,
    pub on_accent: Color,
    pub surfaces: Surfaces,
}

impl Tone {
    fn new(accent: Rgb, surfaces: Surfaces) -> Self {
        let on = if contrast(accent, INK) >= contrast(accent, WHITE) { INK } else { WHITE };
        Self { accent: color(accent), on_accent: color(on), surfaces }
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
        let (dark, light) = (Surfaces::tinted(palette, true), Surfaces::tinted(palette, false));
        Self {
            dark: Tone::new(readable(accent, dark.hardest(true), WHITE), dark),
            light: Tone::new(readable(accent, light.hardest(false), [0; 3]), light),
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
            for (tone, dark) in [(colors.dark, true), (colors.light, false)] {
                let surface = tone.surfaces.hardest(dark);
                assert!(contrast(rgb(tone.accent), surface) >= MIN_CONTRAST, "{hex} on {surface:?}");
                assert!(contrast(rgb(tone.accent), rgb(tone.on_accent)) >= MIN_CONTRAST, "{hex}");
            }
        }
    }

    fn palette(accent: &str) -> ThemePalette {
        ThemePalette { accent_hex: accent.into(), ..ThemePalette::default() }
    }

    fn roles(s: &Surfaces) -> [Color; 7] {
        [s.background, s.rail, s.surface, s.surface_high, s.surface_highest, s.surface_lowest, s.outline]
    }

    #[test]
    fn stock_palette_keeps_the_stock_surfaces() {
        let stock = ThemePalette::default();
        assert_eq!(Surfaces::tinted(&stock, true), Surfaces::dark());
        assert_eq!(Surfaces::tinted(&stock, false), Surfaces::light());
        // A grey accent has nothing to tint with.
        assert_eq!(Surfaces::tinted(&palette("#808080"), true), Surfaces::dark());
    }

    #[test]
    fn stock_surfaces_match_theme_slint() {
        let slint = include_str!("../ui/theme.slint");
        for surfaces in [Surfaces::dark(), Surfaces::light()] {
            for c in roles(&surfaces) {
                let hex = format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue());
                assert!(slint.contains(&hex), "theme.slint lacks {hex}");
            }
        }
    }

    #[test]
    fn accent_tints_the_surfaces_but_keeps_text_readable() {
        let orange = palette("#f97316");
        assert_ne!(Surfaces::tinted(&orange, true), Surfaces::dark());
        assert_ne!(Surfaces::tinted(&orange, false), Surfaces::light());
        for hex in ["#f97316", "#fde047", "#ffffff", "#ff0000", "#00ff00", "#1e1b4b", "#a855f7"] {
            for (dark, base) in [(true, &Base::DARK), (false, &Base::LIGHT)] {
                let tinted = roles(&Surfaces::tinted(&palette(hex), dark));
                // The outline is a line, not a background for text.
                for (c, (stock, _)) in tinted.into_iter().zip(base.roles()).take(6) {
                    let floor = MIN_CONTRAST.min(contrast(base.text_muted, stock));
                    assert!(contrast(base.text_muted, rgb(c)) >= floor, "{hex} dark={dark} {c:?}");
                }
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
