//! Wayland clipboard access through wl-clipboard.
//!
//! `wl-paste --watch` runs a tiny command on every selection change; its
//! output lines are our change ticks (carrying `CLIPBOARD_STATE` when the
//! installed wl-clipboard provides it). The daemon then fetches the content
//! itself. When `--watch` is unsupported (compositor without the
//! data-control protocol) the caller falls back to polling [`fetch`].

use std::time::Duration;

use futures::{Stream, StreamExt};
use koon_sys::{CmdEvent, CommandSpec, OutputStream, SysError};

use crate::sensitive;
use crate::store::{Captured, Content, MAX_IMAGE_BYTES, MAX_TEXT_BYTES, Store};

const TIMEOUT: Duration = Duration::from_secs(5);

/// wl-paste and wl-copy are installed.
pub fn available() -> bool {
    koon_sys::which("wl-paste").is_some() && koon_sys::which("wl-copy").is_some()
}

/// What the watcher saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// The selection changed; `sensitive` when wl-clipboard flagged it.
    Changed { sensitive: bool, cleared: bool },
    /// `wl-paste --watch` stopped (unsupported or crashed).
    Ended(String),
}

/// Parses a tick line printed by the watch command.
pub fn parse_tick(line: &str) -> WatchEvent {
    match line.trim() {
        "sensitive" => WatchEvent::Changed { sensitive: true, cleared: false },
        "nil" | "clear" => WatchEvent::Changed { sensitive: false, cleared: true },
        _ => WatchEvent::Changed { sensitive: false, cleared: false },
    }
}

/// Selection-change events from `wl-paste --watch`.
pub fn changes() -> impl Stream<Item = WatchEvent> + Send + 'static {
    let spec = CommandSpec::new(
        "wl-paste",
        // Drain the piped content so wl-paste never hits a broken pipe.
        &["--watch", "sh", "-c", "cat >/dev/null; echo \"${CLIPBOARD_STATE:-data}\""],
    );
    let mut stderr_tail = String::new();
    koon_sys::stream_command(spec).filter_map(move |event| {
        let out = match event {
            CmdEvent::Line(OutputStream::Stdout, line) => Some(parse_tick(&line)),
            CmdEvent::Line(OutputStream::Stderr, line) => {
                stderr_tail = line;
                None
            }
            CmdEvent::Exited(code) => Some(WatchEvent::Ended(if stderr_tail.is_empty() {
                format!("wl-paste --watch exited ({code})")
            } else {
                format!("wl-paste --watch exited ({code}): {stderr_tail}")
            })),
            CmdEvent::SpawnFailed(msg) => Some(WatchEvent::Ended(msg)),
        };
        std::future::ready(out)
    })
}

/// Result of reading the current selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    Empty,
    /// Flagged by a password manager or the text heuristics.
    Sensitive,
    /// Only MIME types we don't record (files, rich text without plain text).
    Unsupported,
    Content(Captured),
}

/// Which MIME type to record from an offer, if any.
pub fn choose_mime(types: &[String]) -> Option<&str> {
    let has = |m: &str| types.iter().any(|t| t == m);
    for text in ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"] {
        if has(text) {
            return Some(text);
        }
    }
    has("image/png").then_some("image/png")
}

fn is_text_mime(mime: &str) -> bool {
    mime != "image/png"
}

/// Reads the current selection.
pub async fn fetch() -> Result<Fetched, SysError> {
    let types = match koon_sys::run("wl-paste", &["--list-types"], TIMEOUT).await? {
        out if out.success() => out.stdout.lines().map(str::to_owned).collect::<Vec<_>>(),
        // "Nothing is copied" exits non-zero.
        _ => return Ok(Fetched::Empty),
    };
    if types.is_empty() {
        return Ok(Fetched::Empty);
    }
    if sensitive::mime_marks_secret(&types) {
        return Ok(Fetched::Sensitive);
    }
    let Some(mime) = choose_mime(&types) else { return Ok(Fetched::Unsupported) };
    let bytes = koon_sys::run_bytes("wl-paste", &["--no-newline", "--type", mime], TIMEOUT).await?;
    if is_text_mime(mime) {
        if bytes.len() > MAX_TEXT_BYTES {
            return Ok(Fetched::Unsupported);
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if text.trim().is_empty() {
            return Ok(Fetched::Empty);
        }
        if sensitive::looks_sensitive(&text) {
            return Ok(Fetched::Sensitive);
        }
        Ok(Fetched::Content(Captured::Text(text)))
    } else if bytes.len() > MAX_IMAGE_BYTES {
        Ok(Fetched::Unsupported)
    } else {
        Ok(Fetched::Content(Captured::Png(bytes)))
    }
}

/// Puts a history entry back on the clipboard.
pub async fn copy(store: &Store, content: &Content) -> Result<(), String> {
    let (mime, data) = match content {
        Content::Text { text } => ("text/plain;charset=utf-8", text.clone().into_bytes()),
        Content::Image { file, .. } => {
            let path = store.image_path(file);
            let data = tokio::fs::read(&path).await.map_err(|e| format!("{}: {e}", path.display()))?;
            ("image/png", data)
        }
    };
    koon_sys::run_with_stdin("wl-copy", &["--type", mime], &data, TIMEOUT).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn ticks() {
        assert_eq!(parse_tick("data\n"), WatchEvent::Changed { sensitive: false, cleared: false });
        assert_eq!(parse_tick("sensitive"), WatchEvent::Changed { sensitive: true, cleared: false });
        assert_eq!(parse_tick("nil"), WatchEvent::Changed { sensitive: false, cleared: true });
    }

    #[test]
    fn mime_preference() {
        assert_eq!(
            choose_mime(&types(&["text/html", "text/plain;charset=utf-8", "image/png"])),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(choose_mime(&types(&["UTF8_STRING", "TEXT"])), Some("UTF8_STRING"));
        // Copying an image in a browser offers HTML + PNG.
        assert_eq!(choose_mime(&types(&["text/html", "image/png"])), Some("image/png"));
        assert_eq!(choose_mime(&types(&["text/uri-list", "x-special/gnome-copied-files"])), None);
        assert!(!is_text_mime("image/png"));
    }
}
