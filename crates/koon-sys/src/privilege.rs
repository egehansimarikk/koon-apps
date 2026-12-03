//! Privilege elevation for commands launched from GUIs.
//!
//! GUI apps have no TTY, so `sudo` cannot prompt. Privileged commands are
//! wrapped in `pkexec`, which asks through the session's polkit agent.

use crate::cmd::{CommandSpec, which};

/// `true` if the current process runs with effective UID 0.
///
/// Reads `/proc/self/status` to avoid `unsafe` libc calls.
pub fn is_root() -> bool {
    std::fs::read_to_string("/proc/self/status").ok().and_then(|s| parse_euid(&s)) == Some(0)
}

/// Extracts the effective UID from `/proc/<pid>/status`.
fn parse_euid(status: &str) -> Option<u32> {
    let line = status.lines().find(|l| l.starts_with("Uid:"))?;
    line.split_whitespace().nth(2)?.parse().ok()
}

/// Wraps `spec` in `pkexec` when not already root and `pkexec` exists;
/// otherwise returns it unchanged.
pub fn elevate(spec: CommandSpec) -> CommandSpec {
    elevate_with(spec, is_root(), which("pkexec").is_some())
}

/// Pure form of [`elevate`] for tests.
pub fn elevate_with(spec: CommandSpec, is_root: bool, has_pkexec: bool) -> CommandSpec {
    if is_root || !has_pkexec {
        return spec;
    }
    let mut args = Vec::with_capacity(spec.args.len() + 1);
    args.push(spec.program);
    args.extend(spec.args);
    CommandSpec { program: "pkexec".into(), args }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevation_rules() {
        let spec = CommandSpec::new("rpm-ostree", &["upgrade"]);
        assert_eq!(elevate_with(spec.clone(), false, true).display(), "pkexec rpm-ostree upgrade");
        assert_eq!(elevate_with(spec.clone(), true, true), spec);
        assert_eq!(elevate_with(spec.clone(), false, false), spec);
    }

    #[test]
    fn euid_parsing() {
        let status = "Name:\tcat\nUid:\t1000\t0\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_euid(status), Some(0));
        assert_eq!(parse_euid("Name: x\n"), None);
        // Real process: whatever it is, it parses.
        assert!(parse_euid(&std::fs::read_to_string("/proc/self/status").unwrap()).is_some());
    }
}
