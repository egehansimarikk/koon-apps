//! Command-line flags. Parsing is pure so it can be unit-tested.

use std::fmt;
use std::path::PathBuf;

pub const USAGE: &str = "\
Usage: koon-wall [ACTION]

Without an action the wallpaper gallery opens.

  --set PATH       Apply a wallpaper and its accent palette
  --restore        Re-apply the saved wallpaper and palette (for autostart)
  --reset          Reset the accent to Kōon Sky Blue (#38bdf8)
  --palette PATH   Print the palette extracted from an image as JSON

  -h, --help       Show this help
  -V, --version    Show the version

The palette is saved to ~/.config/koon/theme.json and broadcast as
org.koon.Wall.ThemeUpdated. Wallpapers are set with swww or swaybg.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Gui,
    Set(PathBuf),
    Restore,
    Reset,
    Palette(PathBuf),
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    Unknown(String),
    Unexpected(String),
    Conflict(String, String),
    MissingPath(String),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(a) => write!(f, "unknown option `{a}`"),
            Self::Unexpected(a) => write!(f, "unexpected argument `{a}`"),
            Self::Conflict(a, b) => write!(f, "`{a}` cannot be combined with `{b}`"),
            Self::MissingPath(a) => write!(f, "`{a}` needs an image path"),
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
    let mut args = args.into_iter().map(Into::into);
    let mut action: Option<(String, Mode)> = None;
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut path = |flag: &str| {
            inline
                .clone()
                .or_else(|| args.next())
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| CliError::MissingPath(flag.to_owned()))
        };
        let mode = match flag.as_str() {
            "--set" => Mode::Set(path("--set")?),
            "--palette" => Mode::Palette(path("--palette")?),
            "--restore" => Mode::Restore,
            "--reset" => Mode::Reset,
            "-h" | "--help" => return Ok(Mode::Help),
            "-V" | "--version" => return Ok(Mode::Version),
            other if other.starts_with('-') => return Err(CliError::Unknown(arg)),
            _ => return Err(CliError::Unexpected(arg)),
        };
        if inline.is_some() && !matches!(mode, Mode::Set(_) | Mode::Palette(_)) {
            return Err(CliError::Unexpected(arg));
        }
        if let Some((prev, _)) = &action {
            return Err(CliError::Conflict(prev.clone(), flag));
        }
        action = Some((flag, mode));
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
        assert_eq!(p(&["--set", "/w/a.png"]), Ok(Mode::Set("/w/a.png".into())));
        assert_eq!(p(&["--set=/w/b.jpg"]), Ok(Mode::Set("/w/b.jpg".into())));
        assert_eq!(p(&["--palette", "x.webp"]), Ok(Mode::Palette("x.webp".into())));
        assert_eq!(p(&["--restore"]), Ok(Mode::Restore));
        assert_eq!(p(&["--reset"]), Ok(Mode::Reset));
        assert_eq!(p(&["--reset", "--help"]), Ok(Mode::Help));
        assert_eq!(p(&["-V"]), Ok(Mode::Version));
    }

    #[test]
    fn errors() {
        assert_eq!(p(&["--set"]), Err(CliError::MissingPath("--set".into())));
        assert_eq!(p(&["--set="]), Err(CliError::MissingPath("--set".into())));
        assert_eq!(p(&["--bogus"]), Err(CliError::Unknown("--bogus".into())));
        assert_eq!(p(&["wall.png"]), Err(CliError::Unexpected("wall.png".into())));
        assert_eq!(p(&["--reset=1"]), Err(CliError::Unexpected("--reset=1".into())));
        assert_eq!(
            p(&["--restore", "--reset"]),
            Err(CliError::Conflict("--restore".into(), "--reset".into()))
        );
    }
}
