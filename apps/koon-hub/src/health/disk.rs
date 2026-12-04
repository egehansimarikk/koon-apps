//! Free space on the filesystems system updates are written to, read with
//! `df`.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use koon_sys::run;
use tracing::warn;

const MIB: u64 = 1 << 20;
pub const GIB: u64 = 1 << 30;

const CRITICAL_BELOW: u64 = 2 * GIB;
const WARN_BELOW: u64 = 5 * GIB;
/// Below this share of the filesystem also warns …
const WARN_PERCENT: u64 = 10;
/// … but only while less than this is free, so large disks stay quiet.
const PERCENT_CAP: u64 = 20 * GIB;

/// How long before a disk that is still low alerts again.
const COOLDOWN: Duration = Duration::from_secs(6 * 60 * 60);
/// Losing this much since the last alert alerts again before then.
const FURTHER_DROP: u64 = 512 * MIB;
/// Free space must climb this far above the warning line to re-arm.
const REARM_MARGIN: u64 = GIB;

const QUERY_TIMEOUT: Duration = Duration::from_secs(20);
/// Exists on systems deployed through ostree (including bootc).
const OSTREE_MARKER: &str = "/run/ostree-booted";
const VAR_HOME: &str = "/var/home";
/// Every path that may be checked, and so may appear in an alert.
pub const CHECKED_PATHS: [&str; 3] = ["/", "/sysroot", VAR_HOME];
/// Image and memory filesystems, whose free space says nothing about the disk.
const IGNORED_TYPES: [&str; 6] = ["composefs", "overlay", "squashfs", "erofs", "tmpfs", "ramfs"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filesystem {
    pub source: String,
    pub size: u64,
    pub avail: u64,
    /// The checked path, which need not be the mount point.
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Critical,
}

/// Free space below this is low.
pub fn warning_line(size: u64) -> u64 {
    WARN_BELOW.max((size / 100 * WARN_PERCENT).min(PERCENT_CAP))
}

pub fn severity(avail: u64, size: u64) -> Option<Severity> {
    if avail < CRITICAL_BELOW {
        Some(Severity::Critical)
    } else {
        (avail < warning_line(size)).then_some(Severity::Warning)
    }
}

/// The root of an ostree system is a read-only composefs image that always
/// reports itself full; its disk is mounted at `/sysroot`.
fn checked_paths(ostree: bool, var_home: bool) -> Vec<&'static str> {
    let mut paths = vec![if ostree { "/sysroot" } else { "/" }];
    if var_home {
        paths.push(VAR_HOME);
    }
    paths
}

/// Parses `df -B1 --output=source,fstype,size,avail,file`. Paths sharing a
/// device (btrfs subvolumes, bind mounts) are listed once.
fn parse_df(output: &str) -> Vec<Filesystem> {
    let mut found: Vec<Filesystem> = Vec::new();
    // The header is translated, so it is skipped by position.
    for line in output.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let (Some(source), Some(fstype), Some(size), Some(avail), Some(path)) =
            (fields.next(), fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (Ok(size), Ok(avail)) = (size.parse::<u64>(), avail.parse::<u64>()) else { continue };
        if size == 0 || IGNORED_TYPES.contains(&fstype) || found.iter().any(|f| f.source == source) {
            continue;
        }
        found.push(Filesystem { source: source.to_owned(), size, avail, path: path.to_owned() });
    }
    found
}

async fn df(paths: &[&str]) -> Vec<Filesystem> {
    let mut args = vec!["-B1", "--output=source,fstype,size,avail,file", "--"];
    args.extend_from_slice(paths);
    match run("df", &args, QUERY_TIMEOUT).await {
        Ok(out) => parse_df(&out.stdout),
        Err(err) => {
            warn!("cannot read free disk space: {err}");
            Vec::new()
        }
    }
}

pub async fn read_filesystems() -> Vec<Filesystem> {
    df(&checked_paths(Path::new(OSTREE_MARKER).exists(), Path::new(VAR_HOME).is_dir())).await
}

/// The filesystem holding `path` now.
pub async fn read_filesystem(path: &str) -> Option<Filesystem> {
    df(&[path]).await.into_iter().next()
}

#[derive(Debug, Clone, Copy)]
struct Raised {
    at: Instant,
    avail: u64,
    severity: Severity,
}

/// Decides when a low filesystem is worth another alert.
#[derive(Debug, Default)]
pub struct DiskMonitor(HashMap<String, Raised>);

