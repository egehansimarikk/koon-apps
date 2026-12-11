//! GitHub Releases as a source of applications: the newest release of a
//! repository, the Linux package inside it, and update checks for installs
//! whose `manifest.json` names a repository.
//!
//! Only `https://api.github.com/repos/<owner>/<repo>/releases/latest` is asked,
//! and only release assets hosted on GitHub are downloaded, both with `curl`
//! restricted to HTTPS. No identifier is sent.
//!
//! Errors the UI translates are plain codes: `no_release`, `no_asset`,
//! `download_failed`, `bad_name`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::archive::{self, Installed, Manifest, Origin};

/// One of Kōon's own apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    pub name: &'static str,
    pub repo: &'static str,
    /// What `--install-pick` and the Welcome app call it.
    pub id: &'static str,
    /// A `koon-i18n` key.
    pub description: &'static str,
    /// An `Icons.named` name.
    pub icon: &'static str,
}

/// Kōon Picks. Kōon DSP replaces EasyEffects and JamesDSP.
pub const CURATED: [Pick; 3] = [
    Pick {
        name: "Kōon DSP",
        repo: "egehansimarikk/koondsp",
        id: "koondsp",
        description: "hub.curated.koondsp",
        icon: "headphones",
    },
    Pick {
        name: "Neiro",
        repo: "egehansimarikk/Neiro",
        id: "neiro",
        description: "hub.curated.neiro",
        icon: "apps",
    },
    Pick {
        name: "Nocturne",
        repo: "egehansimarikk/Nocturne",
        id: "nocturne",
        description: "hub.curated.nocturne",
        icon: "apps",
    },
];

pub fn pick(id: &str) -> Option<&'static Pick> {
    CURATED.iter().find(|p| p.id == id)
}

/// The installed app that came from `pick`'s repository.
pub fn installed_pick<'a>(apps: &'a [Installed], pick: &Pick) -> Option<&'a Installed> {
    apps.iter().find(|a| a.manifest.as_ref().is_some_and(|m| m.repo.eq_ignore_ascii_case(pick.repo)))
}

/// `koon-hub --install-pick ID`: installs or updates one of Kōon Picks
/// without a window and says what happened.
pub async fn install_pick(id: &str) -> Result<String, String> {
    let pick = pick(id).ok_or_else(|| format!("unknown app `{id}`"))?;
    let release = latest(pick.repo).await?;
    let apps = archive::list().await;
    if let Some(app) = installed_pick(&apps, pick) {
        let manifest = app.manifest.as_ref().ok_or("no_release")?;
        return match update_for(manifest, &release) {
            Some(update) => {
                let app = apply_update(app.slug.clone(), update).await?;
                Ok(format!("{} updated to {}", app.name, release.tag))
            }
            None => Ok(format!("{} {} is installed", app.name, manifest.version)),
        };
    }
    let app = install_release(pick.repo.into(), pick.name.into(), release.clone()).await?;
    Ok(format!("{} {} installed as ~/.local/bin/{}", app.name, release.tag, app.slug))
}

