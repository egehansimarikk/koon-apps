//! Command-line flags. Parsing is pure so it can be unit-tested.

use std::fmt;

/// Replay buffer lengths offered in the UI and accepted on the CLI.
pub const REPLAY_LENGTHS: [u32; 3] = [15, 30, 60];
pub const DEFAULT_REPLAY_SECONDS: u32 = 30;

pub const USAGE: &str = "\
Usage: koon-capture [ACTION] [OPTIONS]

Without an action the graphical app opens.

Screenshots (saved to ~/Pictures/Screenshots and copied to the clipboard):
  --fullscreen            Capture all outputs
  --region                Select a region with slurp
  --window                Capture the focused window (Hyprland, Sway, niri)
  --no-clipboard          Do not copy the screenshot to the clipboard

Instant replay (clips saved to ~/Videos/Clips):
  --save-replay           Save the last N seconds of the replay buffer
  --replay-start [SECS]   Start the replay buffer (15, 30 or 60; default 30)
  --replay-stop           Stop the replay buffer
  --daemon [SECS]         Run the headless replay service (org.koon.Capture);
                          starts recording immediately when SECS is given

  -h, --help              Show this help
  -V, --version           Show the version

Exit status: 0 success, 1 failure, 2 usage error, 130 cancelled.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShotKind {
    Fullscreen,
    Region,
    Window,
}

impl ShotKind {
    pub const ALL: [ShotKind; 3] = [Self::Fullscreen, Self::Region, Self::Window];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Fullscreen => "Fullscreen",
            Self::Region => "Region",
            Self::Window => "Active Window",
        }
    }
}

/// What the process should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Gui,
    Shot { kind: ShotKind, clipboard: bool },
    SaveReplay,
    ReplayStart(u32),
    ReplayStop,
    Daemon(Option<u32>),
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    Unknown(String),
    Conflict(String, String),
    BadSeconds(String),
    Unexpected(String),
    NoClipboardWithoutShot,
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(a) => write!(f, "unknown option `{a}`"),
            Self::Conflict(a, b) => write!(f, "`{a}` cannot be combined with `{b}`"),
            Self::BadSeconds(s) => write!(f, "invalid replay length `{s}` (expected 15, 30 or 60)"),
            Self::Unexpected(a) => write!(f, "unexpected argument `{a}`"),
            Self::NoClipboardWithoutShot => {
                f.write_str("`--no-clipboard` requires --fullscreen, --region or --window")
            }
        }
    }
}

impl std::error::Error for CliError {}

fn parse_seconds(raw: &str) -> Result<u32, CliError> {
    raw.trim_end_matches('s')
        .parse::<u32>()
        .ok()
        .filter(|s| REPLAY_LENGTHS.contains(s))
        .ok_or_else(|| CliError::BadSeconds(raw.to_owned()))
}

/// Reads an optional `SECS` value given inline (`--flag=30`) or as the next
/// non-flag argument.
fn optional_secs(
    args: &mut std::iter::Peekable<impl Iterator<Item = String>>,
    inline: Option<&str>,
) -> Result<Option<u32>, CliError> {
    if let Some(v) = inline {
        return parse_seconds(v).map(Some);
    }
    match args.next_if(|next| !next.starts_with('-')) {
        Some(v) => parse_seconds(&v).map(Some),
        None => Ok(None),
    }
}

