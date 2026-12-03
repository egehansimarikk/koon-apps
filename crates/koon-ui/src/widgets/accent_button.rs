use iced::widget::{Button, button, row, text};
use iced::{Alignment, Element, Length, Theme};

use crate::theme::{self, spacing};
use crate::typography::{FONT_SEMIBOLD, SIZE_BODY};

const SPINNER: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

/// Braille spinner glyph for animation frame `frame`.
pub fn spinner(frame: usize) -> &'static str {
    SPINNER[frame % SPINNER.len()]
}

fn label<'a, M: 'a>(label: &'a str, busy: Option<usize>) -> Element<'a, M> {
    let mut content = row![].spacing(spacing::SM).align_y(Alignment::Center);
    if let Some(frame) = busy {
        content = content.push(text(spinner(frame)).size(SIZE_BODY));
    }
    content.push(text(label).size(SIZE_BODY).font(FONT_SEMIBOLD)).into()
}

/// Filled accent button. Disabled when `on_press` is `None`.
pub fn accent_button<'a, M: Clone + 'a>(text: &'a str, on_press: Option<M>) -> Button<'a, M, Theme> {
    button(label(text, None)).padding([8, 16]).style(theme::accent_button).on_press_maybe(on_press)
}

/// Outlined secondary button. Pass `busy = Some(frame)` to show a spinner
/// (and the button is disabled while busy).
pub fn ghost_button<'a, M: Clone + 'a>(
    text: &'a str,
    on_press: Option<M>,
    busy: Option<usize>,
) -> Button<'a, M, Theme> {
    let on_press = if busy.is_some() { None } else { on_press };
    button(label(text, busy)).padding([8, 16]).style(theme::ghost_button).on_press_maybe(on_press)
}

/// A segmented control: one button per option, the selected one filled.
///
/// When `enabled` is false all segments are inert (e.g. while switching).
pub fn segmented<'a, T, M>(
    options: &[(T, &'a str)],
    selected: Option<T>,
    enabled: bool,
    on_select: impl Fn(T) -> M,
) -> Element<'a, M>
where
    T: Copy + PartialEq,
    M: Clone + 'a,
{
    row(options.iter().map(|&(value, text)| {
        let is_selected = selected == Some(value);
        let on_press = (enabled && !is_selected).then(|| on_select(value));
        button(label(text, None))
            .padding([8, 14])
            .width(Length::Fill)
            .style(theme::segment_button(is_selected))
            .on_press_maybe(on_press)
            .into()
    }))
    .spacing(spacing::SM)
    .width(Length::Fill)
    .into()
}
