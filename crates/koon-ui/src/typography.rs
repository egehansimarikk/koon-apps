//! Text helpers with the Kōon type scale.

use iced::font::Weight;
use iced::widget::{Text, text};
use iced::{Font, Theme};

use crate::theme::{TEXT, TEXT_MUTED};

pub const SIZE_TITLE: f32 = 22.0;
pub const SIZE_HEADING: f32 = 16.0;
pub const SIZE_BODY: f32 = 14.0;
pub const SIZE_CAPTION: f32 = 12.0;
pub const SIZE_MONO: f32 = 12.0;
pub const SIZE_METRIC: f32 = 26.0;

pub const FONT_SEMIBOLD: Font = Font { weight: Weight::Semibold, ..Font::DEFAULT };
pub const FONT_BOLD: Font = Font { weight: Weight::Bold, ..Font::DEFAULT };

/// Window / page title.
pub fn title<'a>(content: impl text::IntoFragment<'a>) -> Text<'a, Theme> {
    text(content).size(SIZE_TITLE).font(FONT_BOLD).color(TEXT)
}

/// Card / section heading.
pub fn heading<'a>(content: impl text::IntoFragment<'a>) -> Text<'a, Theme> {
    text(content).size(SIZE_HEADING).font(FONT_SEMIBOLD).color(TEXT)
}

/// Regular body copy.
pub fn body<'a>(content: impl text::IntoFragment<'a>) -> Text<'a, Theme> {
    text(content).size(SIZE_BODY).color(TEXT)
}

/// Secondary, muted text.
pub fn caption<'a>(content: impl text::IntoFragment<'a>) -> Text<'a, Theme> {
    text(content).size(SIZE_CAPTION).color(TEXT_MUTED)
}

/// Monospace text for command output and identifiers.
pub fn mono<'a>(content: impl text::IntoFragment<'a>) -> Text<'a, Theme> {
    text(content).size(SIZE_MONO).font(Font::MONOSPACE).color(TEXT_MUTED)
}

/// Large numeric readout (telemetry).
pub fn metric<'a>(content: impl text::IntoFragment<'a>) -> Text<'a, Theme> {
    text(content).size(SIZE_METRIC).font(FONT_SEMIBOLD).color(TEXT)
}
