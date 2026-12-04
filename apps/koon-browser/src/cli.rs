//! Command line of the browser process.
//!
//! Chromium reads the same arguments: its switches always have the form
//! `--name` or `--name=value`, so every argument that starts with `-` is left
//! to it, and the other arguments are URLs or files to open.

use std::path::Path;

pub const USAGE: &str = "\
Usage: koon-browser [OPTION]... [URL|FILE]...

Opens each URL or file in a tab of Kōon Browser. When the browser is already
running, the tabs open in its window.

  --new-window     Open them in a new window instead
  -h, --help       Show this help
  -V, --version    Show the version

Other options are passed to Chromium. KOON_BROWSER_OZONE=x11 or wayland chooses
the display backend; ~/.config/koon/browser-flags.conf adds Chromium switches.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Help,
    Version,
    Browse(Launch),
}

/// What one start of the browser (or a second start, handed to the first)
/// asks to open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    /// Positional arguments as given: URLs, file paths or host names.
    pub targets: Vec<String>,
    pub new_window: bool,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Mode {
    let mut launch = Launch::default();
    let mut only_targets = false;
    for arg in args {
        if only_targets {
            launch.targets.push(arg);
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => return Mode::Help,
            "-V" | "--version" => return Mode::Version,
            "--new-window" => launch.new_window = true,
            "--" => only_targets = true,
            _ if arg.starts_with('-') => {}
            _ => launch.targets.push(arg),
        }
    }
    Mode::Browse(launch)
}

/// The URL to load for one positional argument, resolved like a browser
/// would: URLs as they are, existing files as `file://` URLs, anything else
/// that looks like a host name over HTTPS. `None` for an empty argument or a
/// `javascript:` URL, which a launcher must not be able to run.
pub fn target_url(arg: &str, cwd: &Path, exists: impl Fn(&Path) -> bool) -> Option<String> {
    let arg = arg.trim();
    if arg.is_empty() {
        return None;
    }
    if let Some(scheme) = scheme_of(arg) {
        return (scheme != "javascript").then(|| arg.to_owned());
    }
    let path = cwd.join(arg);
    if exists(&path) {
        return Some(file_url(&normalize(&path)));
    }
    if !arg.contains(char::is_whitespace) && (arg.contains('.') || arg.starts_with("localhost")) {
        return Some(format!("https://{arg}"));
    }
    None
}

/// The lower-cased scheme of `arg` when it is a URL: a known scheme, or any
/// scheme followed by `//`. `localhost:8080` is a host, not a URL.
fn scheme_of(arg: &str) -> Option<String> {
    const KNOWN: &[&str] =
        &["about", "chrome", "data", "file", "http", "https", "javascript", "koon", "mailto", "view-source"];
    let (scheme, rest) = arg.split_once(':')?;
    let valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    let scheme = scheme.to_ascii_lowercase();
    (valid && (KNOWN.contains(&scheme.as_str()) || rest.starts_with("//"))).then_some(scheme)
}

/// Removes `.` and `..` components without touching the file system.
fn normalize(path: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `file://` URL of an absolute path, percent-encoding everything but
/// unreserved characters and `/`.
pub fn file_url(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut url = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Mode {
        parse(args.iter().map(|a| (*a).to_owned()))
    }

    #[test]
    fn modes_and_targets() {
        assert_eq!(parse_strs(&["--help"]), Mode::Help);
        assert_eq!(parse_strs(&["x", "-V"]), Mode::Version);
        assert_eq!(
            parse_strs(&["--ozone-platform=x11", "example.org", "--new-window", "a.html"]),
            Mode::Browse(Launch { targets: vec!["example.org".into(), "a.html".into()], new_window: true })
        );
        assert_eq!(
            parse_strs(&["--", "--help", "-x"]),
            Mode::Browse(Launch { targets: vec!["--help".into(), "-x".into()], new_window: false })
        );
        assert_eq!(parse_strs(&[]), Mode::Browse(Launch::default()));
    }

    #[test]
    fn target_urls() {
        let cwd = Path::new("/home/u/dir");
        let none = |_: &Path| false;
        let all = |_: &Path| true;
        assert_eq!(target_url("https://a.org/x?y", cwd, none).as_deref(), Some("https://a.org/x?y"));
        assert_eq!(target_url("HTTP://A.org", cwd, none).as_deref(), Some("HTTP://A.org"));
        assert_eq!(target_url("koon://newtab/", cwd, none).as_deref(), Some("koon://newtab/"));
        assert_eq!(target_url("javascript:alert(1)", cwd, all), None);
        assert_eq!(target_url("  ", cwd, all), None);
        assert_eq!(target_url("example.org", cwd, none).as_deref(), Some("https://example.org"));
        assert_eq!(target_url("localhost:8080", cwd, none).as_deref(), Some("https://localhost:8080"));
        assert_eq!(target_url("no host here", cwd, none), None);
        assert_eq!(
            target_url("../My Page#1.html", cwd, all).as_deref(),
            Some("file:///home/u/My%20Page%231.html")
        );
        assert_eq!(target_url("/tmp/ç.html", cwd, all).as_deref(), Some("file:///tmp/%C3%A7.html"));
        assert_eq!(target_url("ssh://h", cwd, none).as_deref(), Some("ssh://h"));
    }
}
