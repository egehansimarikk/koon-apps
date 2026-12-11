//! Release manifest for the Kōon apps.
//!
//! The single source of truth for what ships: the seven binaries, their
//! desktop entries and icons, the autostart entries and the release tarball
//! layout.
//! Tests check `assets/`, the `Makefile`, the workspace and the release
//! workflow against it, and `make dist-check` compares the built tarball
//! with [`tarball_entries`] (printed by this crate's binary).
//!
//! `koon-browser` is released on its own (tags `browser-v*`, its own tarball):
//! [`browser_tarball_entries`] lists that archive (`koon-dist --browser`).

use std::collections::BTreeMap;

/// One shipped application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct App {
    /// Binary / package name.
    pub binary: &'static str,
    /// Desktop file id and Wayland `app_id` (`org.koon.X`).
    pub app_id: &'static str,
    /// Hidden from menus (hotkey-driven utilities).
    pub no_display: bool,
}

pub const APPS: [App; 7] = [
    App { binary: "koon-hub", app_id: "org.koon.Hub", no_display: false },
    App { binary: "koon-welcome", app_id: "org.koon.Welcome", no_display: false },
    App { binary: "koon-perf", app_id: "org.koon.Perf", no_display: false },
    App { binary: "koon-audio", app_id: "org.koon.Audio", no_display: false },
    App { binary: "koon-capture", app_id: "org.koon.Capture", no_display: false },
    App { binary: "koon-clip", app_id: "org.koon.Clip", no_display: true },
    App { binary: "koon-wall", app_id: "org.koon.Wall", no_display: false },
];

/// Login-time background services: (desktop file stem, command line).
pub const AUTOSTART: [(&str, &str); 5] = [
    ("org.koon.Clip.Daemon", "koon-clip --daemon"),
    ("org.koon.Hub.Background", "koon-hub --background"),
    ("org.koon.Hub.Watch", "koon-hub --watch-errors"),
    ("org.koon.Wall.Restore", "koon-wall --restore"),
    // Opens the window only while "Show on startup" is on.
    ("org.koon.Welcome", "koon-welcome --autostart"),
];

/// Top-level directory (and file stem) of the release archive.
pub const DIST_NAME: &str = "koon-apps-linux-x86_64";

/// Where scalable icons go, under `share/` in a prefix and the tarball.
pub const ICON_DIR: &str = "share/icons/hicolor/scalable/apps";

/// Every file in the release tarball, as `tar -t` lists it, sorted.
pub fn tarball_entries() -> Vec<String> {
    let mut entries: Vec<String> = APPS
        .iter()
        .map(|a| format!("{DIST_NAME}/bin/{}", a.binary))
        .chain(APPS.iter().map(|a| format!("{DIST_NAME}/share/applications/{}.desktop", a.app_id)))
        .chain(APPS.iter().map(|a| format!("{DIST_NAME}/{ICON_DIR}/{}.svg", a.app_id)))
        .chain(AUTOSTART.iter().map(|(id, _)| format!("{DIST_NAME}/etc/xdg/autostart/{id}.desktop")))
        .chain(["LICENSE", "install.sh"].map(|f| format!("{DIST_NAME}/{f}")))
        .collect();
    entries.sort();
    entries
}

/// Top-level directory (and file stem) of the koon-browser release archive.
pub const BROWSER_DIST_NAME: &str = "koon-browser-linux-x86_64";

/// The browser's desktop file id, Wayland `app_id` and icon name.
pub const BROWSER_APP_ID: &str = "org.koon.Browser";

/// Chromium UI languages shipped (`locales/<name>.pak`). Chromium falls back
/// to `en-US` for the others.
pub const BROWSER_LOCALES: [&str; 8] = ["de", "en-US", "es", "es-419", "fr", "ja", "ru", "tr"];

/// The browser's CEF runtime files in `usr/lib/koon-browser/`, besides the
/// binary and `locales/`.
pub const BROWSER_RUNTIME: [&str; 9] = [
    "chrome_100_percent.pak",
    "chrome_200_percent.pak",
    "icudtl.dat",
    "libcef.so",
    "libvk_swiftshader.so",
    "libvulkan.so.1",
    "resources.pak",
    "v8_context_snapshot.bin",
    "vk_swiftshader_icd.json",
];