/// Parses arguments (without the program name).
pub fn parse_args<I, S>(args: I) -> Result<Mode, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut args = args.into_iter().map(Into::into).peekable();
    let mut action: Option<(String, Mode)> = None;
    let mut clipboard = true;
    let mut no_clipboard_flag = false;

    while let Some(arg) = args.next() {
        // Accept `--flag=value` for the flags that take a value.
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mode = match flag.as_str() {
            "--fullscreen" => Mode::Shot { kind: ShotKind::Fullscreen, clipboard: true },
            "--region" => Mode::Shot { kind: ShotKind::Region, clipboard: true },
            "--window" | "--active-window" => Mode::Shot { kind: ShotKind::Window, clipboard: true },
            "--save-replay" => Mode::SaveReplay,
            "--replay-start" => Mode::ReplayStart(
                optional_secs(&mut args, inline.as_deref())?.unwrap_or(DEFAULT_REPLAY_SECONDS),
            ),
            "--replay-stop" => Mode::ReplayStop,
            "--daemon" => Mode::Daemon(optional_secs(&mut args, inline.as_deref())?),
            "-h" | "--help" => return Ok(Mode::Help),
            "-V" | "--version" => return Ok(Mode::Version),
            "--no-clipboard" => {
                clipboard = false;
                no_clipboard_flag = true;
                continue;
            }
            other if other.starts_with('-') => return Err(CliError::Unknown(arg)),
            _ => return Err(CliError::Unexpected(arg)),
        };
        if inline.is_some() && !matches!(mode, Mode::ReplayStart(_) | Mode::Daemon(_)) {
            return Err(CliError::Unexpected(arg));
        }
        if let Some((prev, _)) = &action {
            return Err(CliError::Conflict(prev.clone(), flag));
        }
        action = Some((flag, mode));
    }

    match action.map(|(_, m)| m) {
        Some(Mode::Shot { kind, .. }) => Ok(Mode::Shot { kind, clipboard }),
        _ if no_clipboard_flag => Err(CliError::NoClipboardWithoutShot),
        Some(mode) => Ok(mode),
        None => Ok(Mode::Gui),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Mode, CliError> {
        parse_args(args.iter().copied())
    }

    #[test]
    fn no_args_opens_gui() {
        assert_eq!(p(&[]), Ok(Mode::Gui));
    }

    #[test]
    fn screenshot_flags() {
        assert_eq!(p(&["--region"]), Ok(Mode::Shot { kind: ShotKind::Region, clipboard: true }));
        assert_eq!(p(&["--fullscreen"]), Ok(Mode::Shot { kind: ShotKind::Fullscreen, clipboard: true }));
        assert_eq!(p(&["--window"]), Ok(Mode::Shot { kind: ShotKind::Window, clipboard: true }));
        assert_eq!(
            p(&["--no-clipboard", "--region"]),
            Ok(Mode::Shot { kind: ShotKind::Region, clipboard: false })
        );
        assert_eq!(
            p(&["--active-window", "--no-clipboard"]),
            Ok(Mode::Shot { kind: ShotKind::Window, clipboard: false })
        );
    }

    #[test]
    fn replay_flags() {
        assert_eq!(p(&["--save-replay"]), Ok(Mode::SaveReplay));
        assert_eq!(p(&["--replay-stop"]), Ok(Mode::ReplayStop));
        assert_eq!(p(&["--replay-start"]), Ok(Mode::ReplayStart(30)));
        assert_eq!(p(&["--replay-start", "60"]), Ok(Mode::ReplayStart(60)));
        assert_eq!(p(&["--replay-start=15"]), Ok(Mode::ReplayStart(15)));
        assert_eq!(p(&["--replay-start", "15s"]), Ok(Mode::ReplayStart(15)));
        assert_eq!(p(&["--daemon"]), Ok(Mode::Daemon(None)));
        assert_eq!(p(&["--daemon", "30"]), Ok(Mode::Daemon(Some(30))));
    }

    #[test]
    fn help_and_version_win() {
        assert_eq!(p(&["--region", "--help"]), Ok(Mode::Help));
        assert_eq!(p(&["-V"]), Ok(Mode::Version));
    }

    #[test]
    fn errors() {
        assert_eq!(p(&["--bogus"]), Err(CliError::Unknown("--bogus".into())));
        assert_eq!(p(&["shot"]), Err(CliError::Unexpected("shot".into())));
        assert_eq!(
            p(&["--region", "--fullscreen"]),
            Err(CliError::Conflict("--region".into(), "--fullscreen".into()))
        );
        assert_eq!(p(&["--replay-start", "45"]), Err(CliError::BadSeconds("45".into())));
        assert_eq!(p(&["--replay-start=abc"]), Err(CliError::BadSeconds("abc".into())));
        assert_eq!(p(&["--region=1"]), Err(CliError::Unexpected("--region=1".into())));
        assert_eq!(p(&["--no-clipboard"]), Err(CliError::NoClipboardWithoutShot));
        assert_eq!(p(&["--no-clipboard", "--save-replay"]), Err(CliError::NoClipboardWithoutShot));
        assert!(CliError::BadSeconds("45".into()).to_string().contains("15, 30 or 60"));
    }
}
