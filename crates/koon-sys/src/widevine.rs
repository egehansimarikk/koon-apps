//! Where Kōon Browser finds the Widevine CDM, which Kōon Hub installs on
//! request (no Widevine bytes ship with Kōon OS).
//!
//! The layout is Chromium's: `<profile>/WidevineCdm/<version>/` holds
//! `manifest.json` and [`LIBRARY`]. The browser points Chromium at the
//! highest complete version through [`HINT_FILE`].

use std::cmp::Ordering;
use std::fmt;
use std::path::{Path, PathBuf};

/// The library inside a version directory.
pub const LIBRARY: &str = "_platform_specific/linux_x64/libwidevinecdm.so";

/// Chromium's hint file in [`cdm_root`]: JSON `{"Path": "<version dir>"}`.
pub const HINT_FILE: &str = "latest-component-updated-widevine-cdm";

/// `~/.local/share/koon-browser/WidevineCdm`, inside the browser profile.
pub fn cdm_root() -> PathBuf {
    crate::data_dir().join("koon-browser/WidevineCdm")
}

/// A dotted version such as `4.10.3112.0`: one to four numbers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CdmVersion(Vec<u32>);

impl CdmVersion {
    pub fn parse(s: &str) -> Option<Self> {
        let parts: Option<Vec<u32>> = s
            .split('.')
            .map(|p| {
                (!p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| p.parse().ok())
                    .flatten()
            })
            .collect();
        parts.filter(|p| (1..=4).contains(&p.len())).map(Self)
    }
}

impl Ord for CdmVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        // Missing parts count as 0, so 4.10 == 4.10.0.0 in order.
        let len = self.0.len().max(other.0.len());
        let part = |v: &Self, i: usize| v.0.get(i).copied().unwrap_or(0);
        (0..len).map(|i| part(self, i).cmp(&part(other, i))).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
    }
}

impl PartialOrd for CdmVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for CdmVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self.0.iter().map(u32::to_string).collect();
        f.write_str(&parts.join("."))
    }
}

/// One complete CDM version directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cdm {
    pub version: CdmVersion,
    pub dir: PathBuf,
}

/// The complete CDMs under `root` (normally [`cdm_root`]), highest first.
/// Directories that are not versions or lack a file are skipped, including
/// an install still in progress (Kōon Hub renames it into place at the end).
pub fn installed(root: &Path) -> Vec<Cdm> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut cdms: Vec<Cdm> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let version = CdmVersion::parse(entry.file_name().to_str()?)?;
            let dir = entry.path();
            let complete = dir.join("manifest.json").is_file() && dir.join(LIBRARY).is_file();
            complete.then_some(Cdm { version, dir })
        })
        .collect();
    cdms.sort_by(|a, b| b.version.cmp(&a.version));
    cdms
}

/// The highest complete CDM under `root`.
pub fn latest(root: &Path) -> Option<Cdm> {
    installed(root).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        let v = |s| CdmVersion::parse(s).unwrap();
        assert_eq!(v("4.10.3112.0").to_string(), "4.10.3112.0");
        assert!(v("4.10.3112.0") > v("4.10.2891.0"));
        assert!(v("4.10.10.0") > v("4.10.9.9"));
        assert_eq!(v("4.10").cmp(&v("4.10.0.0")), Ordering::Equal);
        for bad in ["", "4..1", "4.10.3112.0.1", "v4", "4.10-x", ".tmp", "4.1 ", "+4", "9999999999"] {
            assert_eq!(CdmVersion::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn picks_the_highest_complete_version() {
        let root = std::env::temp_dir().join(format!("koon-widevine-{}", std::process::id()));
        let make = |name: &str, complete: bool| {
            let dir = root.join(name);
            std::fs::create_dir_all(dir.join("_platform_specific/linux_x64")).unwrap();
            std::fs::write(dir.join("manifest.json"), "{}").unwrap();
            if complete {
                std::fs::write(dir.join(LIBRARY), "").unwrap();
            }
        };
        make("4.10.2891.0", true);
        make("4.10.3112.0", true);
        make("4.10.9999.0", false); // no library
        make(".install-4.11.0.0", true); // not a version
        std::fs::write(root.join(HINT_FILE), "{}").unwrap();

        let found = installed(&root);
        let latest = latest(&root);
        std::fs::remove_dir_all(&root).unwrap();

        let names: Vec<String> = found.iter().map(|c| c.version.to_string()).collect();
        assert_eq!(names, ["4.10.3112.0", "4.10.2891.0"]);
        assert_eq!(latest.unwrap().dir, root.join("4.10.3112.0"));
        assert!(installed(Path::new("/nonexistent")).is_empty());
    }
}
