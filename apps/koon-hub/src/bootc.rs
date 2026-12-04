//! The booted / staged / rollback images of an atomic system, read from
//! `bootc status` with rpm-ostree as the fallback, and the commands that act
//! on them.

use koon_sys::CommandSpec;
use serde::Deserialize;

use crate::parsers::{Deployment, OstreeStatus};

/// Background updater that could stage a new image over a queued rollback.
const UPDATE_TIMER: &str = "bootc-fetch-apply-updates.timer";
const UPDATE_SERVICE: &str = "bootc-fetch-apply-updates.service";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Image {
    pub version: Option<String>,
    /// Container image reference or ostree origin; may be empty.
    pub reference: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemImage {
    pub booted: Image,
    pub staged: Option<Image>,
    pub rollback: Option<Image>,
    /// The rollback image is already set to start at the next boot.
    pub rollback_queued: bool,
    /// The system has local rpm-ostree changes, so bootc cannot manage it.
    pub layered: bool,
    pub layered_packages: Vec<String>,
}

impl SystemImage {
    pub fn reboot_required(&self) -> bool {
        self.staged.is_some() || self.rollback_queued
    }

    pub fn can_rollback(&self) -> bool {
        self.rollback.is_some() && !self.rollback_queued
    }
}

/// Which tool changes the system image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Bootc,
    RpmOstree,
}

impl Engine {
    /// bootc where it can work; rpm-ostree for layered or bootc-less systems.
    pub fn select(has_bootc: bool, has_rpm_ostree: bool, layered: bool) -> Option<Self> {
        if has_bootc && !layered {
            Some(Self::Bootc)
        } else if has_rpm_ostree {
            Some(Self::RpmOstree)
        } else {
            None
        }
    }

    fn program(self) -> &'static str {
        match self {
            Self::Bootc => "bootc",
            Self::RpmOstree => "rpm-ostree",
        }
    }
}

// --- Commands (not elevated; callers wrap them with `koon_sys::elevate`) -----

/// Downloads and stages the newest image; nothing changes until a reboot.
pub fn upgrade_command(engine: Engine) -> CommandSpec {
    CommandSpec::new(engine.program(), &["upgrade"])
}

/// Queues the previous image for the next boot. As `ujust koon-rollback` does,
/// the background updater is stopped first, in the same privileged shell, so
/// it cannot stage an update over the rollback before the reboot.
pub fn rollback_command(engine: Engine) -> CommandSpec {
    let script = format!(
        "systemctl stop {UPDATE_TIMER} {UPDATE_SERVICE}\n\
         if ! \"$@\"; then systemctl start {UPDATE_TIMER}; exit 1; fi"
    );
    CommandSpec::new("sh", &["-c", &script, "koon-rollback", engine.program(), "rollback"])
}

/// Removes all layered packages so bootc can manage the system again.
pub fn reset_layers_command() -> CommandSpec {
    CommandSpec::new("rpm-ostree", &["reset"])
}

// --- `bootc status --format=json` --------------------------------------------

#[derive(Deserialize)]
struct Host {
    status: HostStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostStatus {
    #[serde(default)]
    booted: Option<BootEntry>,
    #[serde(default)]
    staged: Option<BootEntry>,
    #[serde(default)]
    rollback: Option<BootEntry>,
    #[serde(default)]
    rollback_queued: bool,
}

#[derive(Deserialize)]
struct BootEntry {
    #[serde(default)]
    image: Option<ImageStatus>,
    #[serde(default)]
    incompatible: bool,
}

#[derive(Deserialize)]
struct ImageStatus {
    #[serde(default)]
    image: Option<ImageReference>,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Deserialize)]
struct ImageReference {
    #[serde(default)]
    image: String,
}

impl From<&BootEntry> for Image {
    fn from(entry: &BootEntry) -> Self {
        let status = entry.image.as_ref();
        Self {
            version: status.and_then(|s| s.version.clone()).filter(|v| !v.is_empty()),
            reference: status.and_then(|s| s.image.as_ref()).map(|r| r.image.clone()).unwrap_or_default(),
        }
    }
}

