use iced::widget::{container, row, text};
use iced::{Alignment, Color, Element};

use crate::theme::{self, spacing};
use crate::typography::{FONT_SEMIBOLD, SIZE_CAPTION};

/// Semantic colour of a [`status_badge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeKind {
    Ok,
    Warn,
    Err,
    Info,
    Idle,
}

impl BadgeKind {
    pub fn color(self) -> Color {
        match self {
            Self::Ok => theme::SUCCESS,
            Self::Warn => theme::WARNING,
            Self::Err => theme::DANGER,
            Self::Info => theme::INFO,
            Self::Idle => theme::TEXT_MUTED,
        }
    }
}

/// A small pill with a status dot and label.
pub fn status_badge<'a, M: 'a>(kind: BadgeKind, label: impl text::IntoFragment<'a>) -> Element<'a, M> {
    let color = kind.color();
    container(
        row![
            text("●").size(8).color(color),
            text(label).size(SIZE_CAPTION).font(FONT_SEMIBOLD).color(color),
        ]
        .spacing(spacing::XS + 2.0)
        .align_y(Alignment::Center),
    )
    .padding([3, 10])
    .style(theme::tinted(color, theme::RADIUS_PILL))
    .into()
}
