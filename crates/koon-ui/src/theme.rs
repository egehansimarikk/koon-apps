//! Kōon glassmorphic dark palette and widget style functions.
//!
//! Mirrors `koon-shell`: deep slate surfaces with translucency, hairline sky
//! borders and a `#38bdf8` accent.
//!
//! The constants are the stock palette. Style functions resolve their colours
//! from the active [`Theme`] through [`tokens`], so a wallpaper-derived accent
//! (see [`crate::accent`]) re-themes every widget.

use iced::border::{self, Radius};
use iced::theme::{Palette, Style as AppStyle};
use iced::widget::{button, container, progress_bar, scrollable, text_input, toggler};
use iced::{Background, Border, Color, Shadow, Theme, Vector, color};

/// App background, `#0B0F19`.
pub const BG: Color = color!(0x0b0f19);
/// Glass surface, `rgba(15, 23, 42, 0.85)`.
pub const SURFACE: Color = color!(0x0f172a, 0.85);
/// Slightly raised glass surface (hovered rows, inner panels).
pub const SURFACE_RAISED: Color = color!(0x1e293b, 0.70);
/// Recessed surface for log output and inputs.
pub const SURFACE_SUNKEN: Color = color!(0x020617, 0.75);
/// Hairline border, `rgba(56, 189, 248, 0.2)`.
pub const BORDER: Color = color!(0x38bdf8, 0.2);
/// Stronger border for focused / hovered elements.
pub const BORDER_STRONG: Color = color!(0x38bdf8, 0.45);

/// Primary accent, sky-400 `#38bdf8`.
pub const ACCENT: Color = color!(0x38bdf8);
/// Accent hover, sky-300.
pub const ACCENT_HOVER: Color = color!(0x7dd3fc);
/// Accent pressed, sky-500.
pub const ACCENT_PRESSED: Color = color!(0x0ea5e9);
/// Text drawn on top of the accent.
pub const ON_ACCENT: Color = color!(0x0b0f19);

/// Primary text, slate-100.
pub const TEXT: Color = color!(0xf1f5f9);
/// Secondary text, slate-400.
pub const TEXT_MUTED: Color = color!(0x94a3b8);
/// Disabled text, slate-600.
pub const TEXT_DISABLED: Color = color!(0x475569);

pub const SUCCESS: Color = color!(0x34d399);
pub const WARNING: Color = color!(0xfbbf24);
pub const DANGER: Color = color!(0xf87171);
pub const INFO: Color = ACCENT;

/// Corner radius for cards and panels.
pub const RADIUS: f32 = 12.0;
/// Corner radius for buttons and inputs.
pub const RADIUS_SM: f32 = 8.0;
/// Fully rounded (pills, badges).
pub const RADIUS_PILL: f32 = 999.0;

/// Standard spacing scale.
pub mod spacing {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 24.0;
}

/// The Kōon palette as an iced [`Palette`].
pub const PALETTE: Palette = Palette {
    background: BG,
    text: TEXT,
    primary: ACCENT,
    success: SUCCESS,
    warning: WARNING,
    danger: DANGER,
};

/// The Kōon theme, to pass to `iced::application(..).theme(..)`.
pub fn koon_theme() -> Theme {
    build_theme(
        "Kōon Dark",
        PALETTE,
        Surfaces { surface: SURFACE, raised: SURFACE_RAISED, sunken: SURFACE_SUNKEN },
    )
}

/// The three glass surface tints of a Kōon theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Surfaces {
    pub surface: Color,
    pub raised: Color,
    pub sunken: Color,
}

/// Builds a Kōon theme. The surfaces are stored in the extended palette's
/// background slots (`weak`, `strong`, `weakest`) where [`tokens`] finds them.
pub fn build_theme(name: &'static str, palette: Palette, surfaces: Surfaces) -> Theme {
    Theme::custom_with_fn(name, palette, move |palette| {
        let mut ext = iced::theme::palette::Extended::generate(palette);
        ext.background.weak.color = surfaces.surface;
        ext.background.strong.color = surfaces.raised;
        ext.background.weakest.color = surfaces.sunken;
        ext
    })
}

/// Colours resolved from the active theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    pub bg: Color,
    pub surface: Color,
    pub surface_raised: Color,
    pub surface_sunken: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    pub border: Color,
    pub border_strong: Color,
}