/// Parses `bootc status --format=json`. Fails when the host is not deployed
/// through bootc (no booted entry).
pub fn parse_status(json: &str) -> Result<SystemImage, String> {
    let host: Host = serde_json::from_str(json).map_err(|e| format!("could not parse bootc status: {e}"))?;
    let status = host.status;
    let booted = status.booted.ok_or("this system is not deployed with bootc")?;
    let layered = booted.incompatible || status.staged.as_ref().is_some_and(|s| s.incompatible);
    Ok(SystemImage {
        booted: Image::from(&booted),
        staged: status.staged.as_ref().map(Image::from),
        rollback: status.rollback.as_ref().map(Image::from),
        rollback_queued: status.rollback_queued,
        layered,
        layered_packages: Vec::new(),
    })
}

// --- rpm-ostree --------------------------------------------------------------

fn ostree_image(d: &Deployment) -> Image {
    Image { version: d.version.clone(), reference: d.origin.clone() }
}

/// The same view built from `rpm-ostree status`, whose deployments are listed
/// in boot order.
pub fn from_ostree(status: &OstreeStatus) -> Option<SystemImage> {
    let booted_at = status.deployments.iter().position(|d| d.booted)?;
    let booted = &status.deployments[booted_at];
    let staged = status.staged();
    // Something older sorted ahead of the booted deployment: a queued rollback.
    let queued = status.deployments.first().filter(|d| !d.booted && !d.staged);
    let previous = status.deployments[booted_at + 1..].iter().find(|d| !d.staged);

    let mut layered_packages = booted.layered_packages.clone();
    for p in staged.map(|d| d.layered_packages.as_slice()).unwrap_or_default() {
        if !layered_packages.contains(p) {
            layered_packages.push(p.clone());
        }
    }
    Some(SystemImage {
        booted: ostree_image(booted),
        staged: staged.map(ostree_image),
        rollback: queued.or(previous).map(ostree_image),
        rollback_queued: queued.is_some(),
        layered: !layered_packages.is_empty(),
        layered_packages,
    })
}

