//! Command-line parsing.

pub const USAGE: &str = "\
Usage: koon-hub [OPTION]

Without options, opens the Kōon Hub window.

  --alert              Show the error dialog for one failure; needs one of:
    --unit NAME          a failed systemd unit (add --user for a user unit)
    --payload FILE       a JSON failure description ('-' reads standard input)
  --watch-errors       Watch critical services and show an alert when one fails
  --dry-run            With --alert or --watch-errors: print recovery commands
                       instead of running them
  -h, --help           Show this help
  -V, --version        Show the version";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertSource {
    Unit {
        name: String,
        user: bool,
    },
    /// Path of a JSON payload, or `-` for standard input.
    Payload(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Gui,
    Alert(AlertSource),
    Watch,
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub mode: Mode,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CliError {
    #[error("unknown option '{0}'")]
    Unknown(String),
    #[error("{0} needs a value")]
    MissingValue(&'static str),
    #[error("{0}")]
    Invalid(&'static str),
}

pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, CliError> {
    let mut args = args.into_iter();
    let (mut alert, mut watch, mut dry_run, mut user) = (false, false, false, false);
    let (mut unit, mut payload) = (None, None);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Args { mode: Mode::Help, dry_run: false }),
            "-V" | "--version" => return Ok(Args { mode: Mode::Version, dry_run: false }),
            "--alert" => alert = true,
            "--watch-errors" => watch = true,
            "--dry-run" => dry_run = true,
            "--user" => user = true,
            "--unit" => unit = Some(args.next().ok_or(CliError::MissingValue("--unit"))?),
            "--payload" => payload = Some(args.next().ok_or(CliError::MissingValue("--payload"))?),
            _ => return Err(CliError::Unknown(arg)),
        }
    }

    if alert && watch {
        return Err(CliError::Invalid("--alert and --watch-errors cannot be combined"));
    }
    if !alert && (unit.is_some() || payload.is_some() || user) {
        return Err(CliError::Invalid("--unit, --user and --payload need --alert"));
    }
    if dry_run && !alert && !watch {
        return Err(CliError::Invalid("--dry-run needs --alert or --watch-errors"));
    }

    let mode = if alert {
        match (unit, payload) {
            (Some(name), None) => Mode::Alert(AlertSource::Unit { name, user }),
            (None, Some(path)) if !user => Mode::Alert(AlertSource::Payload(path)),
            _ => {
                return Err(CliError::Invalid("--alert needs either --unit NAME [--user] or --payload FILE"));
            }
        }
    } else if watch {
        Mode::Watch
    } else {
        Mode::Gui
    };
    Ok(Args { mode, dry_run })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, CliError> {
        parse_args(args.iter().map(|a| (*a).to_owned()))
    }

    #[test]
    fn modes() {
        assert_eq!(parse(&[]).unwrap().mode, Mode::Gui);
        assert_eq!(parse(&["--watch-errors"]).unwrap().mode, Mode::Watch);
        assert_eq!(
            parse(&["--alert", "--unit", "pipewire.service", "--user", "--dry-run"]).unwrap(),
            Args {
                mode: Mode::Alert(AlertSource::Unit { name: "pipewire.service".into(), user: true }),
                dry_run: true
            }
        );
        assert_eq!(
            parse(&["--alert", "--payload", "-"]).unwrap().mode,
            Mode::Alert(AlertSource::Payload("-".into()))
        );
        assert_eq!(parse(&["--help"]).unwrap().mode, Mode::Help);
    }

    #[test]
    fn rejects_bad_combinations() {
        for args in [
            &["--alert"][..],
            &["--alert", "--unit"],
            &["--alert", "--unit", "a.service", "--payload", "x"],
            &["--alert", "--payload", "x", "--user"],
            &["--unit", "a.service"],
            &["--dry-run"],
            &["--alert", "--watch-errors"],
            &["--nope"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