/// Resolves the Kōon colour tokens of `theme`.
pub fn tokens(theme: &Theme) -> Tokens {
    let palette = theme.palette();
    let ext = theme.extended_palette();
    let accent = palette.primary;
    Tokens {
        bg: palette.background,
        surface: ext.background.weak.color,
        surface_raised: ext.background.strong.color,
        surface_sunken: ext.background.weakest.color,
        accent,
        accent_hover: hover_of(accent),
        accent_pressed: pressed_of(accent),
        border: with_alpha(accent, 0.2),
        border_strong: with_alpha(accent, 0.45),
    }
}

/// Mixes `a` towards `b` by `t` (0 = `a`, 1 = `b`), keeping `a`'s alpha.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: a.a }
}

/// Hover shade of an accent (sky-300 for the stock accent).
pub fn hover_of(accent: Color) -> Color {
    if accent == ACCENT { ACCENT_HOVER } else { mix(accent, Color::WHITE, 0.3) }
}

/// Pressed shade of an accent (sky-500 for the stock accent).
pub fn pressed_of(accent: Color) -> Color {
    if accent == ACCENT { ACCENT_PRESSED } else { mix(accent, Color::BLACK, 0.15) }
}

/// Application-level style (window background + default text colour).
pub fn app_style(theme: &Theme) -> AppStyle {
    AppStyle { background_color: theme.palette().background, text_color: TEXT }
}

/// Returns `color` with its alpha multiplied by `alpha`.
pub fn with_alpha(color: Color, alpha: f32) -> Color {
    Color { a: color.a * alpha, ..color }
}

fn soft_shadow() -> Shadow {
    Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.35), offset: Vector::new(0.0, 6.0), blur_radius: 18.0 }
}

fn hairline(t: &Tokens, radius: impl Into<Radius>) -> Border {
    Border { color: t.border, width: 1.0, radius: radius.into() }
}

// ---------------------------------------------------------------------------
// Containers
// ---------------------------------------------------------------------------

/// Glass card surface.
pub fn glass(theme: &Theme) -> container::Style {
    let t = tokens(theme);
    container::Style {
        text_color: Some(TEXT),
        background: Some(Background::Color(t.surface)),
        border: hairline(&t, RADIUS),
        shadow: soft_shadow(),
        snap: true,
    }
}

/// Inner panel inside a card (no shadow).
pub fn panel(theme: &Theme) -> container::Style {
    let t = tokens(theme);
    container::Style {
        text_color: Some(TEXT),
        background: Some(Background::Color(t.surface_raised)),
        border: hairline(&t, RADIUS_SM),
        shadow: Shadow::default(),
        snap: true,
    }
}

/// Recessed area used by the log viewer.
pub fn sunken(theme: &Theme) -> container::Style {
    let t = tokens(theme);
    container::Style {
        text_color: Some(TEXT_MUTED),
        background: Some(Background::Color(t.surface_sunken)),
        border: hairline(&t, RADIUS_SM),
        shadow: Shadow::default(),
        snap: true,
    }
}

/// Panel highlighted with the accent (selected list rows, tiles).
pub fn selected_panel(theme: &Theme) -> container::Style {
    let t = tokens(theme);
    container::Style {
        text_color: Some(TEXT),
        background: Some(Background::Color(with_alpha(t.accent, 0.14))),
        border: Border { color: t.accent, width: 1.5, radius: RADIUS_SM.into() },
        shadow: Shadow::default(),
        snap: true,
    }
}

/// Text in the accent colour.
pub fn accent_text(theme: &Theme) -> iced::widget::text::Style {
    iced::widget::text::Style { color: Some(theme.palette().primary) }
}

/// Tinted, translucent container in `tint` (badges, banners).
pub fn tinted(tint: Color, radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        text_color: Some(tint),
        background: Some(Background::Color(with_alpha(tint, 0.14))),
        border: Border { color: with_alpha(tint, 0.45), width: 1.0, radius: radius.into() },
        shadow: Shadow::default(),
        snap: true,
    }
}

// ---------------------------------------------------------------------------
// Buttons
// ---------------------------------------------------------------------------

