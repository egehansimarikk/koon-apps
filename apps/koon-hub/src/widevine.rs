//! Installs Google's Widevine CDM for Kōon Browser, on the user's request.
//!
//! Kōon OS ships no Widevine bytes. The hub reads the release list Mozilla
//! publishes for Firefox ([`MANIFEST_URL`]: download URLs on Google's
//! servers and a SHA-512 per file), downloads the Linux CRX3 package with
//! `curl`, checks its size and hash, and unpacks only `manifest.json` and
//! the library into `~/.local/share/koon-browser/WidevineCdm/<version>/`
//! (see [`koon_sys::widevine`]). No root access is needed.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use koon_sys::widevine::{self, CdmVersion, LIBRARY};
use sha2::{Digest, Sha512};

/// Mozilla's list of Widevine releases, as Firefox uses it.
pub const MANIFEST_URL: &str = "https://raw.githubusercontent.com/mozilla-firefox/firefox/main/toolkit/content/gmp-sources/widevinecdm.json";

/// The entry for 64-bit x86 Linux.
const PLATFORM: &str = "Linux_x86_64-gcc3";

/// Hosts a package may come from: Google's download servers.
const ALLOWED_HOSTS: [&str; 4] =
    ["edgedl.me.gvt1.com", "www.google.com", "dl.google.com", "redirector.gvt1.com"];

/// Upper bounds, far above today's sizes (22 MB package, 20 MB library).
const MAX_PACKAGE: u64 = 100 << 20;
const MAX_LIBRARY: u64 = 100 << 20;
const MAX_MANIFEST: u64 = 64 << 10;

const MANIFEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// One release from [`MANIFEST_URL`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: CdmVersion,
    /// The main URL, then mirrors; all `https` on [`ALLOWED_HOSTS`].
    pub urls: Vec<String>,
    pub size: u64,
    /// Lower-case hex.
    pub sha512: String,
}

/// Reads the Linux x86_64 release from Mozilla's JSON.
pub fn parse_manifest(json: &str) -> Result<Release, String> {
    let root: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("release list: {e}"))?;
    if root["hashFunction"] != "sha512" {
        return Err("release list: unexpected hash function".into());
    }
    let version = root["name"]
        .as_str()
        .and_then(|n| n.strip_prefix("Widevine-"))
        .and_then(CdmVersion::parse)
        .ok_or("release list: no version")?;
    let platforms = &root["vendors"]["gmp-widevinecdm"]["platforms"];
    let mut entry = &platforms[PLATFORM];
    if let Some(alias) = entry["alias"].as_str() {
        entry = &platforms[alias];
    }
    let urls: Vec<String> = std::iter::once(&entry["fileUrl"])
        .chain(entry["mirrorUrls"].as_array().into_iter().flatten())
        .filter_map(|u| u.as_str())
        .filter(|u| is_allowed_url(u))
        .map(str::to_owned)
        .collect();
    if urls.is_empty() {
        return Err("release list: no download from Google for Linux x86_64".into());
    }
    let size = entry["filesize"]
        .as_u64()
        .filter(|s| (1..=MAX_PACKAGE).contains(s))
        .ok_or("release list: bad size")?;
    let sha512 = entry["hashValue"]
        .as_str()
        .filter(|h| h.len() == 128 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("release list: bad hash")?
        .to_ascii_lowercase();
    Ok(Release { version, urls, size, sha512 })
}

fn is_allowed_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    ALLOWED_HOSTS.contains(&host)
}

/// The ZIP archive inside a CRX3 package (`Cr24`, version 3, header length,
/// header). The package's signature is not checked: the SHA-512 from the
/// release list already pins the exact bytes.
pub fn crx_zip(crx: &[u8]) -> Result<&[u8], String> {
    let field = |at: usize| crx.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if crx.get(..4) != Some(b"Cr24".as_slice()) || field(4) != Some(3) {
        return Err("not a CRX3 package".into());
    }
    let header = field(8).ok_or("truncated CRX3 package")? as usize;
    crx.get(12 + header..).ok_or_else(|| "truncated CRX3 package".into())
}