const API_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);
const MAX_API_BYTES: u64 = 4 << 20;
const MAX_DOWNLOAD_BYTES: u64 = 2 << 30;
/// Hosts a release asset may be downloaded from (redirects go to GitHub's CDN).
const ASSET_PREFIXES: [&str; 2] = ["https://github.com/", "https://objects.githubusercontent.com/"];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Asset {
    pub name: String,
    #[serde(rename = "browser_download_url")]
    pub url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Release {
    #[serde(rename = "tag_name")]
    pub tag: String,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

/// A newer release waiting to be installed over an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    pub asset: Asset,
}

/// `owner/repo` with only the characters GitHub allows.
pub fn valid_repo(repo: &str) -> bool {
    let ok = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    repo.split_once('/').is_some_and(|(owner, name)| ok(owner) && ok(name))
}

pub fn parse_release(json: &str) -> Result<Release, String> {
    serde_json::from_str(json).map_err(|_| "no_release".to_owned())
}

/// `*` matches any run of characters; case-insensitive.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) =
        (pattern.to_lowercase().chars().collect(), text.to_lowercase().chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

const ARCHES: [(&str, &[&str]); 2] =
    [("x86_64", &["x86_64", "x86-64", "amd64", "x64"]), ("aarch64", &["aarch64", "arm64"])];
/// Name tokens of assets that are not a Linux build for this CPU, or are not a package.
const FOREIGN: [&str; 22] = [
    "windows", "win", "win32", "win64", "mac", "macos", "darwin", "osx", "armv7l", "armhf", "armv7", "i386",
    "i686", "android", "ios", "source", "src", "sig", "sha256", "sha512", "zsync", "pkg",
];

fn tokens(name: &str) -> Vec<String> {
    name.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).map(str::to_owned).collect()
}

/// Whether an asset name is for this machine's CPU, `Some(true)` when it says so.
fn arch_match(name: &str, arch: &str) -> Option<bool> {
    let lower = name.to_lowercase();
    let mine = ARCHES.iter().find(|(a, _)| *a == arch).map_or(&[][..], |(_, t)| t);
    if mine.iter().any(|t| lower.contains(t)) {
        return Some(true);
    }
    ARCHES
        .iter()
        .filter(|(a, _)| *a != arch)
        .any(|(_, t)| t.iter().any(|t| lower.contains(t)))
        .then_some(false)
}

/// The installable asset to take from `assets`: one `archive` can unpack, for
/// this CPU, matching `pattern` when it is set; an AppImage before a tarball.
pub fn pick_asset<'a>(assets: &'a [Asset], pattern: &str, arch: &str) -> Option<&'a Asset> {
    let pattern = pattern.trim();
    assets
        .iter()
        .filter(|a| archive::is_supported(Path::new(&a.name)) && !a.name.contains('/'))
        .filter(|a| ASSET_PREFIXES.iter().any(|p| a.url.starts_with(p)))
        .filter(|a| pattern.is_empty() || pattern == "*" || glob_match(pattern, &a.name))
        .filter(|a| {
            !tokens(&a.name).iter().any(|t| FOREIGN.contains(&t.as_str()))
                && arch_match(&a.name, arch) != Some(false)
        })
        .max_by_key(|a| {
            let lower = a.name.to_lowercase();
            (arch_match(&a.name, arch) == Some(true), lower.ends_with(".appimage"), lower.contains("linux"))
        })
}

/// The asset to take from `release` for this machine.
pub fn pick_for_host<'a>(release: &'a Release, pattern: &str) -> Option<&'a Asset> {
    pick_asset(&release.assets, pattern, std::env::consts::ARCH)
}

/// The asset name with the release's version replaced by `*`, so the next
/// release of the same app matches too.
pub fn pattern_for(asset: &str, tag: &str) -> String {
    let version = tag.trim_start_matches(['v', 'V']);
    if version.is_empty() { asset.to_owned() } else { asset.replace(version, "*") }
}

fn version_parts(version: &str) -> Option<Vec<u64>> {
    let core = version.trim().trim_start_matches(['v', 'V']);
    let core = core.split(['-', '+']).next()?;
    core.split('.').map(|p| p.parse().ok()).collect()
}

/// `true` if `latest` should replace `installed`. Compares dotted numbers when
/// both parse, else any difference counts. An unknown installed version
/// always counts.
pub fn is_newer(installed: &str, latest: &str) -> bool {
    if latest.trim().is_empty() {
        return false;
    }
    if installed.trim().is_empty() {
        return true;
    }
    match (version_parts(installed), version_parts(latest)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            b > a
        }
        _ => installed.trim() != latest.trim(),
    }
}

async fn curl(args: &[&str], timeout: Duration) -> Result<Vec<u8>, String> {
    koon_sys::run_bytes("curl", args, timeout + Duration::from_secs(5)).await.map_err(|e| e.to_string())
}

/// The newest release of `repo` (`owner/repo`).
pub async fn latest(repo: &str) -> Result<Release, String> {
    if !valid_repo(repo) {
        return Err("bad_name".into());
    }
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let (max, secs) = (MAX_API_BYTES.to_string(), API_TIMEOUT.as_secs().to_string());
    let args = [
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-filesize",
        &max,
        "--max-time",
        &secs,
        "--header",
        "Accept: application/vnd.github+json",
        "--",
        &url,
    ];
    let body = curl(&args, API_TIMEOUT).await?;
    parse_release(&String::from_utf8_lossy(&body))
}

