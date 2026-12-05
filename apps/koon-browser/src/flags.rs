//! Chromium switches the browser process adds to its own command line.

use crate::options::Options;
use crate::paths::{APP_ID, Paths};

/// One switch: `--name` or `--name=value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub name: String,
    pub value: Option<String>,
}

impl Switch {
    fn new(name: &str, value: Option<&str>) -> Self {
        Self { name: name.to_owned(), value: value.map(str::to_owned) }
    }

    /// Parses `--name` or `--name=value`; anything else is not a switch.
    pub fn parse(token: &str) -> Option<Self> {
        let body = token.strip_prefix("--")?;
        let (name, value) = match body.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (body, None),
        };
        let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
        valid.then(|| Self::new(name, value))
    }
}

/// Switches from `browser-flags.conf`: whitespace-separated, `#` starts a
/// comment. Tokens that are not switches are returned as errors to log.
pub fn parse_flags_file(text: &str) -> (Vec<Switch>, Vec<String>) {
    let mut switches = Vec::new();
    let mut ignored = Vec::new();
    for line in text.lines() {
        let line = line.split_once('#').map_or(line, |(code, _)| code);
        for token in line.split_whitespace() {
            match Switch::parse(token) {
                Some(switch) => switches.push(switch),
                None => ignored.push(token.to_owned()),
            }
        }
    }
    (switches, ignored)
}

/// The switches for this start. `ozone` is `$KOON_BROWSER_OZONE`; the user's
/// own switches come last so that they win.
pub fn browser_switches(
    paths: &Paths,
    options: Options,
    ozone: Option<&str>,
    user: Vec<Switch>,
) -> Vec<Switch> {
    let cache = paths.cache.to_string_lossy();
    let mut switches = vec![
        // The window's Wayland app_id and X11 WM_CLASS.
        Switch::new("class", Some(APP_ID)),
        Switch::new("disk-cache-dir", Some(&cache)),
        // No background downloads from Google's component updater: the
        // Widevine CDM is installed by Kōon Hub when the user asks for it.
        Switch::new("disable-component-update", None),
        // No "make me your default browser" prompt at start. Not the
        // DefaultBrowserSettingEnabled policy: false also disables the
        // "Make default" button in Chromium's settings.
        Switch::new("no-default-browser-check", None),
    ];
    if !options.hardware_acceleration {
        switches.push(Switch::new("disable-gpu", None));
    }
    match ozone {
        Some(platform @ ("x11" | "wayland")) => switches.push(Switch::new("ozone-platform", Some(platform))),
        Some(other) if !other.is_empty() => {
            tracing::warn!("KOON_BROWSER_OZONE={other} ignored: use x11 or wayland");
        }
        _ => {}
    }
    switches.extend(user);
    switches
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn switch_parsing() {
        assert_eq!(Switch::parse("--disable-gpu"), Some(Switch::new("disable-gpu", None)));
        assert_eq!(
            Switch::parse("--enable-features=A,B=c"),
            Some(Switch::new("enable-features", Some("A,B=c")))
        );
        assert_eq!(Switch::parse("-x"), None);
        assert_eq!(Switch::parse("--"), None);
        assert_eq!(Switch::parse("--a b"), None);
    }

    #[test]
    fn flags_file() {
        let (switches, ignored) = parse_flags_file(
            "# GPU trouble\n--disable-gpu   --use-gl=angle # trailing\n\nnot-a-switch\n  --x=1\n",
        );
        assert_eq!(
            switches,
            vec![
                Switch::new("disable-gpu", None),
                Switch::new("use-gl", Some("angle")),
                Switch::new("x", Some("1"))
            ]
        );
        assert_eq!(ignored, vec!["not-a-switch".to_owned()]);
    }

    #[test]
    fn defaults_ozone_and_user_last() {
        let paths = Paths::from_dirs(Path::new("/d"), Path::new("/c"), Path::new("/f"), PathBuf::from("/i"));
        let names = |s: &[Switch]| s.iter().map(|s| s.name.clone()).collect::<Vec<_>>();

        let on = Options::default();
        let s = browser_switches(&paths, on, None, vec![]);
        assert_eq!(
            names(&s),
            ["class", "disk-cache-dir", "disable-component-update", "no-default-browser-check"]
        );
        assert_eq!(s[0].value.as_deref(), Some("org.koon.Browser"));
        assert_eq!(s[1].value.as_deref(), Some("/c/koon-browser"));

        let s = browser_switches(&paths, on, Some("x11"), vec![Switch::new("disable-gpu", None)]);
        assert_eq!(names(&s)[4..], ["ozone-platform", "disable-gpu"]);
        assert_eq!(names(&browser_switches(&paths, on, Some("mir"), vec![])).len(), 4);

        let off = Options { hardware_acceleration: false, ..Options::default() };
        assert_eq!(names(&browser_switches(&paths, off, None, vec![]))[4..], ["disable-gpu"]);
    }
}
