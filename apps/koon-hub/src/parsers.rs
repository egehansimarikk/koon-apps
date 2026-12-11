//! Pure parsers for command output used by `koon-hub`.

use serde::Deserialize;

/// One rpm-ostree deployment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deployment {
    /// Origin / container image reference (e.g. `ostree-image-signed:docker://…`).
    pub origin: String,
    pub version: Option<String>,
    pub booted: bool,
    pub staged: bool,
    pub pinned: bool,
    pub layered_packages: Vec<String>,
}

/// Parsed `rpm-ostree status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OstreeStatus {
    /// Deployments in boot order: index 0 is the default for the next boot.
    pub deployments: Vec<Deployment>,
    /// Daemon state (`idle`, `busy`), when known.
    pub state: Option<String>,
}

impl OstreeStatus {
    pub fn booted(&self) -> Option<&Deployment> {
        self.deployments.iter().find(|d| d.booted)
    }

    pub fn staged(&self) -> Option<&Deployment> {
        self.deployments.iter().find(|d| d.staged)
    }

    /// A deployment other than the booted one will be used on next boot.
    pub fn reboot_required(&self) -> bool {
        self.staged().is_some() || self.deployments.first().is_some_and(|d| !d.booted)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("could not parse rpm-ostree status: {0}")]
pub struct ParseError(String);

// --- JSON (`rpm-ostree status --json`) --------------------------------------

#[derive(Deserialize)]
struct JsonStatus {
    #[serde(default)]
    deployments: Vec<JsonDeployment>,
    #[serde(default)]
    transaction: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct JsonDeployment {
    #[serde(default)]
    booted: bool,
    #[serde(default)]
    staged: bool,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    origin: Option<String>,
    #[serde(default, rename = "container-image-reference")]
    container_image_reference: Option<String>,
    #[serde(default, rename = "requested-packages")]
    requested_packages: Vec<String>,
    #[serde(default, rename = "requested-local-packages")]
    requested_local_packages: Vec<String>,
    #[serde(default, rename = "requested-base-removals")]
    requested_base_removals: Vec<String>,
}

/// Parses `rpm-ostree status --json`.
pub fn parse_rpm_ostree_status_json(json: &str) -> Result<OstreeStatus, ParseError> {
    let raw: JsonStatus = serde_json::from_str(json).map_err(|e| ParseError(e.to_string()))?;
    let deployments = raw
        .deployments
        .into_iter()
        .map(|d| Deployment {
            origin: d.container_image_reference.or(d.origin).unwrap_or_default(),
            version: d.version.filter(|v| !v.is_empty()),
            booted: d.booted,
            staged: d.staged,
            pinned: d.pinned,
            // Everything that stops bootc from managing the deployment.
            layered_packages: [d.requested_packages, d.requested_local_packages, d.requested_base_removals]
                .concat(),
        })
        .collect();
    let state = Some(match raw.transaction {
        Some(v) if !v.is_null() => "busy".to_owned(),
        _ => "idle".to_owned(),
    });
    Ok(OstreeStatus { deployments, state })
}

// --- Text (`rpm-ostree status`) ---------------------------------------------

/// Parses the human-readable `rpm-ostree status` output.
///
/// Deployment headers start at column 0 with `●`/`*` (booted) or two spaces;
/// detail lines are indented further and contain `Key: value`.
pub fn parse_rpm_ostree_status(text: &str) -> Result<OstreeStatus, ParseError> {
    let mut status = OstreeStatus::default();
    let mut in_deployments = false;

    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(char::is_whitespace) && !line.starts_with(['●', '*']) {
            // Top-level `Key: value`.
            if let Some((key, value)) = line.split_once(':') {
                match key.trim() {
                    "State" => status.state = Some(value.trim().to_owned()),
                    "Deployments" => in_deployments = true,
                    _ => {}
                }
            }
            continue;
        }
        if !in_deployments {
            continue;
        }

        let (booted, rest) = if let Some(rest) = line.strip_prefix('●').or_else(|| line.strip_prefix('*')) {
            (true, rest)
        } else {
            (false, line)
        };
        let indent = rest.len() - rest.trim_start().len();
        let content = rest.trim();

        // Header: booted marker, or exactly two-space indent, and not `Key: value`.
        let is_header = booted || (indent <= 2 && !looks_like_detail(content));
        if is_header {
            status.deployments.push(Deployment { origin: content.to_owned(), booted, ..Default::default() });
            continue;
        }

        let Some(dep) = status.deployments.last_mut() else { continue };
        let Some((key, value)) = content.split_once(':') else { continue };
        let value = value.trim();
        match key.trim() {
            "Version" => {
                // `41.20250101.0 (2025-01-01T00:00:00Z)` → `41.20250101.0`
                dep.version = value.split_whitespace().next().map(str::to_owned);
            }
            "Staged" => dep.staged = value.eq_ignore_ascii_case("yes"),
            "Pinned" => dep.pinned = value.eq_ignore_ascii_case("yes"),
            "LayeredPackages" => {
                dep.layered_packages = value.split_whitespace().map(str::to_owned).collect();
            }
            _ => {}
        }
    }

