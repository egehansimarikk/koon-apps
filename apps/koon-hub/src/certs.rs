//! One-click certificate installer.
//!
//! Trusts a custom root certificate (`.cer`, `.crt` or `.pem`, PEM or DER)
//! for the whole system and for the browsers that keep their own store:
//!
//! 1. DER is converted to PEM with `openssl x509 -inform der -outform pem`.
//! 2. One `pkexec` call copies the PEM into [`ANCHORS_DIR`] and runs
//!    `update-ca-trust extract`.
//! 3. With `certutil` (`nss-tools`) present, the certificate is added to
//!    the Chromium / Kōon Browser store (`~/.pki/nssdb`, created when
//!    missing) and to every Firefox profile (`~/.mozilla/firefox/*/cert9.db`).
//!    Without `certutil` the system step still completes and the result says
//!    that browser registration was skipped.

use std::path::{Path, PathBuf};
use std::time::Duration;

use koon_sys::{cmd::CommandSpec, elevate};

/// Where `update-ca-trust` reads custom anchors from.
pub const ANCHORS_DIR: &str = "/etc/pki/ca-trust/source/anchors";

const EXTENSIONS: [&str; 3] = ["pem", "crt", "cer"];
const PEM_MARKER: &[u8] = b"-----BEGIN CERTIFICATE-----";
const MAX_CERT: u64 = 1 << 20;
const QUICK: Duration = Duration::from_secs(30);
/// Long enough for the polkit prompt.
const PRIVILEGED: Duration = Duration::from_secs(300);
/// `pkexec`'s exit codes for a dismissed or refused prompt.
const PKEXEC_DISMISSED: i32 = 126;
const PKEXEC_DENIED: i32 = 127;

/// The `.pem` / `.crt` / `.cer` extensions the file picker offers.
pub const PICKER_EXTENSIONS: [&str; 3] = EXTENSIONS;

/// A custom anchor already in [`ANCHORS_DIR`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    /// The file name, e.g. `corp-root.pem`.
    pub file: String,
    /// The name it has in browser stores: the file name without extension.
    pub nickname: String,
}

/// What happened in the browser stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browsers {
    /// `certutil` is not installed; nothing was touched.
    Skipped,
    /// `ok` stores updated, `failed` could not be.
    Done { ok: usize, failed: usize },
}

/// The result of an install or removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The certificate's nickname.
    pub name: String,
    pub browsers: Browsers,
}

/// A nickname safe for a file name and for `certutil -n`: the file stem with
/// everything but letters, digits, `.`, `-` and `_` replaced by `_`.
pub fn nickname(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let clean: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    let clean = clean.trim_matches(['.', '_']).to_owned();
    (!clean.is_empty()).then_some(clean)
}

/// `true` if the bytes are PEM text (as opposed to DER).
pub fn is_pem(bytes: &[u8]) -> bool {
    bytes.windows(PEM_MARKER.len()).any(|w| w == PEM_MARKER)
}

/// `true` for a plain file name inside [`ANCHORS_DIR`] with a certificate
/// extension: no path separators, no leading dot.
pub fn is_anchor_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\0'])
        && Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e))
}

/// Lists the certificate files in `dir`, by name.
pub async fn list_in(dir: PathBuf) -> Vec<Anchor> {
    let mut anchors = Vec::new();
    let Ok(mut entries) = tokio::fs::read_dir(&dir).await else { return anchors };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Some(file) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if !is_anchor_name(&file) || !entry.file_type().await.is_ok_and(|t| t.is_file()) {
            continue;
        }
        if let Some(nickname) = nickname(Path::new(&file)) {
            anchors.push(Anchor { file, nickname });
        }
    }
    anchors.sort_by(|a, b| a.file.cmp(&b.file));
    anchors
}

pub async fn list() -> Vec<Anchor> {
    list_in(PathBuf::from(ANCHORS_DIR)).await
}

