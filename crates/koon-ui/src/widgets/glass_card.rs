use iced::widget::{column, container, row, space, text};
use iced::{Alignment, Element, Length};

use crate::theme::{self, spacing};
use crate::typography;

/// A translucent card with a heading and arbitrary content.
pub fn glass_card<'a, M: 'a>(
    title: impl text::IntoFragment<'a>,
    content: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    glass_card_with(title, None::<Element<'a, M>>, content)
}

/// A glass card with an optional element right-aligned in the header
/// (typically a [`status_badge`](super::status_badge)).
pub fn glass_card_with<'a, M: 'a>(
    title: impl text::IntoFragment<'a>,
    trailing: Option<impl Into<Element<'a, M>>>,
    content: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    let mut header = row![typography::heading(title)].spacing(spacing::SM).align_y(Alignment::Center);
    if let Some(trailing) = trailing {
        header = header.push(space::horizontal()).push(trailing);
    }

    container(column![header, content.into()].spacing(spacing::MD))
        .padding(spacing::LG)
        .width(Length::Fill)
        .style(theme::glass)
        .into()
}