/// Every file in the koon-browser tarball, as `tar -t` lists it, sorted. The
/// archive mirrors `/`: koon-os copies `usr/` as it is.
pub fn browser_tarball_entries() -> Vec<String> {
    let lib = "usr/lib/koon-browser";
    let mut entries: Vec<String> = [
        "usr/bin/koon-browser".to_owned(),
        format!("{lib}/koon-browser"),
        format!("{lib}/policies/managed/koon.json"),
        format!("{lib}/policies/recommended/koon.json"),
        format!("usr/share/applications/{BROWSER_APP_ID}.desktop"),
        format!("usr/share/icons/hicolor/scalable/apps/{BROWSER_APP_ID}.svg"),
        "usr/share/licenses/koon-browser/CREDITS.html".to_owned(),
        "usr/share/licenses/koon-browser/LICENSE".to_owned(),
        "usr/share/licenses/koon-browser/LICENSE.cef".to_owned(),
    ]
    .into_iter()
    .chain(BROWSER_RUNTIME.iter().map(|f| format!("{lib}/{f}")))
    .chain(BROWSER_LOCALES.iter().map(|l| format!("{lib}/locales/{l}.pak")))
    .map(|f| format!("{BROWSER_DIST_NAME}/{f}"))
    .collect();
    entries.sort();
    entries
}

/// Groups of a desktop entry file: group name → (key → value).
pub type DesktopFile = BTreeMap<String, BTreeMap<String, String>>;

