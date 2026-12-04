use std::collections::VecDeque;

use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Alignment, Color, Element, Font, Length, Theme};

use crate::theme::{self, spacing};
use crate::typography::{self, SIZE_MONO};

/// Which stream a log line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStream {
    Stdout,
    Stderr,
    /// Annotations added by the app itself (`$ command`, exit codes, …).
    Info,
}

impl From<koon_sys::OutputStream> for LogStream {
    fn from(s: koon_sys::OutputStream) -> Self {
        match s {
            koon_sys::OutputStream::Stdout => Self::Stdout,
            koon_sys::OutputStream::Stderr => Self::Stderr,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub stream: LogStream,
    pub text: String,
}

/// Bounded buffer of command output lines.
#[derive(Debug, Clone)]
pub struct LogBuffer {
    lines: VecDeque<LogLine>,
    capacity: usize,
    dropped: usize,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }
}

impl LogBuffer {
    pub const DEFAULT_CAPACITY: usize = 2000;
    /// How many trailing lines the viewer renders.
    pub const VISIBLE_LINES: usize = 400;

    pub fn with_capacity(capacity: usize) -> Self {
        Self { lines: VecDeque::with_capacity(capacity.min(256)), capacity: capacity.max(1), dropped: 0 }
    }

    /// Appends a line, normalising carriage-return progress output and ANSI
    /// escape sequences. Evicts the oldest line once full.
    pub fn push(&mut self, stream: LogStream, raw: impl AsRef<str>) {
        let text = sanitize(raw.as_ref());
        if self.lines.len() == self.capacity {
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(LogLine { stream, text });
    }

    pub fn info(&mut self, text: impl AsRef<str>) {
        self.push(LogStream::Info, text);
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.dropped = 0;
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Number of lines evicted because the buffer was full.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    pub fn lines(&self) -> impl DoubleEndedIterator<Item = &LogLine> + ExactSizeIterator {
        self.lines.iter()
    }

    /// Lines the viewer does not show: evicted, or above the visible tail.
    pub fn hidden(&self) -> usize {
        self.dropped + self.len().saturating_sub(Self::VISIBLE_LINES)
    }

    pub fn last(&self) -> Option<&LogLine> {
        self.lines.back()
    }
}

/// Keeps only the final carriage-return segment and strips ANSI CSI/OSC sequences.
fn sanitize(raw: &str) -> String {
    let raw = raw.trim_end_matches(['\n', '\r']);
    let segment = raw.rsplit('\r').find(|s| !s.is_empty()).unwrap_or("");
    let mut out = String::with_capacity(segment.len());
    let mut chars = segment.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // CSI: ESC [ params final-byte(0x40..=0x7e)
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            // OSC: ESC ] ... (BEL | ESC \)
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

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
    fn ring_buffer_evicts_oldest() {
        let mut log = LogBuffer::with_capacity(3);
        for i in 0..5 {
            log.push(LogStream::Stdout, format!("line {i}"));
        }
        assert_eq!(log.len(), 3);
        assert_eq!(log.dropped(), 2);
        let texts: Vec<_> = log.lines().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["line 2", "line 3", "line 4"]);
        log.clear();
        assert!(log.is_empty());
        assert_eq!(log.dropped(), 0);
    }

    #[test]
    fn sanitizes_progress_and_ansi() {
        assert_eq!(sanitize("Downloading 10%\rDownloading 55%\rDownloading 100%\n"), "Downloading 100%");
        assert_eq!(sanitize("\u{1b}[1;32mOK\u{1b}[0m done"), "OK done");
        assert_eq!(sanitize("\u{1b}]0;title\u{7}text"), "text");
        assert_eq!(sanitize("trailing cr\r"), "trailing cr");
        assert_eq!(sanitize(""), "");
    }

    #[test]
    fn truncates_on_char_boundaries() {
        assert_eq!(truncate("kōon", 10), "kōon");
        assert_eq!(truncate("abcdef", 4), "abc…");
    }
}