/// The NSS databases to update: `~/.pki/nssdb` (always, it is created when
/// missing) and each Firefox profile that has a `cert9.db`.
pub fn nss_databases(home: &Path) -> Vec<PathBuf> {
    let mut dbs = vec![home.join(".pki/nssdb")];
    let mut profiles: Vec<PathBuf> = std::fs::read_dir(home.join(".mozilla/firefox"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("cert9.db").is_file())
        .collect();
    profiles.sort();
    dbs.extend(profiles);
    dbs
}

fn sql(db: &Path) -> String {
    format!("sql:{}", db.display())
}

/// The `certutil` arguments that add `pem` to `db` as a trusted CA.
pub fn add_args(db: &Path, name: &str, pem: &Path) -> Vec<String> {
    ["-d".to_owned(), sql(db), "-A".into(), "-t".into(), "C,,".into(), "-n".into(), name.to_owned()]
        .into_iter()
        .chain(["-i".to_owned(), pem.display().to_string()])
        .collect()
}

async fn certutil(args: &[String]) -> Result<koon_sys::cmd::Output, koon_sys::cmd::SysError> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    koon_sys::cmd::run("certutil", &args, QUICK).await
}

fn privileged_error(code: i32, detail: &str) -> String {
    match code {
        PKEXEC_DISMISSED | PKEXEC_DENIED => "cancelled".to_owned(),
        _ => detail.to_owned(),
    }
}

/// `true` when [`install`]/[`remove`] failed only because the user dismissed
/// the password prompt.
pub fn was_cancelled(err: &str) -> bool {
    err == "cancelled"
}

/// Runs `script` with `args` as `$1`, `$2` … as root, in one `pkexec` prompt.
async fn root_sh(script: &str, args: &[&Path]) -> Result<(), String> {
    let mut argv = vec!["sh".to_owned(), "-c".into(), script.to_owned(), "sh".into()];
    argv.extend(args.iter().map(|p| p.display().to_string()));
    let spec = elevate(CommandSpec { program: argv.remove(0), args: argv });
    let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
    let out = koon_sys::cmd::run(&spec.program, &args, PRIVILEGED).await.map_err(|e| e.to_string())?;
    if out.success() { Ok(()) } else { Err(privileged_error(out.code, out.detail())) }
}

/// Reads the file, converts DER to PEM when needed and writes the PEM to a
/// private working copy named after the certificate.
async fn prepare(source: &Path, name: &str) -> Result<PathBuf, String> {
    let meta = tokio::fs::metadata(source).await.map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CERT {
        return Err("invalid".into());
    }
    let bytes = tokio::fs::read(source).await.map_err(|e| e.to_string())?;
    let dir = koon_sys::cache_dir().join("koon-hub/certs");
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    let pem = dir.join(format!("{name}.pem"));
    if is_pem(&bytes) {
        tokio::fs::write(&pem, &bytes).await.map_err(|e| e.to_string())?;
        return Ok(pem);
    }
    if koon_sys::cmd::which("openssl").is_none() {
        return Err("no_openssl".into());
    }
    let (src, dst) = (source.display().to_string(), pem.display().to_string());
    let args = ["x509", "-inform", "der", "-in", src.as_str(), "-outform", "pem", "-out", dst.as_str()];
    match koon_sys::cmd::run("openssl", &args, QUICK).await {
        Ok(out) if out.success() => Ok(pem),
        _ => {
            let _ = tokio::fs::remove_file(&pem).await;
            Err("invalid".into())
        }
    }
}

/// Registers `pem` as `name` in every browser store.
async fn register_browsers(name: &str, pem: &Path) -> Browsers {
    if koon_sys::cmd::which("certutil").is_none() {
        return Browsers::Skipped;
    }
    let (mut ok, mut failed) = (0, 0);
    for db in nss_databases(&koon_sys::home_dir()) {
        if !db.join("cert9.db").is_file() {
            // Only ~/.pki/nssdb can be missing; create it without a password.
            let created = tokio::fs::create_dir_all(&db).await.is_ok()
                && certutil(&["-d".to_owned(), sql(&db), "-N".into(), "--empty-password".into()])
                    .await
                    .is_ok_and(|o| o.success());
            if !created {
                failed += 1;
                continue;
            }
        }
        // Replace an older certificate of the same name.
        let _ = certutil(&["-d".to_owned(), sql(&db), "-D".into(), "-n".into(), name.to_owned()]).await;
        match certutil(&add_args(&db, name, pem)).await {
            Ok(out) if out.success() => ok += 1,
            _ => failed += 1,
        }
    }
    Browsers::Done { ok, failed }
}