/// Filled accent button.
pub fn accent_button(theme: &Theme, status: button::Status) -> button::Style {
    let t = tokens(theme);
    let (bg, text) = match status {
        button::Status::Active => (t.accent, ON_ACCENT),
        button::Status::Hovered => (t.accent_hover, ON_ACCENT),
        button::Status::Pressed => (t.accent_pressed, ON_ACCENT),
        button::Status::Disabled => (with_alpha(t.accent, 0.18), TEXT_DISABLED),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: text,
        border: border::rounded(RADIUS_SM),
        shadow: if matches!(status, button::Status::Hovered) {
            Shadow { color: with_alpha(t.accent, 0.35), offset: Vector::ZERO, blur_radius: 12.0 }
        } else {
            Shadow::default()
        },
        snap: true,
    }
}

/// Outlined, translucent button for secondary actions.
pub fn ghost_button(theme: &Theme, status: button::Status) -> button::Style {
    let t = tokens(theme);
    let (bg, border_color, text) = match status {
        button::Status::Active => (Color::TRANSPARENT, t.border, TEXT),
        button::Status::Hovered => (with_alpha(t.accent, 0.10), t.border_strong, t.accent_hover),
        button::Status::Pressed => (with_alpha(t.accent, 0.18), t.accent, t.accent),
        button::Status::Disabled => (Color::TRANSPARENT, with_alpha(t.border, 0.5), TEXT_DISABLED),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: text,
        border: Border { color: border_color, width: 1.0, radius: RADIUS_SM.into() },
        shadow: Shadow::default(),
        snap: true,
    }
}

/// Segment of a segmented control; `selected` renders it filled.
pub fn segment_button(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme, status| {
        if selected {
            let mut style = accent_button(theme, status);
            if matches!(status, button::Status::Disabled) {
                style.background = Some(Background::Color(with_alpha(tokens(theme).accent, 0.55)));
                style.text_color = ON_ACCENT;
            }
            style
        } else {
            ghost_button(theme, status)
        }
    }
}

/// Borderless text-like button (log viewer header, banner dismiss).
pub fn link_button(theme: &Theme, status: button::Status) -> button::Style {
    let text = match status {
        button::Status::Active => TEXT_MUTED,
        button::Status::Hovered | button::Status::Pressed => tokens(theme).accent_hover,
        button::Status::Disabled => TEXT_DISABLED,
    };
    button::Style {
        background: None,
        text_color: text,
        border: Border::default(),
        shadow: Shadow::default(),
        snap: true,
    }
}

// ---------------------------------------------------------------------------
// Other widgets
// ---------------------------------------------------------------------------

/// Toggler in accent colours.
pub fn toggle(theme: &Theme, status: toggler::Status) -> toggler::Style {
    let t = tokens(theme);
    let (on, hovered, disabled) = match status {
        toggler::Status::Active { is_toggled } => (is_toggled, false, false),
        toggler::Status::Hovered { is_toggled } => (is_toggled, true, false),
        toggler::Status::Disabled { is_toggled } => (is_toggled, false, true),
    };
    let track = match (on, disabled) {
        (true, false) => {
            if hovered {
                t.accent_hover
            } else {
                t.accent
            }
        }
        (true, true) => with_alpha(t.accent, 0.35),
        (false, _) => t.surface_raised,
    };
    toggler::Style {
        background: Background::Color(track),
        background_border_width: 1.0,
        background_border_color: if on { Color::TRANSPARENT } else { t.border_strong },
        foreground: Background::Color(if disabled {
            TEXT_DISABLED
        } else if on {
            ON_ACCENT
        } else {
            TEXT_MUTED
        }),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: Some(TEXT),
        border_radius: None,
        padding_ratio: 0.12,
    }
}

/// Progress/usage bar filled with `fill`.
pub fn meter(fill: Color) -> impl Fn(&Theme) -> progress_bar::Style {
    move |theme| {
        let t = tokens(theme);
        progress_bar::Style {
            background: Background::Color(t.surface_sunken),
            bar: Background::Color(fill),
            border: Border { color: t.border, width: 1.0, radius: RADIUS_PILL.into() },
        }
    }
}

/// Meter coloured by a 0–100 % load value (accent, warning, danger).
pub fn load_meter(percent: f32) -> impl Fn(&Theme) -> progress_bar::Style {
    move |theme| meter(load_color_with(percent, theme.palette().primary))(theme)
}