    if !in_deployments {
        return Err(ParseError("missing `Deployments:` section".into()));
    }
    Ok(status)
}

fn looks_like_detail(content: &str) -> bool {
    // Origins like `ostree-image-signed:docker://…` contain `:` but no space
    // before it; detail keys are single CamelCase words followed by `: `.
    match content.split_once(": ") {
        Some((key, _)) => !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric()),
        None => false,
    }
}

/// Parses `rpm-ostree upgrade --check`: `Some(true)` if an update is available.
pub fn parse_upgrade_check(output: &str) -> Option<bool> {
    let lower = output.to_ascii_lowercase();
    if lower.contains("availableupdate") || lower.contains("available update") {
        Some(true)
    } else if lower.contains("no updates available") || lower.contains("no upgrade available") {
        Some(false)
    } else {
        None
    }
}

/// Identifies the update `rpm-ostree upgrade --check` offers: its `Version`
/// and `Digest`/`Commit` lines, so the same update is recognised again later.
pub fn upgrade_fingerprint(output: &str) -> Option<String> {
    let (_, available) = output.split_once("AvailableUpdate:")?;
    let lines: Vec<&str> = available
        .lines()
        .map(str::trim)
        .filter(|l| ["Version:", "Digest:", "Commit:"].iter().any(|key| l.starts_with(key)))
        .collect();
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// Parses `flatpak remote-ls --updates --columns=application` into app IDs.
pub fn parse_flatpak_updates(output: &str) -> Vec<String> {
    let mut ids: Vec<String> = output
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|id| id.contains('.') && !id.eq_ignore_ascii_case("application"))
        .map(str::to_owned)
        .collect();
    ids.dedup();
    ids
}

/// The sum of the second column of `flatpak remote-ls --updates
/// --columns=application,download-size`; `None` if no line has a size.
pub fn flatpak_download_size(output: &str) -> Option<u64> {
    let sizes: Vec<u64> = output
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter_map(|(_, size)| crate::transfer::parse_size(size))
        .collect();
    (!sizes.is_empty()).then(|| sizes.iter().sum())
}

/// Parses `rpm -q --queryformat '%{NAME}\n' <pkgs…>` and returns which of
/// `wanted` are installed.
pub fn parse_rpm_installed<'a>(output: &str, wanted: &[&'a str]) -> Vec<&'a str> {
    wanted.iter().copied().filter(|name| output.lines().any(|l| l.trim() == *name)).collect()
}

/// A recipe declared in a justfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JustRecipe {
    pub name: String,
    /// The `# comment` directly above the recipe, if any.
    pub doc: Option<String>,
}

/// Extracts recipe names and doc comments from a justfile.
pub fn parse_just_recipes(source: &str) -> Vec<JustRecipe> {
    let mut recipes = Vec::new();
    let mut doc: Option<String> = None;

    for line in source.lines() {
        if line.trim().is_empty() {
            doc = None;
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            // Recipe body.
            doc = None;
            continue;
        }
        if let Some(comment) = line.strip_prefix('#') {
            if !comment.starts_with('!') {
                doc = Some(comment.trim().to_owned());
            }
            continue;
        }
        if line.starts_with('[') {
            // Attribute such as `[group('koon')]`; keep the doc comment.
            continue;
        }
        let head = line.trim_start_matches('@');
        if head.starts_with("alias ")
            || head.starts_with("set ")
            || head.starts_with("import ")
            || head.starts_with("mod ")
            || head.starts_with("export ")
            || head.contains(":=")
        {
            doc = None;
            continue;
        }
        if let Some((signature, _deps)) = head.split_once(':') {
            let name = signature.split_whitespace().next().unwrap_or("");
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                recipes.push(JustRecipe { name: name.to_owned(), doc: doc.take().filter(|d| !d.is_empty()) });
            }
        }
        doc = None;
    }
    recipes
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS_BOOTED_ONLY: &str = "\
State: idle
AutomaticUpdates: disabled
Deployments:
● ostree-image-signed:docker://ghcr.io/koon-os/koon:stable
                   Digest: sha256:6f1c0a8e9b
                  Version: 42.20261201.0 (2026-12-01T04:12:55Z)