impl DiskMonitor {
    /// The severity to alert with, if an alert is due.
    pub fn observe(&mut self, fs: &Filesystem, now: Instant) -> Option<Severity> {
        let Some(severity) = severity(fs.avail, fs.size) else {
            if fs.avail >= warning_line(fs.size) + REARM_MARGIN {
                self.0.remove(&fs.source);
            }
            return None;
        };
        let due = self.0.get(&fs.source).is_none_or(|last| {
            now.duration_since(last.at) >= COOLDOWN
                || severity > last.severity
                || fs.avail.saturating_add(FURTHER_DROP) <= last.avail
        });
        if !due {
            return None;
        }
        self.0.insert(fs.source.clone(), Raised { at: now, avail: fs.avail, severity });
        Some(severity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TB: u64 = 1000 * GIB;

    fn fs(avail: u64) -> Filesystem {
        Filesystem { source: "/dev/sda3".into(), size: 100 * GIB, avail, path: "/sysroot".into() }
    }

    #[test]
    fn thresholds() {
        assert_eq!(severity(GIB, TB), Some(Severity::Critical));
        assert_eq!(severity(2 * GIB - 1, TB), Some(Severity::Critical));
        assert_eq!(severity(2 * GIB, TB), Some(Severity::Warning));
        assert_eq!(severity(5 * GIB - 1, 20 * GIB), Some(Severity::Warning));
        assert_eq!(severity(5 * GIB, 40 * GIB), None);
        // 10 % of 100 GiB.
        assert_eq!(severity(9 * GIB, 100 * GIB), Some(Severity::Warning));
        assert_eq!(severity(11 * GIB, 100 * GIB), None);
        // On a large disk the percentage stops at 20 GiB.
        assert_eq!(severity(19 * GIB, TB), Some(Severity::Warning));
        assert_eq!(severity(90 * GIB, TB), None);
    }

    #[test]
    fn composefs_root_is_not_probed_or_reported() {
        assert_eq!(checked_paths(true, true), ["/sysroot", "/var/home"]);
        assert_eq!(checked_paths(false, false), ["/"]);
        let out = "Filesystem Type 1B-blocks Avail File\n\
                   composefs overlay 8000000 0 /\n";
        assert!(parse_df(out).is_empty());
    }

    #[test]
    fn parses_df_and_merges_shared_devices() {
        let out = "Dosya sistemi  Tür        1B-blok          Boş Dosya\n\
                   /dev/nvme0n1p3 btrfs 107374182400 1073741824 /sysroot\n\
                   /dev/nvme0n1p3 btrfs 107374182400 1073741824 /var/home\n";
        let found = parse_df(out);
        assert_eq!(
            found,
            [Filesystem {
                source: "/dev/nvme0n1p3".into(),
                size: 100 * GIB,
                avail: GIB,
                path: "/sysroot".into()
            }]
        );
        assert_eq!(severity(found[0].avail, found[0].size), Some(Severity::Critical));

        let separate = "h\n/dev/a xfs 100 50 /sysroot\n/dev/b xfs 100 50 /var/home\n";
        assert_eq!(parse_df(separate).len(), 2);
        assert!(parse_df("").is_empty());
    }

    #[test]
    fn alerts_are_rate_limited() {
        let mut monitor = DiskMonitor::default();
        let start = Instant::now();
        let later = |minutes: u64| start + Duration::from_secs(minutes * 60);

        assert_eq!(monitor.observe(&fs(4 * GIB), start), Some(Severity::Warning));
        assert_eq!(monitor.observe(&fs(4 * GIB), later(1)), None);
        assert_eq!(monitor.observe(&fs(4 * GIB - 100 * MIB), later(2)), None);
        // A further drop, then an escalation.
        assert_eq!(monitor.observe(&fs(3 * GIB), later(3)), Some(Severity::Warning));
        assert_eq!(monitor.observe(&fs(GIB + 900 * MIB), later(4)), Some(Severity::Critical));
        assert_eq!(monitor.observe(&fs(GIB + 900 * MIB), later(5)), None);
        // Still low six hours later.
        assert_eq!(monitor.observe(&fs(GIB + 900 * MIB), later(4 + 6 * 60)), Some(Severity::Critical));
        // Hovering around the line does not re-arm; real recovery does.
        assert_eq!(monitor.observe(&fs(10 * GIB + MIB), later(370)), None);
        assert_eq!(monitor.observe(&fs(9 * GIB), later(371)), None);
        assert_eq!(monitor.observe(&fs(50 * GIB), later(372)), None);
        assert_eq!(monitor.observe(&fs(9 * GIB), later(373)), Some(Severity::Warning));
    }
}