/// Reads the files named in `wanted` from `zip`, each at most `limit` bytes
/// unpacked. Only stored and deflated entries are supported. Missing files
/// are left out of the result.
pub fn unzip(zip: &[u8], wanted: &[(&str, u64)]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let u16_at = |at: usize| zip.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let u32_at = |at: usize| zip.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let bad = || "damaged ZIP archive".to_owned();

    // End of central directory: 22 bytes plus a comment of up to 64 KiB.
    let floor = zip.len().saturating_sub(22 + 0xffff);
    let eocd = (floor..=zip.len().saturating_sub(22))
        .rev()
        .find(|&at| u32_at(at) == Some(0x0605_4b50))
        .ok_or_else(bad)?;
    let entries = u16_at(eocd + 10).ok_or_else(bad)?;
    let mut at = u32_at(eocd + 16).ok_or_else(bad)? as usize;

    let mut found = Vec::new();
    for _ in 0..entries {
        if u32_at(at) != Some(0x0201_4b50) {
            return Err(bad());
        }
        let flags = u16_at(at + 8).ok_or_else(bad)?;
        let method = u16_at(at + 10).ok_or_else(bad)?;
        let crc = u32_at(at + 16).ok_or_else(bad)?;
        let packed = u32_at(at + 20).ok_or_else(bad)? as usize;
        let size = u64::from(u32_at(at + 24).ok_or_else(bad)?);
        let (name_len, extra_len, comment_len) = (
            u16_at(at + 28).ok_or_else(bad)?,
            u16_at(at + 30).ok_or_else(bad)?,
            u16_at(at + 32).ok_or_else(bad)?,
        );
        let local = u32_at(at + 42).ok_or_else(bad)? as usize;
        let name = zip.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
        at += 46 + name_len + extra_len + comment_len;

        let Some(&(name, limit)) = wanted.iter().find(|(w, _)| w.as_bytes() == name) else { continue };
        if flags & 1 != 0 {
            return Err(format!("{name} is encrypted"));
        }
        if size > limit {
            return Err(format!("{name} is too large"));
        }
        if u32_at(local) != Some(0x0403_4b50) {
            return Err(bad());
        }
        let start = local + 30 + u16_at(local + 26).ok_or_else(bad)? + u16_at(local + 28).ok_or_else(bad)?;
        let data = zip.get(start..start + packed).ok_or_else(bad)?;
        let mut out = Vec::with_capacity(size as usize);
        match method {
            0 => out.extend_from_slice(data),
            8 => {
                flate2::read::DeflateDecoder::new(data)
                    .take(limit + 1)
                    .read_to_end(&mut out)
                    .map_err(|e| format!("{name}: {e}"))?;
            }
            _ => return Err(format!("{name}: unsupported compression")),
        }
        let mut check = flate2::Crc::new();
        check.update(&out);
        if out.len() as u64 != size || check.sum() != crc {
            return Err(format!("{name}: damaged"));
        }
        found.push((name.to_owned(), out));
    }
    Ok(found)
}

/// Unpacks a downloaded package into a new directory `dir` and returns the
/// version its manifest names, which must be `expected`.
pub fn unpack(crx: &[u8], dir: &Path, expected: &CdmVersion) -> Result<(), String> {
    let files = unzip(crx_zip(crx)?, &[("manifest.json", MAX_MANIFEST), (LIBRARY, MAX_LIBRARY)])?;
    let get = |name: &str| files.iter().find(|(n, _)| n == name).map(|(_, data)| data.as_slice());
    let manifest = get("manifest.json").ok_or("the package has no manifest.json")?;
    let library = get(LIBRARY).ok_or("the package has no Linux library")?;
    let version = serde_json::from_slice::<serde_json::Value>(manifest)
        .ok()
        .and_then(|m| m["version"].as_str().and_then(CdmVersion::parse))
        .ok_or("manifest.json has no version")?;
    if &version != expected {
        return Err(format!("the package is version {version}, not {expected}"));
    }

    let io = |e: std::io::Error| format!("{}: {e}", dir.display());
    let lib_path = dir.join(LIBRARY);
    std::fs::create_dir_all(lib_path.parent().unwrap_or(dir)).map_err(io)?;
    std::fs::write(dir.join("manifest.json"), manifest).map_err(io)?;
    std::fs::write(&lib_path, library).map_err(io)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&lib_path, std::fs::Permissions::from_mode(0o755)).map_err(io)
}