/// Parses the freedesktop key-file format (enough for validation).
pub fn parse_desktop(src: &str) -> Result<DesktopFile, String> {
    let mut groups = DesktopFile::new();
    let mut current: Option<String> = None;
    for (n, raw) in src.lines().enumerate() {
        let line = raw.trim_end();
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if groups.insert(name.to_owned(), BTreeMap::new()).is_some() {
                return Err(format!("line {}: duplicate group [{name}]", n + 1));
            }
            current = Some(name.to_owned());
            continue;
        }
        let group = current.as_ref().ok_or_else(|| format!("line {}: key outside a group", n + 1))?;
        let (key, value) =
            line.split_once('=').ok_or_else(|| format!("line {}: expected key=value", n + 1))?;
        let entries = groups.get_mut(group).expect("group inserted above");
        if entries.insert(key.trim().to_owned(), value.trim().to_owned()).is_some() {
            return Err(format!("line {}: duplicate key {key}", n + 1));
        }
    }
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn read(rel: &str) -> String {
        std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    fn stems(dir: &str) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(root().join(dir))
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "desktop"))
            .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn entry(rel: &str) -> BTreeMap<String, String> {
        let file = parse_desktop(&read(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
        file.get("Desktop Entry").cloned().unwrap_or_else(|| panic!("{rel}: no [Desktop Entry] group"))
    }

    fn exec_binary(exec: &str) -> &str {
        exec.split_whitespace().next().unwrap_or_default()
    }

    #[test]
    fn parser_handles_groups_and_errors() {
        let f = parse_desktop("# c\n[Desktop Entry]\nName=A=B\n\n[Desktop Action x]\nExec=y\n").unwrap();
        assert_eq!(f["Desktop Entry"]["Name"], "A=B");
        assert_eq!(f["Desktop Action x"]["Exec"], "y");
        assert!(parse_desktop("Name=x").is_err());
        assert!(parse_desktop("[A]\nnovalue").is_err());
        assert!(parse_desktop("[A]\nk=1\nk=2").is_err());
        assert!(parse_desktop("[A]\n[A]").is_err());
    }

    #[test]
    fn every_app_has_a_valid_desktop_entry() {
        let mut expected: Vec<String> = APPS.iter().map(|a| a.app_id.to_owned()).collect();
        expected.sort();
        assert_eq!(stems("assets/desktop"), expected, "assets/desktop must match APPS exactly");

        for app in APPS {
            let rel = format!("assets/desktop/{}.desktop", app.app_id);
            let e = entry(&rel);
            for key in ["Type", "Name", "Comment", "Exec", "Icon", "Categories", "StartupWMClass"] {
                assert!(e.get(key).is_some_and(|v| !v.is_empty()), "{rel}: missing {key}");
            }
            assert_eq!(e["Type"], "Application", "{rel}");
            assert_eq!(exec_binary(&e["Exec"]), app.binary, "{rel}: Exec");
            assert_eq!(e.get("TryExec").map(String::as_str), Some(app.binary), "{rel}: TryExec");
            assert_eq!(e["StartupWMClass"], app.app_id, "{rel}: StartupWMClass must equal the app_id");
            assert_eq!(e["Icon"], app.app_id, "{rel}: Icon must be the app's own");
            assert!(e["Categories"].ends_with(';'), "{rel}: Categories must end with ';'");
            assert!(e.get("Keywords").is_none_or(|k| k.ends_with(';')), "{rel}: Keywords must end with ';'");
            assert_eq!(e.get("Terminal").map(String::as_str), Some("false"), "{rel}");
            let hidden = e.get("NoDisplay").map(String::as_str) == Some("true");
            assert_eq!(hidden, app.no_display, "{rel}: NoDisplay");
        }
    }

    #[test]
    fn desktop_actions_are_declared_and_defined() {
        for app in APPS {
            let rel = format!("assets/desktop/{}.desktop", app.app_id);
            let file = parse_desktop(&read(&rel)).unwrap();
            let declared: Vec<&str> = file["Desktop Entry"]
                .get("Actions")
                .map(|a| a.split(';').filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            for action in &declared {
                let group = file
                    .get(&format!("Desktop Action {action}"))
                    .unwrap_or_else(|| panic!("{rel}: action {action} has no group"));
                assert!(group.contains_key("Name"), "{rel}: action {action} needs Name");
                assert_eq!(exec_binary(&group["Exec"]), app.binary, "{rel}: action {action} Exec");
            }
            let groups = file.keys().filter(|g| g.starts_with("Desktop Action ")).count();
            assert_eq!(groups, declared.len(), "{rel}: undeclared action groups");
        }
    }

    #[test]
    fn autostart_entries_run_hidden_services() {
        let mut expected: Vec<String> = AUTOSTART.iter().map(|(id, _)| (*id).to_owned()).collect();
        expected.sort();
        assert_eq!(stems("assets/autostart"), expected);
        for (id, command) in AUTOSTART {
            let rel = format!("assets/autostart/{id}.desktop");
            let e = entry(&rel);
            assert_eq!(e["Exec"], command, "{rel}");
            assert_eq!(e.get("NoDisplay").map(String::as_str), Some("true"), "{rel}: must be NoDisplay");
            let app = APPS.iter().find(|a| a.binary == exec_binary(command));
            let app = app.unwrap_or_else(|| panic!("{rel}: unknown binary"));
            assert_eq!(e["Icon"], app.app_id, "{rel}: Icon");
        }
    }

    #[test]
    fn every_app_has_a_scalable_icon_in_the_koon_palette() {
        let suite = APPS.iter().map(|a| format!("assets/icons/hicolor/scalable/apps/{}.svg", a.app_id));
        let browser = format!("apps/koon-browser/assets/{BROWSER_APP_ID}.svg");
        for rel in suite.chain([browser]) {
            let svg = read(&rel);
            assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""), "{rel}: not an SVG");
            assert!(svg.contains("viewBox=\"0 0 128 128\""), "{rel}: viewBox");
            for color in ["#0b0e17", "#38bdf8"] {
                assert!(svg.contains(color), "{rel}: missing {color}");
            }
            // Icons must render on their own.
            for external in ["<image", "<text", "href=\"http", "<script"] {
                assert!(!svg.contains(external), "{rel}: {external}");
            }
        }
        let files = std::fs::read_dir(root().join("assets/icons/hicolor/scalable/apps")).unwrap().count();
        assert_eq!(files, APPS.len(), "one icon per app, no strays");
    }

    #[test]
    fn makefile_ships_the_manifest() {
        let makefile = read("Makefile");
        let bins: Vec<&str> = makefile
            .lines()
            .find_map(|l| l.strip_prefix("BINS :="))
            .expect("Makefile defines BINS :=")
            .split_whitespace()
            .collect();
        let manifest: Vec<&str> = APPS.iter().map(|a| a.binary).collect();
        assert_eq!(bins, manifest);
        assert!(makefile.contains(&format!("DIST_NAME  := {DIST_NAME}")), "Makefile DIST_NAME");
        assert!(makefile.contains(&format!("ICON_DIR        := {ICON_DIR}")), "Makefile ICON_DIR");
        for target in ["build:", "dist:", "dist-check:", "install:", "uninstall:"] {
            assert!(makefile.lines().any(|l| l.starts_with(target)), "Makefile lacks {target}");
        }
    }

    #[test]
    fn every_app_is_a_workspace_member_with_matching_app_id() {
        let workspace = read("Cargo.toml");
        for app in APPS {
            assert!(
                workspace.contains(&format!("\"apps/{}\"", app.binary)),
                "{} not in workspace",
                app.binary
            );
            let main = read(&format!("apps/{}/src/main.rs", app.binary));
            // Iced apps set it in their window settings, Slint apps in `APP_ID`.
            assert!(
                main.contains(&format!("application_id: \"{}\"", app.app_id))
                    || main.contains(&format!("APP_ID: &str = \"{}\"", app.app_id)),
                "{}: window application_id must be {}",
                app.binary,
                app.app_id
            );
        }
    }

    #[test]
    fn tarball_layout() {
        let entries = tarball_entries();
        assert_eq!(entries.len(), APPS.len() * 3 + AUTOSTART.len() + 2);
        assert!(entries.contains(&format!("{DIST_NAME}/share/icons/hicolor/scalable/apps/org.koon.Hub.svg")));
        assert!(entries.contains(&format!("{DIST_NAME}/bin/koon-wall")));
        assert!(entries.contains(&format!("{DIST_NAME}/share/applications/org.koon.Clip.desktop")));
        assert!(entries.contains(&format!("{DIST_NAME}/etc/xdg/autostart/org.koon.Clip.Daemon.desktop")));
        assert!(entries.contains(&format!("{DIST_NAME}/install.sh")));
        assert!(entries.contains(&format!("{DIST_NAME}/LICENSE")));
        assert!(entries.windows(2).all(|w| w[0] < w[1]), "sorted and unique");
        assert!(root().join("assets/dist/install.sh").is_file());
        assert!(root().join("LICENSE").is_file());
    }

    #[test]
    fn release_workflow_builds_and_publishes() {
        let workflow = read(".github/workflows/release.yml");
        assert!(workflow.contains("'v*'"), "release.yml must trigger on v* tags");
        assert!(workflow.contains("cargo test --workspace"));
        assert!(workflow.contains("make dist"));
        assert!(workflow.contains("dist-check"));
        assert!(workflow.contains(&format!("{DIST_NAME}.tar.gz")));
        assert!(workflow.contains("body_path: .github/release-notes/${{ github.ref_name }}.md"));
    }

    #[test]
    fn browser_desktop_entry() {
        let rel = format!("apps/koon-browser/assets/{BROWSER_APP_ID}.desktop");
        let file = parse_desktop(&read(&rel)).unwrap();
        let e = &file["Desktop Entry"];
        for key in ["Type", "Name", "Comment", "Exec", "Icon", "Categories", "StartupWMClass", "MimeType"] {
            assert!(e.get(key).is_some_and(|v| !v.is_empty()), "{rel}: missing {key}");
        }
        assert_eq!(e["Exec"], "koon-browser %U");
        assert_eq!(e.get("TryExec").map(String::as_str), Some("koon-browser"));
        assert_eq!(e["StartupWMClass"], BROWSER_APP_ID);
        assert_eq!(e["Icon"], BROWSER_APP_ID);
        for key in ["Categories", "Keywords", "MimeType", "Actions"] {
            assert!(e[key].ends_with(';'), "{rel}: {key} must end with ';'");
        }
        assert_eq!(file["Desktop Action new-window"]["Exec"], "koon-browser --new-window");
        // Every translated language has a Name.
        for lang in ["de", "es", "fr", "ja", "ru", "tr"] {
            assert!(e.contains_key(&format!("Name[{lang}]")), "{rel}: Name[{lang}]");
        }
        assert!(root().join(format!("apps/koon-browser/assets/{BROWSER_APP_ID}.svg")).is_file());
    }

    #[test]
    fn browser_tarball_layout() {
        let entries = browser_tarball_entries();
        assert_eq!(entries.len(), 9 + BROWSER_RUNTIME.len() + BROWSER_LOCALES.len());
        assert!(entries.windows(2).all(|w| w[0] < w[1]), "sorted and unique");
        assert!(entries.iter().all(|e| e.starts_with(&format!("{BROWSER_DIST_NAME}/usr/"))));
        let makefile = read("Makefile");
        let locales: Vec<&str> = makefile
            .lines()
            .find_map(|l| l.strip_prefix("BROWSER_LOCALES :="))
            .expect("Makefile defines BROWSER_LOCALES :=")
            .split_whitespace()
            .collect();
        assert_eq!(locales, BROWSER_LOCALES);
        assert!(makefile.contains(&format!("BROWSER_DIST_NAME := {BROWSER_DIST_NAME}")));
        for policy in ["managed", "recommended"] {
            let json = read(&format!("apps/koon-browser/assets/policies/{policy}/koon.json"));
            assert!(json.trim_start().starts_with('{') && json.trim_end().ends_with('}'), "{policy} policy");
        }
    }

    #[test]
    fn release_notes_exist_for_this_version() {
        let notes = read(concat!(".github/release-notes/v", env!("CARGO_PKG_VERSION"), ".md"));
        assert!(!notes.trim().is_empty());
    }
}