/// Trusts the certificate in `source` system-wide and in the browsers.
pub async fn install(source: PathBuf) -> Result<Report, String> {
    let name = nickname(&source).ok_or("invalid")?;
    let pem = prepare(&source, &name).await?;
    let dest = Path::new(ANCHORS_DIR).join(format!("{name}.pem"));
    let result = root_sh(r#"install -m 0644 -- "$1" "$2" && update-ca-trust extract"#, &[&pem, &dest]).await;
    if let Err(err) = result {
        let _ = tokio::fs::remove_file(&pem).await;
        return Err(err);
    }
    let browsers = register_browsers(&name, &pem).await;
    let _ = tokio::fs::remove_file(&pem).await;
    Ok(Report { name, browsers })
}

/// Removes an anchor from the system and from the browsers.
pub async fn remove(anchor: Anchor) -> Result<Report, String> {
    if !is_anchor_name(&anchor.file) {
        return Err("invalid".into());
    }
    let path = Path::new(ANCHORS_DIR).join(&anchor.file);
    root_sh(r#"rm -f -- "$1" && update-ca-trust extract"#, &[&path]).await?;
    let browsers = if koon_sys::cmd::which("certutil").is_none() {
        Browsers::Skipped
    } else {
        let (mut ok, mut failed) = (0, 0);
        for db in nss_databases(&koon_sys::home_dir()).into_iter().filter(|d| d.join("cert9.db").is_file()) {
            let args = ["-d".to_owned(), sql(&db), "-D".into(), "-n".into(), anchor.nickname.clone()];
            // Not being there is as good as being removed.
            match certutil(&args).await {
                Ok(out) if out.success() || out.detail().contains("could not find") => ok += 1,
                _ => failed += 1,
            }
        }
        Browsers::Done { ok, failed }
    };
    Ok(Report { name: anchor.nickname, browsers })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nicknames_are_safe() {
        assert_eq!(nickname(Path::new("/x/Corp Root CA.cer")).as_deref(), Some("Corp_Root_CA"));
        assert_eq!(nickname(Path::new("a/b/../my-ca.v2.pem")).as_deref(), Some("my-ca.v2"));
        assert_eq!(nickname(Path::new("$(rm -rf).crt")).as_deref(), Some("rm_-rf"));
        assert_eq!(nickname(Path::new("/x/.pem")).as_deref(), Some("pem"));
    }

    #[test]
    fn detects_pem_and_der() {
        assert!(is_pem(b"junk\n-----BEGIN CERTIFICATE-----\nMII...\n-----END CERTIFICATE-----\n"));
        assert!(!is_pem(&[0x30, 0x82, 0x03, 0x1a, 0x30, 0x82]));
    }

    #[test]
    fn anchor_names() {
        assert!(is_anchor_name("corp.pem"));
        assert!(is_anchor_name("corp.cer"));
        assert!(!is_anchor_name("../shadow.pem"));
        assert!(!is_anchor_name("sub/corp.pem"));
        assert!(!is_anchor_name(".hidden.pem"));
        assert!(!is_anchor_name("README"));
        assert!(!is_anchor_name("corp.txt"));
    }

    #[test]
    fn certutil_add_arguments() {
        let args = add_args(Path::new("/h/.pki/nssdb"), "corp", Path::new("/c/corp.pem"));
        assert_eq!(args.join(" "), "-d sql:/h/.pki/nssdb -A -t C,, -n corp -i /c/corp.pem");
    }

    #[test]
    fn finds_firefox_profiles_with_a_store() {
        let home = std::env::temp_dir().join(format!("koon-hub-certs-{}", std::process::id()));
        let ff = home.join(".mozilla/firefox");
        std::fs::create_dir_all(ff.join("abc.default")).unwrap();
        std::fs::create_dir_all(ff.join("empty.profile")).unwrap();
        std::fs::write(ff.join("abc.default/cert9.db"), b"").unwrap();
        let dbs = nss_databases(&home);
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(dbs, [home.join(".pki/nssdb"), ff.join("abc.default")]);
    }

    #[tokio::test]
    async fn lists_only_certificate_files() {
        let dir = std::env::temp_dir().join(format!("koon-hub-anchors-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("nested.pem")).unwrap();
        for f in ["b.crt", "a.pem", "notes.txt", ".x.pem"] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let found = list_in(dir.clone()).await;
        std::fs::remove_dir_all(&dir).unwrap();
        let files: Vec<&str> = found.iter().map(|a| a.file.as_str()).collect();
        assert_eq!(files, ["a.pem", "b.crt"]);
        assert_eq!(found[1].nickname, "b");
    }

    #[test]
    fn dismissed_prompt_is_not_an_error() {
        assert!(was_cancelled(&privileged_error(126, "Error")));
        assert!(!was_cancelled(&privileged_error(1, "boom")));
    }
}
