use iced::widget::{center, column, container, mouse_area, opaque, row, space, stack};
use iced::{Background, Color, Element, Length, Theme};

use super::{accent_button, ghost_button};
use crate::theme::{self, spacing};
use crate::typography;

/// Overlays `dialog` (if any) on `base`, dimming and blocking what is behind
/// it. Clicking outside the dialog emits `on_dismiss`.
///
/// `base` is always wrapped the same way, so opening a dialog keeps its state
/// (scroll position, …).
pub fn modal<'a, M: Clone + 'a>(
    base: impl Into<Element<'a, M>>,
    dialog: Option<Element<'a, M>>,
    on_dismiss: M,
) -> Element<'a, M> {
    let mut layers = stack![base.into()].width(Length::Fill).height(Length::Fill);
    if let Some(dialog) = dialog {
        let scrim = center(opaque(dialog)).padding(spacing::XL).style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.7))),
            ..container::Style::default()
        });
        layers = layers.push(opaque(mouse_area(scrim).on_press(on_dismiss)));
    }
    layers.into()
}

/// A yes/no question to show inside [`modal`].
pub fn confirm_card<'a, M: Clone + 'a>(
    title: &'a str,
    message: &'a str,
    cancel: &'a str,
    confirm: &'a str,
    on_cancel: M,
    on_confirm: M,
) -> Element<'a, M> {
    let buttons = row![
        space::horizontal(),
        ghost_button(cancel, Some(on_cancel), None),
        accent_button(confirm, Some(on_confirm)),
    ]
    .spacing(spacing::SM);

    container(column![typography::heading(title), typography::body(message), buttons].spacing(spacing::MD))
        .padding(spacing::LG)
        .max_width(460)
        .style(solid)
        .into()
}

/// The glass card surface made opaque, so text behind it cannot show through.
fn solid(theme: &Theme) -> container::Style {
    let mut style = theme::glass(theme);
    if let Some(Background::Color(color)) = style.background {
        style.background = Some(Background::Color(Color { a: 1.0, ..color }));
    }
    style
}