/// Picks a meter colour for a 0–100 % load value (stock accent below 70 %).
pub fn load_color(percent: f32) -> Color {
    load_color_with(percent, ACCENT)
}

/// Like [`load_color`] with a custom accent for normal load.
pub fn load_color_with(percent: f32, accent: Color) -> Color {
    if percent >= 90.0 {
        DANGER
    } else if percent >= 70.0 {
        WARNING
    } else {
        accent
    }
}

/// Thin, translucent scrollbars.
pub fn scrollbar(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let mut style = scrollable::default(theme, status);
    let t = tokens(theme);
    let hovered = matches!(
        status,
        scrollable::Status::Hovered { is_vertical_scrollbar_hovered: true, .. }
            | scrollable::Status::Dragged { .. }
    );
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: Background::Color(if hovered { t.border_strong } else { t.border }),
            border: border::rounded(RADIUS_PILL),
        },
    };
    style.container = container::Style::default();
    style.vertical_rail = rail;
    style.horizontal_rail = rail;
    style.gap = None;
    style
}

/// Text input on a sunken surface.
pub fn input(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let t = tokens(theme);
    let border_color = match status {
        text_input::Status::Focused { .. } => t.accent,
        text_input::Status::Hovered => t.border_strong,
        _ => t.border,
    };
    text_input::Style {
        background: Background::Color(t.surface_sunken),
        border: Border { color: border_color, width: 1.0, radius: RADIUS_SM.into() },
        icon: TEXT_MUTED,
        placeholder: TEXT_DISABLED,
        value: TEXT,
        selection: with_alpha(t.accent, 0.35),
    }
}

/// Multi-line editor on a sunken surface (scratchpads).
pub fn editor(theme: &Theme, status: iced::widget::text_editor::Status) -> iced::widget::text_editor::Style {
    use iced::widget::text_editor::Status;
    let t = tokens(theme);
    let border_color = match status {
        Status::Focused { .. } => t.accent,
        Status::Hovered => t.border_strong,
        _ => t.border,
    };
    iced::widget::text_editor::Style {
        background: Background::Color(t.surface_sunken),
        border: Border { color: border_color, width: 1.0, radius: RADIUS_SM.into() },
        placeholder: TEXT_DISABLED,
        value: TEXT,
        selection: with_alpha(t.accent, 0.35),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_matches_shell_tokens() {
        assert_eq!(BG, Color::from_rgb8(0x0b, 0x0f, 0x19));
        assert_eq!(SURFACE, Color::from_rgba8(15, 23, 42, 0.85));
        assert_eq!(BORDER, Color::from_rgba8(56, 189, 248, 0.2));
        assert_eq!(ACCENT, Color::from_rgb8(0x38, 0xbd, 0xf8));
        assert_eq!(koon_theme().palette(), PALETTE);
    }

    #[test]
    fn stock_tokens_match_constants() {
        let t = tokens(&koon_theme());
        assert_eq!(
            t,
            Tokens {
                bg: BG,
                surface: SURFACE,
                surface_raised: SURFACE_RAISED,
                surface_sunken: SURFACE_SUNKEN,
                accent: ACCENT,
                accent_hover: ACCENT_HOVER,
                accent_pressed: ACCENT_PRESSED,
                border: BORDER,
                border_strong: BORDER_STRONG,
            }
        );
    }

    #[test]
    fn derived_shades_follow_custom_accent() {
        let orange = color!(0xf97316);
        assert_ne!(hover_of(orange), orange);
        assert_ne!(pressed_of(orange), orange);
        assert!(hover_of(orange).g > orange.g);
        assert!(pressed_of(orange).r < orange.r);
        assert_eq!(mix(orange, Color::WHITE, 0.0), orange);
        assert_eq!(mix(orange, Color::WHITE, 1.0), Color::WHITE);
        assert_eq!(load_color_with(10.0, orange), orange);
        assert_eq!(load_color_with(95.0, orange), DANGER);
    }

    #[test]
    fn load_colors() {
        assert_eq!(load_color(10.0), ACCENT);
        assert_eq!(load_color(75.0), WARNING);
        assert_eq!(load_color(95.0), DANGER);
    }
}