/// Downloads, checks and installs the current release under `root`
/// (normally [`widevine::cdm_root`]), replacing older versions.
pub async fn install(root: PathBuf) -> Result<CdmVersion, String> {
    let json = curl(MANIFEST_URL, MAX_MANIFEST * 16, MANIFEST_TIMEOUT).await?;
    let release = parse_manifest(&String::from_utf8_lossy(&json))?;
    if widevine::latest(&root).is_some_and(|cdm| cdm.version == release.version) {
        return Ok(release.version);
    }

    let mut last_error = String::new();
    let mut package = None;
    for url in &release.urls {
        match curl(url, release.size, DOWNLOAD_TIMEOUT).await {
            Ok(bytes) => match check(&bytes, &release) {
                Ok(()) => {
                    package = Some(bytes);
                    break;
                }
                Err(err) => last_error = err,
            },
            Err(err) => last_error = err,
        }
    }
    let package = package.ok_or(last_error)?;

    tokio::task::spawn_blocking(move || {
        put_in_place(&root, &package, &release.version).map(|()| release.version)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The size and SHA-512 must match the release list.
fn check(bytes: &[u8], release: &Release) -> Result<(), String> {
    if bytes.len() as u64 != release.size {
        return Err(format!("the download has {} bytes, expected {}", bytes.len(), release.size));
    }
    let digest: String = Sha512::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    if digest != release.sha512 {
        return Err("the download does not match its SHA-512".into());
    }
    Ok(())
}

/// Unpacks into a hidden directory, renames it to `<version>`, then removes
/// other versions. The browser ignores the hidden directory, so it never
/// sees half a CDM.
fn put_in_place(root: &Path, package: &[u8], version: &CdmVersion) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let staging = root.join(format!(".install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let target = root.join(version.to_string());
    let result = unpack(package, &staging, version).and_then(|()| {
        if target.exists() {
            std::fs::remove_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
        }
        std::fs::rename(&staging, &target).map_err(|e| format!("{}: {e}", target.display()))
    });
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result?;
    for old in widevine::installed(root).into_iter().filter(|c| &c.version != version) {
        let _ = std::fs::remove_dir_all(&old.dir);
    }
    Ok(())
}

/// Removes every installed version. The browser drops its hint file at its
/// next start.
pub async fn remove(root: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        for cdm in widevine::installed(&root) {
            std::fs::remove_dir_all(&cdm.dir).map_err(|e| format!("{}: {e}", cdm.dir.display()))?;
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The installed version, if any.
pub async fn installed_version(root: PathBuf) -> Option<CdmVersion> {
    tokio::task::spawn_blocking(move || widevine::latest(&root).map(|c| c.version)).await.ok().flatten()
}

/// HTTPS only, also after redirects; at most `max` bytes.
async fn curl(url: &str, max: u64, timeout: Duration) -> Result<Vec<u8>, String> {
    let max = max.to_string();
    let secs = timeout.as_secs().to_string();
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
        "--",
        url,
    ];
    koon_sys::run_bytes("curl", &args, timeout + Duration::from_secs(5)).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const SHA: &str = "4bc44f7e2010ff1dec995ab496702467ec02f45db2f4d977822be89e40043ee0dd75f3d777539ecf243617029bbe5b41a1171d293b2fa615ffeacf5cd7112f29";

    fn manifest(platform: &str, url: &str) -> String {
        format!(
            r#"{{"hashFunction": "sha512", "name": "Widevine-4.10.3112.0", "vendors": {{"gmp-widevinecdm": {{"platforms": {{
                "Linux_x86_64-gcc3": {{"alias": "{platform}"}},
                "{platform}": {{"fileUrl": "{url}", "mirrorUrls": ["https://www.google.com/dl/x.crx3", "http://www.google.com/y"],
                  "filesize": 21970001, "hashValue": "{SHA}"}}}}}}}}}}"#
        )
    }

    #[test]
    fn release_list() {
        let release = parse_manifest(&manifest("Linux_real", "https://edgedl.me.gvt1.com/a/b.crx3")).unwrap();
        assert_eq!(release.version.to_string(), "4.10.3112.0");
        assert_eq!(release.urls, ["https://edgedl.me.gvt1.com/a/b.crx3", "https://www.google.com/dl/x.crx3"]);
        assert_eq!((release.size, release.sha512.as_str()), (21_970_001, SHA));

        // Only HTTPS from Google's hosts.
        let other =
            parse_manifest(&manifest("Linux_real", "https://edgedl.me.gvt1.com.evil.test/b.crx3")).unwrap();
        assert_eq!(other.urls, ["https://www.google.com/dl/x.crx3"]);
        assert!(!is_allowed_url("https://evil.test/www.google.com"));
        assert!(!is_allowed_url("https://www.google.com@evil.test/"));
        assert!(parse_manifest(&manifest("Linux_real", "x").replace("sha512", "sha1")).is_err());
        assert!(parse_manifest(&manifest("Linux_real", "x").replace(SHA, "abc")).is_err());
        assert!(parse_manifest("{}").is_err());
    }

    /// A ZIP archive of `(name, data, deflate)` entries.
    fn zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let (mut out, mut central) = (Vec::new(), Vec::new());
        for (name, data, deflate) in files {
            let packed = if *deflate {
                let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(data).unwrap();
                enc.finish().unwrap()
            } else {
                data.to_vec()
            };
            let mut crc = flate2::Crc::new();
            crc.update(data);
            let method: u16 = if *deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            let common = |buf: &mut Vec<u8>| {
                buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
                buf.extend_from_slice(&0u16.to_le_bytes()); // flags
                buf.extend_from_slice(&method.to_le_bytes());
                buf.extend_from_slice(&[0; 4]); // time, date
                buf.extend_from_slice(&crc.sum().to_le_bytes());
                buf.extend_from_slice(&(packed.len() as u32).to_le_bytes());
                buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
                buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
                buf.extend_from_slice(&0u16.to_le_bytes()); // extra
            };
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            common(&mut out);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&packed);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes()); // version made by
            common(&mut central);
            central.extend_from_slice(&[0; 6]); // comment length, disk, internal attrs
            central.extend_from_slice(&[0; 4]); // external attrs
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn crx(zip: &[u8]) -> Vec<u8> {
        let mut out = b"Cr24".to_vec();
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&5u32.to_le_bytes());
        out.extend_from_slice(b"hdr!!");
        out.extend_from_slice(zip);
        out
    }

    #[test]
    fn unzips_only_what_is_asked() {
        let library = vec![7u8; 50_000];
        let archive =
            zip(&[("manifest.json", b"{}", false), ("LICENSE", b"x", true), (LIBRARY, &library, true)]);
        let files = unzip(&archive, &[("manifest.json", 10), (LIBRARY, 60_000)]).unwrap();
        assert_eq!(files, [("manifest.json".to_owned(), b"{}".to_vec()), (LIBRARY.to_owned(), library)]);
        assert!(unzip(&archive, &[(LIBRARY, 1000)]).unwrap_err().contains("too large"));
        assert!(unzip(&archive[..archive.len() - 30], &[(LIBRARY, 60_000)]).is_err());
    }

    #[test]
    fn crx_header() {
        let archive = zip(&[("a", b"b", false)]);
        assert_eq!(crx_zip(&crx(&archive)).unwrap(), archive.as_slice());
        assert!(crx_zip(&archive).is_err());
        assert!(crx_zip(b"Cr24\x02\0\0\0").is_err());
        assert!(crx_zip(b"Cr24\x03\0\0\0\xff\0\0\0").is_err());
    }

    #[test]
    fn installs_and_replaces() {
        let root = std::env::temp_dir().join(format!("koon-hub-widevine-{}", std::process::id()));
        let package = |version: &str| {
            let manifest = format!(r#"{{"name": "WidevineCdm", "version": "{version}"}}"#);
            crx(&zip(&[("manifest.json", manifest.as_bytes(), true), (LIBRARY, b"\x7fELF", true)]))
        };
        let v = |s| CdmVersion::parse(s).unwrap();

        put_in_place(&root, &package("4.10.2891.0"), &v("4.10.2891.0")).unwrap();
        put_in_place(&root, &package("4.10.3112.0"), &v("4.10.3112.0")).unwrap();
        let wrong = put_in_place(&root, &package("4.10.1.0"), &v("4.10.9.0"));
        let installed: Vec<String> =
            widevine::installed(&root).iter().map(|c| c.version.to_string()).collect();
        let leftovers = std::fs::read_dir(&root).unwrap().count();
        let mode = std::fs::metadata(root.join("4.10.3112.0").join(LIBRARY)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();

        assert!(wrong.unwrap_err().contains("not 4.10.9.0"));
        assert_eq!(installed, ["4.10.3112.0"]);
        assert_eq!(leftovers, 1, "staging directories are cleaned up");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(mode.permissions().mode() & 0o777, 0o755);
    }

    #[test]
    fn checks_size_and_hash() {
        let bytes = b"package";
        let sha512: String = Sha512::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        let release = Release { version: CdmVersion::parse("1").unwrap(), urls: vec![], size: 7, sha512 };
        assert!(check(bytes, &release).is_ok());
        assert!(check(b"packagf", &release).unwrap_err().contains("SHA-512"));
        assert!(check(b"pack", &release).unwrap_err().contains("bytes"));
    }

    /// Downloads the real release. Run by hand: `cargo test -p koon-hub
    /// live_install -- --ignored`.
    #[tokio::test]
    #[ignore = "downloads about 22 MB from Google"]
    async fn live_install() {
        let root = std::env::temp_dir().join(format!("koon-hub-widevine-live-{}", std::process::id()));
        let version = install(root.clone()).await;
        let found = widevine::latest(&root);
        let _ = std::fs::remove_dir_all(&root);
        let version = version.unwrap();
        assert_eq!(found.map(|c| c.version), Some(version));
    }
}