";

    const STATUS_STAGED: &str = "\
State: idle
AutomaticUpdates: stage; rpm-ostreed-automatic.timer: last run 3h ago
Deployments:
  ostree-image-signed:docker://ghcr.io/koon-os/koon:stable
                   Digest: sha256:aaaa
                  Version: 42.20261203.0 (2026-12-03T04:00:00Z)
                     Diff: 14 upgraded, 2 added
          LayeredPackages: gamemode mangohud
                   Staged: yes

● ostree-image-signed:docker://ghcr.io/koon-os/koon:stable
                   Digest: sha256:bbbb
                  Version: 42.20261201.0 (2026-12-01T04:12:55Z)
          LayeredPackages: gamemode mangohud

  ostree-image-signed:docker://ghcr.io/koon-os/koon:stable
                   Digest: sha256:cccc
                  Version: 42.20261120.0 (2026-11-20T04:00:00Z)
                   Pinned: yes
";

    const STATUS_LEGACY: &str = "\
State: idle
Deployments:
* fedora:fedora/41/x86_64/silverblue
                Version: 41.20250105.0 (2025-01-05T00:43:20Z)
             BaseCommit: 1d1e2f
               Commit: 1d1e2f
";

    #[test]
    fn text_booted_only() {
        let s = parse_rpm_ostree_status(STATUS_BOOTED_ONLY).unwrap();
        assert_eq!(s.state.as_deref(), Some("idle"));
        assert_eq!(s.deployments.len(), 1);
        let booted = s.booted().unwrap();
        assert_eq!(booted.origin, "ostree-image-signed:docker://ghcr.io/koon-os/koon:stable");
        assert_eq!(booted.version.as_deref(), Some("42.20261201.0"));
        assert!(!s.reboot_required());
    }

    #[test]
    fn text_staged_with_rollback_and_pin() {
        let s = parse_rpm_ostree_status(STATUS_STAGED).unwrap();
        assert_eq!(s.deployments.len(), 3);
        let staged = s.staged().unwrap();
        assert_eq!(staged.version.as_deref(), Some("42.20261203.0"));
        assert!(!staged.booted);
        assert_eq!(staged.layered_packages, ["gamemode", "mangohud"]);
        assert_eq!(s.booted().unwrap().version.as_deref(), Some("42.20261201.0"));
        assert!(s.deployments[2].pinned);
        assert!(s.reboot_required());
    }

    #[test]
    fn text_legacy_asterisk_marker() {
        let s = parse_rpm_ostree_status(STATUS_LEGACY).unwrap();
        assert_eq!(s.deployments.len(), 1);
        assert!(s.deployments[0].booted);
        assert_eq!(s.deployments[0].origin, "fedora:fedora/41/x86_64/silverblue");
        assert_eq!(s.deployments[0].version.as_deref(), Some("41.20250105.0"));
    }

    #[test]
    fn text_rejects_garbage() {
        assert!(parse_rpm_ostree_status("error: Couldn't connect to rpm-ostreed").is_err());
    }

    #[test]
    fn json_status() {
        let json = r#"{
          "deployments": [
            { "id": "koon-aaaa.0", "booted": false, "staged": true, "pinned": false,
              "version": "42.20261203.0",
              "container-image-reference": "ostree-image-signed:docker://ghcr.io/koon-os/koon:stable",
              "requested-packages": ["gamemode"] },
            { "id": "koon-bbbb.0", "booted": true, "staged": false, "pinned": false,
              "version": "42.20261201.0",
              "container-image-reference": "ostree-image-signed:docker://ghcr.io/koon-os/koon:stable",
              "requested-packages": ["gamemode"] },
            { "id": "fedora-cccc.0", "booted": false, "pinned": true,
              "origin": "fedora:fedora/42/x86_64/silverblue", "version": "" }
          ],
          "transaction": null,
          "cached-update": null
        }"#;
        let s = parse_rpm_ostree_status_json(json).unwrap();
        assert_eq!(s.state.as_deref(), Some("idle"));
        assert_eq!(s.deployments.len(), 3);
        assert!(s.reboot_required());
        assert_eq!(s.staged().unwrap().layered_packages, ["gamemode"]);
        assert_eq!(s.booted().unwrap().version.as_deref(), Some("42.20261201.0"));
        assert_eq!(s.deployments[2].origin, "fedora:fedora/42/x86_64/silverblue");
        assert_eq!(s.deployments[2].version, None);
        assert!(s.deployments[2].pinned);

        let busy =
            parse_rpm_ostree_status_json(r#"{"deployments": [], "transaction": ["upgrade", "/org/x"]}"#)
                .unwrap();
        assert_eq!(busy.state.as_deref(), Some("busy"));
        assert!(parse_rpm_ostree_status_json("not json").is_err());
    }

    #[test]
    fn json_overrides_count_as_layering() {
        let json = r#"{"deployments": [{"booted": true,
            "requested-local-packages": ["tool-1.0.rpm"], "requested-base-removals": ["firefox"]}]}"#;
        let s = parse_rpm_ostree_status_json(json).unwrap();
        assert_eq!(s.deployments[0].layered_packages, ["tool-1.0.rpm", "firefox"]);
    }

    #[test]
    fn upgrade_check() {
        let available = "\
1 metadata, 0 content objects fetched; 592 B transferred in 1 seconds; 0 bytes content written
AvailableUpdate:
        Version: 42.20261203.0 (2026-12-03T04:00:00Z)
         Digest: sha256:aaaa
";
        assert_eq!(parse_upgrade_check(available), Some(true));
        assert_eq!(
            upgrade_fingerprint(available).as_deref(),
            Some("Version: 42.20261203.0 (2026-12-03T04:00:00Z) Digest: sha256:aaaa")
        );
        assert_eq!(upgrade_fingerprint("No updates available.\n"), None);
        assert_eq!(parse_upgrade_check("Pulling manifest...\nNo updates available.\n"), Some(false));
        assert_eq!(parse_upgrade_check("error: something"), None);
    }

    #[test]
    fn flatpak_updates() {
        let out = "org.mozilla.firefox\norg.freedesktop.Platform.GL.default\n\ncom.valvesoftware.Steam\n";
        assert_eq!(
            parse_flatpak_updates(out),
            ["org.mozilla.firefox", "org.freedesktop.Platform.GL.default", "com.valvesoftware.Steam"]
        );
        assert_eq!(
            parse_flatpak_updates("Application ID\norg.gnome.Calculator\tstable\n"),
            ["org.gnome.Calculator"]
        );
        assert!(parse_flatpak_updates("").is_empty());
    }

    #[test]
    fn rpm_installed() {
        let out = "gamemode\npackage mangohud is not installed\n";
        assert_eq!(parse_rpm_installed(out, &["gamemode", "mangohud"]), ["gamemode"]);
        assert!(parse_rpm_installed("", &["gamemode"]).is_empty());
    }

    #[test]
    fn just_recipes() {
        let src = "\
# vim: set ft=make :
set allow-duplicate-recipes := true
import \"/usr/share/ublue-os/just/00-default.just\"

alias gaming := setup-gaming

# Install and configure the Kōon gaming stack
[group('koon')]
setup-gaming:
    #!/usr/bin/bash
    echo \"Setting up gaming\"

# Enable proprietary codecs (RPM Fusion + ffmpeg-full)
[group('koon')]
@setup-codecs ACTION=\"\":
    echo codecs

_private-helper arg: setup-gaming
    echo helper

undocumented:
    true
";
        let recipes = parse_just_recipes(src);
        let names: Vec<_> = recipes.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["setup-gaming", "setup-codecs", "_private-helper", "undocumented"]);
        assert_eq!(recipes[0].doc.as_deref(), Some("Install and configure the Kōon gaming stack"));
        assert_eq!(recipes[1].doc.as_deref(), Some("Enable proprietary codecs (RPM Fusion + ffmpeg-full)"));
        assert_eq!(recipes[3].doc, None);
    }

    #[test]
    fn flatpak_sizes() {
        let out = "org.gnome.Platform\t352.4\u{a0}MB\ncom.valvesoftware.Steam\t12.0\u{a0}MB\n";
        assert_eq!(flatpak_download_size(out), Some(364_400_000));
        assert_eq!(parse_flatpak_updates(out), ["org.gnome.Platform", "com.valvesoftware.Steam"]);
        assert_eq!(flatpak_download_size("org.a.B\n"), None);
    }
}
