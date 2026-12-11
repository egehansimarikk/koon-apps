//! Command output kept for a log drawer.

use std::collections::VecDeque;

/// Which stream a log line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStream {
    Stdout,
    Stderr,
    /// Annotations added by the app itself (`$ command`, exit codes, …).
    Info,
}

impl From<crate::cmd::OutputStream> for LogStream {
    fn from(s: crate::cmd::OutputStream) -> Self {
        match s {
            crate::cmd::OutputStream::Stdout => Self::Stdout,
            crate::cmd::OutputStream::Stderr => Self::Stderr,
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
}
