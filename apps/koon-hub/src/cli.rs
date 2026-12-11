//! Command-line parsing.

use koon_sys::hidraw::DeviceId;

pub const USAGE: &str = "\
Usage: koon-hub [OPTION]

Without options, opens the Kōon Hub window.

  --alert              Show the error dialog for one failure; needs one of:
    --unit NAME          a failed systemd unit (add --user for a user unit)
    --payload FILE       a JSON failure description ('-' reads standard input)
  --watch-errors       Watch critical services and show an alert when one fails
  --background         Stay in the system tray without opening the window, and
                       notify when OS or Flatpak updates are available
  --dry-run            With --alert or --watch-errors: print recovery commands
                       instead of running them
  --webhid-access ID   Ask whether this session may use a WebHID device (ID is
                       VVVV:PPPP), for browser-based configurators
  --webhid-apply ID    As root: add that device's udev rule (run by
                       --webhid-access through pkexec)
  --tab NAME           Open the window on updates, apps or tools
  --install-pick ID    Install or update one of Kōon Picks (koondsp, neiro,
                       nocturne) without a window
  --system-upgrade ENGINE
                       As root: run the system upgrade (bootc or rpm-ostree)
                       for the window, which pauses and cancels it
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

/// The window's pages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Updates,
    Apps,
    Tools,
}

impl Tab {
    pub const ALL: [Self; 3] = [Self::Updates, Self::Apps, Self::Tools];

    pub fn name(self) -> &'static str {
        match self {
            Self::Updates => "updates",
            Self::Apps => "apps",
            Self::Tools => "tools",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Gui(Tab),
    InstallPick(String),
    SystemUpgrade(crate::bootc::Engine),
    Alert(AlertSource),
    Watch,
    /// System tray icon and periodic update notifications; no window.
    Background,
    WebhidAccess(DeviceId),
    WebhidApply(DeviceId),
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
    let mut background = false;
    let (mut unit, mut payload) = (None, None);
    let mut webhid = None;
    let mut single = None;
    let mut tab = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Args { mode: Mode::Help, dry_run: false }),
            "-V" | "--version" => return Ok(Args { mode: Mode::Version, dry_run: false }),
            "--alert" => alert = true,
            "--watch-errors" => watch = true,
            "--background" => background = true,
            "--dry-run" => dry_run = true,
            "--user" => user = true,
            "--unit" => unit = Some(args.next().ok_or(CliError::MissingValue("--unit"))?),
            "--payload" => payload = Some(args.next().ok_or(CliError::MissingValue("--payload"))?),
            flag @ ("--webhid-access" | "--webhid-apply") => {
                let name = if flag == "--webhid-access" { "--webhid-access" } else { "--webhid-apply" };
                let value = args.next().ok_or(CliError::MissingValue(name))?;
                let id =
                    DeviceId::parse(&value).ok_or(CliError::Invalid("the device ID must be VVVV:PPPP"))?;
                if webhid.is_some() {
                    return Err(CliError::Invalid("give one --webhid-access or --webhid-apply"));
                }
                webhid = Some(if name == "--webhid-access" {
                    Mode::WebhidAccess(id)
                } else {
                    Mode::WebhidApply(id)
                });
            }
            "--tab" => {
                let value = args.next().ok_or(CliError::MissingValue("--tab"))?;
                let found = Tab::ALL.into_iter().find(|t| t.name() == value);
                tab = Some(found.ok_or(CliError::Invalid("--tab takes updates, apps or tools"))?);
            }
            "--install-pick" => {
                let id = args.next().ok_or(CliError::MissingValue("--install-pick"))?;
                if crate::github::pick(&id).is_none() {
                    return Err(CliError::Invalid("--install-pick takes koondsp, neiro or nocturne"));
                }
                single = Some(Mode::InstallPick(id));
            }
            "--system-upgrade" => {
                let name = args.next().ok_or(CliError::MissingValue("--system-upgrade"))?;
                let engine = crate::transfer::parse_engine(&name)
                    .ok_or(CliError::Invalid("--system-upgrade takes bootc or rpm-ostree"))?;
                single = Some(Mode::SystemUpgrade(engine));
            }
            _ => return Err(CliError::Unknown(arg)),
        }
    }

    let others = alert || watch || background || dry_run || user || unit.is_some() || payload.is_some();
    if let Some(mode) = single {
        if others || webhid.is_some() || tab.is_some() {
            return Err(CliError::Invalid("--install-pick and --system-upgrade take no other options"));
        }
        return Ok(Args { mode, dry_run: false });
    }
    if tab.is_some() && (others || webhid.is_some()) {
        return Err(CliError::Invalid("--tab takes no other options"));
    }
    if let Some(mode) = webhid {
        if alert || watch || background || dry_run || user || unit.is_some() || payload.is_some() {
            return Err(CliError::Invalid("--webhid-access and --webhid-apply take no other options"));
        }
        return Ok(Args { mode, dry_run: false });
    }
    if alert && watch {
        return Err(CliError::Invalid("--alert and --watch-errors cannot be combined"));
    }
    if background && (alert || watch || dry_run || user || unit.is_some() || payload.is_some()) {
        return Err(CliError::Invalid("--background takes no other options"));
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
    } else if background {
        Mode::Background
    } else {
        Mode::Gui(tab.unwrap_or_default())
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
        assert_eq!(parse(&[]).unwrap().mode, Mode::Gui(Tab::Updates));
        assert_eq!(parse(&["--tab", "tools"]).unwrap().mode, Mode::Gui(Tab::Tools));
        assert_eq!(parse(&["--install-pick", "koondsp"]).unwrap().mode, Mode::InstallPick("koondsp".into()));
        assert_eq!(
            parse(&["--system-upgrade", "rpm-ostree"]).unwrap().mode,
            Mode::SystemUpgrade(crate::bootc::Engine::RpmOstree)
        );
        assert_eq!(parse(&["--watch-errors"]).unwrap().mode, Mode::Watch);
        assert_eq!(parse(&["--background"]).unwrap().mode, Mode::Background);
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
        assert_eq!(
            parse(&["--webhid-access", "28e9:3256"]).unwrap().mode,
            Mode::WebhidAccess(DeviceId::new(0x28e9, 0x3256))
        );
        assert_eq!(
            parse(&["--webhid-apply", "373B:1085"]).unwrap().mode,
            Mode::WebhidApply(DeviceId::new(0x373b, 0x1085))
        );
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
            &["--background", "--watch-errors"],
            &["--background", "--dry-run"],
            &["--background", "--alert", "--unit", "a.service"],
            &["--nope"],
            &["--webhid-access"],
            &["--webhid-access", "28e9"],
            &["--webhid-apply", "28e9:3256; rm -rf /"],
            &["--webhid-access", "28e9:3256", "--webhid-apply", "28e9:3256"],
            &["--webhid-access", "28e9:3256", "--dry-run"],
            &["--tab", "games"],
            &["--tab", "apps", "--background"],
            &["--install-pick", "easyeffects"],
            &["--install-pick", "neiro", "--tab", "apps"],
            &["--system-upgrade", "sh"],
            &["--system-upgrade"],
            &["--system-upgrade", "bootc", "--dry-run"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
