//! Command-line flags. Parsing is pure so it can be unit-tested.

use std::fmt;

pub const USAGE: &str = "\
Usage: koon-clip [ACTION]

Without an action the clipboard popup opens (or is focused if already open).

  --daemon      Record clipboard history in the background (org.koon.Clip)
  --toggle      Open the popup, or close it if open (bind to Super+V)
  --show        Open or focus the popup
  --hide        Close the popup
  --clear       Delete the history (pinned entries are kept)
  --clear-all   Delete the history including pinned entries

  -h, --help    Show this help
  -V, --version Show the version

History and Quick Notes live in ~/.local/share/koon-clip/.
Requires wl-clipboard (wl-paste, wl-copy).";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Gui,
    Daemon,
    Toggle,
    Show,
    Hide,
    Clear { keep_pinned: bool },
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    Unknown(String),
    Unexpected(String),
    Conflict(String, String),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(a) => write!(f, "unknown option `{a}`"),
            Self::Unexpected(a) => write!(f, "unexpected argument `{a}`"),
            Self::Conflict(a, b) => write!(f, "`{a}` cannot be combined with `{b}`"),
        }
    }
}

impl std::error::Error for CliError {}

/// Parses arguments (without the program name).
pub fn parse_args<I, S>(args: I) -> Result<Mode, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut action: Option<(String, Mode)> = None;
    for arg in args.into_iter().map(Into::into) {
        let mode = match arg.as_str() {
            "--daemon" => Mode::Daemon,
            "--toggle" => Mode::Toggle,
            "--show" => Mode::Show,
            "--hide" => Mode::Hide,
            "--clear" => Mode::Clear { keep_pinned: true },
            "--clear-all" => Mode::Clear { keep_pinned: false },
            "-h" | "--help" => return Ok(Mode::Help),
            "-V" | "--version" => return Ok(Mode::Version),
            other if other.starts_with('-') => return Err(CliError::Unknown(arg)),
            _ => return Err(CliError::Unexpected(arg)),
        };
        if let Some((prev, _)) = &action {
            return Err(CliError::Conflict(prev.clone(), arg));
        }
        action = Some((arg, mode));
    }
    Ok(action.map_or(Mode::Gui, |(_, m)| m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Mode, CliError> {
        parse_args(args.iter().copied())
    }

    #[test]
    fn actions() {
        assert_eq!(p(&[]), Ok(Mode::Gui));
        assert_eq!(p(&["--daemon"]), Ok(Mode::Daemon));
        assert_eq!(p(&["--toggle"]), Ok(Mode::Toggle));
        assert_eq!(p(&["--show"]), Ok(Mode::Show));
        assert_eq!(p(&["--hide"]), Ok(Mode::Hide));
        assert_eq!(p(&["--clear"]), Ok(Mode::Clear { keep_pinned: true }));
        assert_eq!(p(&["--clear-all"]), Ok(Mode::Clear { keep_pinned: false }));
        assert_eq!(p(&["--toggle", "--help"]), Ok(Mode::Help));
        assert_eq!(p(&["-V"]), Ok(Mode::Version));
    }

    #[test]
    fn errors() {
        assert_eq!(p(&["--bogus"]), Err(CliError::Unknown("--bogus".into())));
        assert_eq!(p(&["paste"]), Err(CliError::Unexpected("paste".into())));
        assert_eq!(
            p(&["--daemon", "--toggle"]),
            Err(CliError::Conflict("--daemon".into(), "--toggle".into()))
        );
    }
}