/// Combines both sources: bootc is authoritative, rpm-ostree fills in package
/// names and takes over when bootc cannot be read (it may require root).
pub fn resolve(
    bootc: Option<&Result<SystemImage, String>>,
    ostree: Option<&Result<OstreeStatus, String>>,
) -> Option<Result<SystemImage, String>> {
    let from_ostree = ostree.and_then(|r| r.as_ref().ok()).and_then(from_ostree);
    match (bootc, from_ostree) {
        (Some(Ok(image)), fallback) => {
            let mut image = image.clone();
            if let Some(fallback) = fallback {
                image.layered |= fallback.layered;
                image.layered_packages = fallback.layered_packages;
                // Layered entries carry no image details in bootc's output.
                if image.booted == Image::default() {
                    image.booted = fallback.booted;
                }
                if image.staged == Some(Image::default()) {
                    image.staged = fallback.staged;
                }
                if image.rollback == Some(Image::default()) {
                    image.rollback = fallback.rollback;
                }
            }
            Some(Ok(image))
        }
        (_, Some(fallback)) => Some(Ok(fallback)),
        (Some(Err(err)), None) => Some(Err(err.clone())),
        (None, None) => ostree.and_then(|r| r.as_ref().err()).map(|e| Err(e.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(version: &str) -> String {
        format!(
            r#"{{"image": {{"image": {{"image": "ghcr.io/koon/os:latest", "transport": "registry"}},
                 "version": "{version}", "imageDigest": "sha256:aa"}},
                 "incompatible": false, "pinned": false}}"#
        )
    }

    fn host(booted: &str, staged: &str, rollback: &str, queued: bool) -> String {
        format!(
            r#"{{"apiVersion": "org.containers.bootc/v1", "kind": "BootcHost",
                 "status": {{"booted": {booted}, "staged": {staged}, "rollback": {rollback},
                             "rollbackQueued": {queued}, "type": "bootcHost"}}}}"#
        )
    }

    #[test]
    fn bootc_status_slots() {
        let s = parse_status(&host(&entry("45.2"), "null", &entry("45.1"), false)).unwrap();
        assert_eq!(s.booted.version.as_deref(), Some("45.2"));
        assert_eq!(s.booted.reference, "ghcr.io/koon/os:latest");
        assert_eq!(s.rollback.as_ref().unwrap().version.as_deref(), Some("45.1"));
        assert!(!s.reboot_required() && s.can_rollback() && !s.layered);

        let s = parse_status(&host(&entry("45.2"), &entry("45.3"), "null", false)).unwrap();
        assert!(s.reboot_required() && !s.can_rollback());

        let s = parse_status(&host(&entry("45.2"), "null", &entry("45.1"), true)).unwrap();
        assert!(s.reboot_required() && !s.can_rollback(), "a second rollback would cancel the first");
    }

    #[test]
    fn bootc_status_layered_and_unusable() {
        let layered = r#"{"image": null, "cachedUpdate": null, "incompatible": true}"#;
        let s = parse_status(&host(layered, "null", "null", false)).unwrap();
        assert!(s.layered);
        assert_eq!(s.booted, Image::default());

        assert!(parse_status(&host("null", "null", "null", false)).is_err());
        assert!(parse_status("error: must be root").is_err());
    }

    fn deployment(version: &str, booted: bool, staged: bool) -> Deployment {
        Deployment {
            origin: "img".into(),
            version: Some(version.into()),
            booted,
            staged,
            ..Default::default()
        }
    }

    fn version(image: Option<&Image>) -> Option<&str> {
        image.and_then(|i| i.version.as_deref())
    }

    #[test]
    fn ostree_fallback_finds_slots() {
        let status = OstreeStatus {
            deployments: vec![
                deployment("3", false, true),
                deployment("2", true, false),
                deployment("1", false, false),
            ],
            state: None,
        };
        let s = from_ostree(&status).unwrap();
        assert_eq!(version(s.staged.as_ref()), Some("3"));
        assert_eq!(version(s.rollback.as_ref()), Some("1"));
        assert!(!s.rollback_queued);

        let queued = OstreeStatus {
            deployments: vec![deployment("1", false, false), deployment("2", true, false)],
            state: None,
        };
        let s = from_ostree(&queued).unwrap();
        assert!(s.rollback_queued && !s.can_rollback());
        assert_eq!(version(s.rollback.as_ref()), Some("1"));
    }

    #[test]
    fn resolve_prefers_bootc_and_fills_layered_details() {
        let mut booted = deployment("2", true, false);
        booted.layered_packages = vec!["htop".into()];
        let ostree = Ok(OstreeStatus { deployments: vec![booted], state: None });

        let fallback = resolve(Some(&Err("needs root".into())), Some(&ostree)).unwrap().unwrap();
        assert!(fallback.layered);

        let bootc = Ok(SystemImage { layered: true, ..Default::default() });
        let merged = resolve(Some(&bootc), Some(&ostree)).unwrap().unwrap();
        assert_eq!(merged.layered_packages, ["htop"]);
        assert_eq!(merged.booted.version.as_deref(), Some("2"));

        assert_eq!(resolve(Some(&Err("x".into())), None), Some(Err("x".into())));
        assert_eq!(resolve(None, None), None);
    }

    #[test]
    fn engine_and_commands() {
        assert_eq!(Engine::select(true, true, false), Some(Engine::Bootc));
        assert_eq!(Engine::select(true, true, true), Some(Engine::RpmOstree));
        assert_eq!(Engine::select(false, true, false), Some(Engine::RpmOstree));
        assert_eq!(Engine::select(false, false, false), None);
        assert_eq!(upgrade_command(Engine::Bootc).display(), "bootc upgrade");
        assert_eq!(reset_layers_command().display(), "rpm-ostree reset");
    }

    /// Runs the real rollback script with stub `systemctl`/`bootc` functions.
    #[test]
    fn rollback_script_restores_the_timer_on_failure() {
        let spec = rollback_command(Engine::Bootc);
        assert_eq!(spec.program, "sh");
        assert_eq!(&spec.args[2..], ["koon-rollback", "bootc", "rollback"]);
        for (result, restarted) in [(0, false), (1, true)] {
            let script =
                format!("systemctl() {{ echo \"$*\"; }}\nbootc() {{ return {result}; }}\n{}", spec.args[1]);
            let out = std::process::Command::new("sh")
                .args(["-c", &script, "koon-rollback", "bootc", "rollback"])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(stdout.starts_with("stop bootc-fetch-apply-updates.timer"));
            assert_eq!(stdout.contains("start bootc-fetch-apply-updates.timer"), restarted);
            assert_eq!(out.status.code(), Some(result));
        }
    }
}
