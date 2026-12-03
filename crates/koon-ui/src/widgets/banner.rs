use iced::widget::{button, container, row, space, text};
use iced::{Alignment, Element, Length};

use super::BadgeKind;
use crate::theme::{self, spacing};
use crate::typography::{self, SIZE_BODY};

/// A slim, non-intrusive notification strip with an optional dismiss button.
pub fn banner<'a, M: Clone + 'a>(
    kind: BadgeKind,
    message: impl text::IntoFragment<'a>,
    on_dismiss: Option<M>,
) -> Element<'a, M> {
    let color = kind.color();
    let mut content = row![text("ⓘ").size(SIZE_BODY).color(color), typography::body(message).color(color)]
        .spacing(spacing::SM)
        .align_y(Alignment::Center);
    if let Some(msg) = on_dismiss {
        content = content
            .push(space::horizontal())
            .push(button(text("✕").size(SIZE_BODY)).style(theme::link_button).on_press(msg));
    }
    container(content)
        .padding([8, 14])
        .width(Length::Fill)
        .style(theme::tinted(color, theme::RADIUS_SM))
        .into()
}
