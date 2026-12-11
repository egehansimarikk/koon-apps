use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Alignment, Color, Element, Font, Length, Theme};

pub use koon_sys::log::{LogBuffer, LogLine, LogStream};

use crate::theme::{self, spacing};
use crate::typography::{self, SIZE_MONO};

fn line_color(stream: LogStream, theme: &Theme) -> Color {
    match stream {
        LogStream::Stdout => theme::TEXT_MUTED,
        LogStream::Stderr => theme::DANGER,
        LogStream::Info => theme.palette().primary,
    }
}

fn line_style(stream: LogStream) -> impl Fn(&Theme) -> text::Style {
    move |theme| text::Style { color: Some(line_color(stream, theme)) }
}

/// The drawer's wording, for apps that translate it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLabels {
    /// The header, including the line count.
    pub summary: String,
    pub clear: String,
    /// Shown above the output when [`LogBuffer::hidden`] is not zero.
    pub hidden: String,
    pub empty: String,
}

impl LogLabels {
    pub fn english(log: &LogBuffer) -> Self {
        Self {
            summary: match log.len() {
                0 => "Output".to_owned(),
                1 => "Output · 1 line".to_owned(),
                n => format!("Output · {n} lines"),
            },
            clear: "Clear".to_owned(),
            hidden: format!("… {} earlier lines hidden", log.hidden()),
            empty: "No output yet.".to_owned(),
        }
    }
}

/// [`log_viewer_with`] in English.
pub fn log_viewer<'a, M: Clone + 'a>(
    log: &'a LogBuffer,
    expanded: bool,
    on_toggle: M,
    on_clear: Option<M>,
) -> Element<'a, M> {
    log_viewer_with(log, expanded, on_toggle, on_clear, LogLabels::english(log))
}

/// A collapsible drawer showing command output.
///
/// Consecutive lines of the same stream are merged into one text block to
/// keep the widget tree small; only the last [`LogBuffer::VISIBLE_LINES`]
/// lines are rendered. The view sticks to the bottom as output arrives.
pub fn log_viewer_with<'a, M: Clone + 'a>(
    log: &'a LogBuffer,
    expanded: bool,
    on_toggle: M,
    on_clear: Option<M>,
    labels: LogLabels,
) -> Element<'a, M> {
    let chevron = if expanded { "▾" } else { "▸" };

    let mut header = row![
        button(
            row![text(chevron).size(14), typography::caption(labels.summary)]
                .spacing(spacing::SM)
                .align_y(Alignment::Center)
        )
        .padding(0)
        .style(theme::link_button)
        .on_press(on_toggle),
        space::horizontal(),
    ]
    .align_y(Alignment::Center);

    if !expanded {
        if let Some(last) = log.last() {
            header = header.push(typography::mono(truncate(&last.text, 80)).style(line_style(last.stream)));
        }
        return header.into();
    }

    if let Some(msg) = on_clear {
        header = header.push(
            button(typography::caption(labels.clear))
                .padding(0)
                .style(theme::link_button)
                .on_press_maybe((!log.is_empty()).then_some(msg)),
        );
    }

    let skip = log.len().saturating_sub(LogBuffer::VISIBLE_LINES);
    let mut blocks: Vec<(LogStream, String)> = Vec::new();
    for line in log.lines().skip(skip) {
        match blocks.last_mut() {
            Some((stream, block)) if *stream == line.stream => {
                block.push('\n');
                block.push_str(&line.text);
            }
            _ => blocks.push((line.stream, line.text.clone())),
        }
    }

    let mut body = column![].spacing(0).width(Length::Fill);
    if log.hidden() > 0 {
        body = body.push(typography::caption(labels.hidden));
    }
    if blocks.is_empty() {
        body = body.push(typography::caption(labels.empty));
    }
    for (stream, block) in blocks {
        body = body.push(text(block).font(Font::MONOSPACE).size(SIZE_MONO).style(line_style(stream)));
    }

    let output = container(
        scrollable(container(body).padding(spacing::SM).width(Length::Fill))
            .anchor_bottom()
            .style(theme::scrollbar)
            .height(Length::Fixed(220.0)),
    )
    .style(theme::sunken)
    .width(Length::Fill);

    column![header, output].spacing(spacing::SM).into()
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_on_char_boundaries() {
        assert_eq!(truncate("kōon", 10), "kōon");
        assert_eq!(truncate("abcdef", 4), "abc…");
    }
}