/// Looks for a newer release of every checkable app. Apps whose request
/// failed are left out; `Err` only when nothing could be asked at all.
pub async fn check_updates(apps: Vec<Installed>) -> Result<HashMap<String, Update>, String> {
    let mut found = HashMap::new();
    let (mut asked, mut failed) = (0, 0);
    let mut cache: HashMap<String, Option<Release>> = HashMap::new();
    for app in apps {
        let Some(manifest) = app.manifest.filter(Manifest::checkable) else { continue };
        asked += 1;
        if !cache.contains_key(&manifest.repo) {
            let release =
                latest(&manifest.repo).await.inspect_err(|e| tracing::warn!("{}: {e}", manifest.repo));
            cache.insert(manifest.repo.clone(), release.ok());
        }
        let Some(release) = cache.get(&manifest.repo).and_then(Option::as_ref) else {
            failed += 1;
            continue;
        };
        if let Some(update) = update_for(&manifest, release) {
            found.insert(app.slug, update);
        }
    }
    if asked > 0 && failed == asked { Err("download_failed".into()) } else { Ok(found) }
}

/// The update `release` offers to the app of `manifest`, if any.
pub fn update_for(manifest: &Manifest, release: &Release) -> Option<Update> {
    if !is_newer(&manifest.version, &release.tag) {
        return None;
    }
    let asset = pick_for_host(release, &manifest.asset_pattern)?;
    Some(Update { version: release.tag.clone(), asset: asset.clone() })
}

