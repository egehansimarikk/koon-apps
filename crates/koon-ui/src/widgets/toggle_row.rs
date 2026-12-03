use iced::widget::{column, row, space, text, toggler};
use iced::{Alignment, Element, Length};

use crate::theme::{self, spacing};
use crate::typography;

/// A settings row: label + description on the left, extra trailing items
/// (badges, buttons) and a toggle on the right.
///
/// The toggle is disabled when `on_toggle` is `None`.
pub fn toggle_row<'a, M: 'a>(
    label: impl text::IntoFragment<'a>,
    description: impl text::IntoFragment<'a>,
    extras: impl IntoIterator<Item = Element<'a, M>>,
    is_on: bool,
    on_toggle: Option<impl Fn(bool) -> M + 'a>,
) -> Element<'a, M> {
    row![column![typography::body(label), typography::caption(description)].spacing(2), space::horizontal(),]
        .extend(extras)
        .push(toggler(is_on).on_toggle_maybe(on_toggle).size(20).style(theme::toggle))
        .spacing(spacing::MD)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
}