/// Downloads `asset` into a fresh private folder and returns the file.
/// The caller removes the folder (the file's parent) when done.
pub async fn download(asset: Asset) -> Result<PathBuf, String> {
    if !ASSET_PREFIXES.iter().any(|p| asset.url.starts_with(p)) || asset.name.contains('/') {
        return Err("download_failed".into());
    }
    let dir = std::env::temp_dir().join(format!("koon-hub-dl-{}-{}", std::process::id(), nanos()));
    tokio::fs::create_dir(&dir).await.map_err(|e| e.to_string())?;
    let file = dir.join(&asset.name);
    let (max, secs) = (MAX_DOWNLOAD_BYTES.to_string(), DOWNLOAD_TIMEOUT.as_secs().to_string());
    let target = file.display().to_string();
    let args = [
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-filesize",
        &max,
        "--max-time",
        &secs,
        "--output",
        &target,
        "--",
        &asset.url,
    ];
    match curl(&args, DOWNLOAD_TIMEOUT).await {
        Ok(_) => Ok(file),
        Err(e) => {
            tracing::warn!("Download of {}: {e}", asset.url);
            let _ = tokio::fs::remove_dir_all(&dir).await;
            Err("download_failed".into())
        }
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

fn cleanup(file: &Path) {
    if let Some(dir) = file.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Downloads the right asset of `release` and installs it as `name`.
pub async fn install_release(repo: String, name: String, release: Release) -> Result<Installed, String> {
    let asset = pick_for_host(&release, "").ok_or("no_asset")?.clone();
    let origin = Origin {
        source_type: "github".into(),
        repo,
        asset_pattern: pattern_for(&asset.name, &release.tag),
        version: release.tag.clone(),
    };
    let file = download(asset).await?;
    let result = archive::install(file.clone(), name, Some(origin)).await;
    cleanup(&file);
    result
}

/// Downloads `update` and installs it over `slug`.
pub async fn apply_update(slug: String, update: Update) -> Result<Installed, String> {
    let file = download(update.asset).await?;
    let result = archive::update(slug, file.clone(), update.version).await;
    cleanup(&file);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            url: format!("https://github.com/o/r/releases/download/v1/{name}"),
            size: 1,
        }
    }

    #[test]
    fn repos() {
        assert!(valid_repo("egehansimarikk/Nocturne") && valid_repo("a.b/c_d-e"));
        for bad in ["", "x", "a/b/c", "../x", "a/..", "a b/c", "a/b?x=1", "/b", "a/"] {
            assert!(!valid_repo(bad), "{bad}");
        }
    }

    #[test]
    fn globs() {
        assert!(glob_match("Cool-*.AppImage", "cool-1.2.3-x86_64.appimage"));
        assert!(glob_match("*", "anything") && glob_match("a*b*c", "aXbYc"));
        assert!(!glob_match("Cool-*.AppImage", "Cool-1.2.tar.gz"));
        assert!(!glob_match("abc", "abcd"));
    }

    #[test]
    fn versions() {
        assert!(is_newer("v1.0.0", "v1.0.1") && is_newer("1.9", "v1.10") && is_newer("1.0", "1.0.1"));
        assert!(!is_newer("v1.0.1", "v1.0.1") && !is_newer("1.2", "1.1.9") && !is_newer("1.0", "1.0.0"));
        assert!(is_newer("", "v1") && !is_newer("v1", ""));
        assert!(is_newer("nightly-a", "nightly-b") && !is_newer("nightly-a", "nightly-a"));
        assert!(!is_newer("1.0.0-rc1", "1.0.0"), "pre-release suffixes are ignored");
    }

    #[test]
    fn picks_the_linux_package_for_this_cpu() {
        let assets = [
            asset("App-1.0-windows-x64.tar.gz"),
            asset("App-1.0-linux-aarch64.tar.gz"),
            asset("App-1.0-linux-x86_64.tar.gz"),
            asset("App-1.0-x86_64.AppImage"),
            asset("App-1.0-x86_64.AppImage.zsync"),
            asset("App-1.0.tar.gz.sha256"),
            asset("Source.tar.gz"),
        ];
        assert_eq!(pick_asset(&assets, "", "x86_64").unwrap().name, "App-1.0-x86_64.AppImage");
        assert_eq!(pick_asset(&assets, "*.tar.gz", "x86_64").unwrap().name, "App-1.0-linux-x86_64.tar.gz");
        assert_eq!(pick_asset(&assets, "", "aarch64").unwrap().name, "App-1.0-linux-aarch64.tar.gz");
        assert!(pick_asset(&assets, "nope*", "x86_64").is_none());
        let mut foreign = asset("App.tar.gz");
        foreign.url = "https://evil.example/App.tar.gz".into();
        assert!(pick_asset(&[foreign], "", "x86_64").is_none());
    }

    #[test]
    fn real_koon_releases() {
        let neiro = [
            "neiro-0.1.4-1-x86_64.pkg.tar.zst",
            "neiro-0.1.4-1.x86_64.rpm",
            "neiro-0.1.4-x86_64.tar.gz",
            "neiro_0.1.4_amd64.deb",
            "SHA256SUMS",
        ];
        let assets: Vec<Asset> = neiro.into_iter().map(asset).collect();
        assert_eq!(pick_asset(&assets, "", "x86_64").unwrap().name, "neiro-0.1.4-x86_64.tar.gz");
        let nocturne = [
            "nocturne-deezer-0.2.6-1.x86_64.rpm",
            "nocturne-linux-x86_64.tar.gz",
            "Nocturne-Setup-v0.2.6-win64.exe",
        ];
        let assets: Vec<Asset> = nocturne.into_iter().map(asset).collect();
        assert_eq!(pick_asset(&assets, "", "x86_64").unwrap().name, "nocturne-linux-x86_64.tar.gz");
    }

    #[test]
    fn pattern_follows_the_version() {
        assert_eq!(
            pattern_for("Nocturne-1.2.0-linux-x86_64.tar.gz", "v1.2.0"),
            "Nocturne-*-linux-x86_64.tar.gz"
        );
        let next = asset("Nocturne-1.3.0-linux-x86_64.tar.gz");
        assert!(glob_match("Nocturne-*-linux-x86_64.tar.gz", &next.name));
    }

    #[test]
    fn parses_a_release() {
        let json = r#"{"tag_name":"v0.3.1","name":"x","assets":[{"name":"a.AppImage","size":5,
            "browser_download_url":"https://github.com/o/r/releases/download/v0.3.1/a.AppImage","id":1}],"draft":false}"#;
        let release = parse_release(json).unwrap();
        assert_eq!(release.tag, "v0.3.1");
        assert_eq!(release.assets[0].name, "a.AppImage");
        assert_eq!(parse_release("{\"message\":\"Not Found\"}").unwrap_err(), "no_release");

        let manifest = Manifest {
            slug: "a".into(),
            name: "A".into(),
            version: "v0.3.0".into(),
            source_type: "github".into(),
            repo: "o/r".into(),
            asset_pattern: String::new(),
            installed_at: 0,
        };
        let update = update_for(&manifest, &release).unwrap();
        assert_eq!((update.version.as_str(), update.asset.name.as_str()), ("v0.3.1", "a.AppImage"));
        assert!(update_for(&Manifest { version: "v0.3.1".into(), ..manifest }, &release).is_none());
    }
}
