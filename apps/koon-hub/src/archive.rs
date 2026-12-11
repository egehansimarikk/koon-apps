//! One-click installer for applications shipped as a tarball or an AppImage.
//!
//! Everything lives in the user's home, so no root is needed and an atomic OS
//! update never touches it:
//!
//! 1. The archive (`.tar.gz`, `.tgz`, `.tar.xz`, `.tar.zst`) is checked and
//!    extracted with `tar` into a staging folder; a single top-level wrapper
//!    folder is stripped; the result moves to `~/.local/share/koon-apps-installed/<slug>/`.
//!    An `.AppImage` is instead copied into the staging folder and run with
//!    `--appimage-extract`, which needs no FUSE (`libfuse.so.2`); its
//!    `squashfs-root` becomes the app folder.
//! 2. The main executable comes from a bundled `.desktop` file, or else the
//!    best-scoring ELF binary / script in the root or `bin/`; it gets `chmod +x`.
//!    For an AppImage it is `AppRun`, else the program of its top-level
//!    `.desktop` file, started by a small script that sets `APPDIR`.
//! 3. The best icon (an `.svg`, else the largest `.png`) is picked; without
//!    one the generic `application-x-executable` theme icon is used. An
//!    AppImage's `.DirIcon` comes first.
//! 4. `~/.local/bin/<slug>` links to the executable. The icon is copied, under
//!    its own name, into `~/.local/share/icons/hicolor/`.
//! 5. `~/.local/share/applications/koon-local-<slug>.desktop` launches the link:
//!    a copy of the bundled `.desktop` file when there is one, else a generated
//!    entry.
//! 6. The copied files are recorded in `koon-apps-installed/<slug>.files`, so
//!    removing the app deletes them; `update-desktop-database` and
//!    `kbuildsycoca6` refresh the menu.
//!
//! 7. `koon-apps-installed/<slug>/manifest.json` says where the app came from
//!    (`local`, `github` or `direct_url`), its version and, for GitHub, the
//!    repository and asset pattern, so that [`crate::github`] can look for
//!    updates. An update unpacks the new build into staging, then swaps it
//!    for the old folder with two renames; a failed swap puts the old one back.
//!
//! Errors that the UI translates are plain codes: `no_tar`, `bad_name`,
//! `bad_archive`, `no_executable`, `bin_conflict`.
//!
//! Extracting an AppImage runs code from the downloaded file.

use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What the file picker offers (the last extension of each supported suffix).
/// Its filters are case-sensitive, hence the spellings of `AppImage`.
pub const PICKER_EXTENSIONS: [&str; 7] = ["gz", "tgz", "xz", "zst", "AppImage", "appimage", "APPIMAGE"];
const SUFFIXES: [&str; 4] = [".tar.gz", ".tgz", ".tar.xz", ".tar.zst"];
const DESKTOP_PREFIX: &str = "koon-local-";
const GENERIC_ICON: &str = "application-x-executable";
const MAX_DEPTH: usize = 6;
const APPIMAGE_SUFFIX: &str = ".appimage";
/// The script, inside an extracted AppImage, that `~/.local/bin` links to.
const APPIMAGE_LAUNCHER: &str = ".koon-launch";
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(300);

/// An app this tool installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub slug: String,
    pub name: String,
    /// `None` for installs made before manifests existed.
    pub manifest: Option<Manifest>,
}

const MANIFEST: &str = "manifest.json";

/// `koon-apps-installed/<slug>/manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    pub slug: String,
    pub name: String,
    /// The release tag, or empty when unknown.
    #[serde(default)]
    pub version: String,
    /// `github`, `direct_url` or `local` (a file the user picked).
    pub source_type: String,
    /// `owner/repo`; empty for a local file.
    #[serde(default)]
    pub repo: String,
    /// Which release asset to take, `*` matching anything; empty picks the best one.
    #[serde(default)]
    pub asset_pattern: String,
    /// Seconds since the Unix epoch.
    #[serde(default)]
    pub installed_at: u64,
}

impl Manifest {
    /// `true` when GitHub can be asked for a newer release.
    pub fn checkable(&self) -> bool {
        matches!(self.source_type.as_str(), "github" | "direct_url") && crate::github::valid_repo(&self.repo)
    }
}

/// Where an install came from; `None` at the call sites means a local file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub source_type: String,
    pub repo: String,
    pub asset_pattern: String,
    pub version: String,
}

/// Where things go; [`Paths::user`] is the real layout.
#[derive(Debug, Clone)]
pub struct Paths {
    /// `~/.local/share/koon-apps-installed`
    pub root: PathBuf,
    /// `~/.local/bin`
    pub bin: PathBuf,
    /// `~/.local/share/applications`
    pub applications: PathBuf,
    /// `~/.local/share/icons/hicolor`
    pub icons: PathBuf,
}

impl Paths {
    pub fn user() -> Self {
        let data = koon_sys::data_dir();
        Self {
            root: data.join("koon-apps-installed"),
            bin: koon_sys::home_dir().join(".local/bin"),
            applications: data.join("applications"),
            icons: data.join("icons/hicolor"),
        }
    }

    fn app_dir(&self, slug: &str) -> PathBuf {
        self.root.join(slug)
    }
    fn link(&self, slug: &str) -> PathBuf {
        self.bin.join(slug)
    }
    fn desktop(&self, slug: &str) -> PathBuf {
        self.applications.join(format!("{DESKTOP_PREFIX}{slug}.desktop"))
    }
    /// The install record. Kept beside the app folder, not inside it, so an
    /// archive cannot ship its own.
    fn record(&self, slug: &str) -> PathBuf {
        self.root.join(format!("{slug}.files"))
    }
    fn manifest(&self, slug: &str) -> PathBuf {
        self.app_dir(slug).join(MANIFEST)
    }
    fn staging(&self, slug: &str) -> PathBuf {
        self.root.join(format!(".staging-{slug}"))
    }
    fn backup(&self, slug: &str) -> PathBuf {
        self.root.join(format!(".old-{slug}"))
    }
    fn svg_icons(&self) -> PathBuf {
        self.icons.join("scalable/apps")
    }
    fn png_icons(&self) -> PathBuf {
        self.icons.join("256x256/apps")
    }
}

fn lower_name(path: &Path) -> String {
    path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_lowercase()
}

fn is_appimage(path: &Path) -> bool {
    lower_name(path).ends_with(APPIMAGE_SUFFIX)
}

/// `true` for a file name ending in a supported archive suffix or `.AppImage`.
pub fn is_supported(path: &Path) -> bool {
    let name = lower_name(path);
    is_appimage(path) || SUFFIXES.iter().any(|s| name.ends_with(s))
}

/// The file name without its suffix: the suggested display name. AppImage
/// names also lose their trailing version and architecture.
pub fn default_name(path: &Path) -> String {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let lower = name.to_lowercase();
    let suffix = SUFFIXES.into_iter().chain([APPIMAGE_SUFFIX]).find(|s| lower.ends_with(s));
    let stem = &name[..name.len() - suffix.map_or(0, str::len)];
    if suffix == Some(APPIMAGE_SUFFIX) { strip_build_tokens(stem).to_owned() } else { stem.to_owned() }
}

/// `1.2.3` or `v2`; a bare number may be part of the app's name.
fn is_version(token: &str) -> bool {
    let (digits, prefixed) = match token.strip_prefix(['v', 'V']) {
        Some(rest) => (rest, true),
        None => (token, false),
    };
    digits.starts_with(|c: char| c.is_ascii_digit())
        && (prefixed || digits.contains('.'))
        && digits.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '+')
}

/// `Name-1.2.3-linux-x86_64` as `Name`. Never returns an empty name.
fn strip_build_tokens(stem: &str) -> &str {
    const PLATFORM: [&str; 12] = [
        "x86_64", "x86-64", "amd64", "x64", "aarch64", "arm64", "armhf", "armv7l", "i386", "i686", "linux",
        "glibc",
    ];
    const SEPARATORS: [char; 4] = ['-', '_', ' ', '.'];
    let mut name = stem;
    loop {
        let lower = name.to_ascii_lowercase();
        let platform = PLATFORM.iter().find(|t| lower.ends_with(*t)).and_then(|t| {
            let head = &name[..name.len() - t.len()];
            head.ends_with(SEPARATORS).then_some(head)
        });
        let version = || {
            let at = name.rfind(['-', '_', ' '])?;
            is_version(&name[at + 1..]).then(|| &name[..=at])
        };
        let Some(head) = platform.or_else(version) else { return name };
        let head = head.trim_end_matches(SEPARATORS);
        if head.is_empty() {
            return name;
        }
        name = head;
    }
}

/// A folder / file name for `name`: lowercase letters and digits joined by
/// single dashes. `None` when nothing is left.
/// The letter without its accent, for the Latin letters names use most.
fn fold(c: char) -> Option<&'static str> {
    const TABLE: [(&str, &str); 14] = [
        ("àáâãäåāăą", "a"),
        ("çćĉċč", "c"),
        ("ďđ", "d"),
        ("èéêëēĕėęě", "e"),
        ("ĝğġģ", "g"),
        ("ìíîïĩīĭįı", "i"),
        ("ñńņň", "n"),
        ("òóôõöøōŏő", "o"),
        ("ùúûüũūŭůűų", "u"),
        ("ýÿ", "y"),
        ("śŝşšș", "s"),
        ("źżž", "z"),
        ("ţťț", "t"),
        ("ß", "ss"),
    ];
    TABLE.iter().find(|(from, _)| from.contains(c)).map(|(_, to)| *to)
}

pub fn slugify(name: &str) -> Option<String> {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if let Some(plain) = fold(c) {
            slug.push_str(plain);
        } else if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(48).collect();
    let slug = slug.trim_end_matches('-').to_owned();
    (!slug.is_empty()).then_some(slug)
}

fn is_slug(slug: &str) -> bool {
    slugify(slug).as_deref() == Some(slug)
}

// ---------------------------------------------------------------------------
// Entrypoint detection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Elf,
    Script,
}

fn kind_of(path: &Path) -> Option<Kind> {
    let mut magic = [0u8; 4];
    let n = fs::File::open(path).ok()?.read(&mut magic).ok()?;
    match &magic[..n] {
        [0x7f, b'E', b'L', b'F'] => Some(Kind::Elf),
        [b'#', b'!', ..] => Some(Kind::Script),
        _ => None,
    }
}

/// How likely a file in the app's root (or `bin/`) is the program to start.
/// Negative: never pick it.
pub fn score(file_name: &str, slug: &str, elf: bool, in_bin: bool, size: u64) -> i32 {
    let lower = file_name.to_lowercase();
    const HELPERS: [&str; 7] =
        ["chrome-sandbox", "crashpad", "uninstall", "update", "xdg-", "setup", "installer"];
    if lower.contains(".so") || lower.ends_with(".dll") || HELPERS.iter().any(|h| lower.contains(h)) {
        return -1;
    }
    let mut score = if elf { 40 } else { 20 };
    let stem = lower.strip_suffix(".sh").unwrap_or(&lower);
    if stem == slug {
        score += 60;
    } else if !slug.is_empty() && (stem.contains(slug) || slug.contains(stem)) {
        score += 30;
    }
    if !in_bin {
        score += 5;
    }
    // Real programs are bigger than helpers; a log keeps it a tie-breaker.
    score + i32::try_from(size.max(1).ilog2()).unwrap_or(0)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Detected {
    pub exec: PathBuf,
    /// The bundled `.desktop` file's `Icon=`, a hint for [`find_icon`].
    pub icon_hint: Option<String>,
    /// The bundled `.desktop` file that named `exec`.
    pub desktop: Option<PathBuf>,
}

fn find_files(dir: &Path, depth: usize, keep: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.is_dir() && depth > 0 {
            find_files(&path, depth - 1, keep, out);
        } else if meta.is_file() && keep(&path) {
            out.push(path);
        }
    }
}

/// The first (possibly quoted) word of `line` and what follows it.
fn split_word(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let (word, rest) = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?,
        None => line.split_once(' ').unwrap_or((line, "")),
    };
    Some((word, rest.trim_start()))
}

/// An `Exec=` value as (`env VAR=x` prefix, program, arguments).
fn split_exec(value: &str) -> Option<(String, String, &str)> {
    let (mut word, mut rest) = split_word(value)?;
    let mut prefix = String::new();
    if Path::new(word).file_name().is_some_and(|n| n == "env") {
        prefix.push_str("env ");
        (word, rest) = split_word(rest)?;
        while word.contains('=') {
            prefix.push_str(word);
            prefix.push(' ');
            (word, rest) = split_word(rest)?;
        }
    }
    let name = Path::new(word).file_name()?.to_str()?.to_owned();
    Some((prefix, name, rest))
}

/// The first word of a `.desktop` `Exec=` line, unquoted, without field codes.
fn exec_program(line: &str) -> Option<String> {
    let (program, _) = split_word(line)?;
    let program = program.replace("\\\\", "\\");
    (!program.is_empty() && !program.starts_with('%')).then_some(program)
}

fn desktop_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut in_entry = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        } else if in_entry && let Some(value) = line.strip_prefix(key).and_then(|v| v.strip_prefix('=')) {
            return Some(value.trim());
        }
    }
    None
}

/// Resolves `program` from a bundled `.desktop` to a file inside `dir`.
fn resolve_in(dir: &Path, program: &str) -> Option<PathBuf> {
    let root = dir.canonicalize().ok()?;
    let name = Path::new(program).file_name()?;
    let relative = Path::new(program.trim_start_matches("./"));
    let candidates = [
        (!relative.is_absolute()).then(|| dir.join(relative)),
        Some(dir.join(name)),
        Some(dir.join("bin").join(name)),
    ];
    candidates.into_iter().flatten().find_map(|c| {
        let real = c.canonicalize().ok()?;
        (real.starts_with(&root) && real.is_file()).then_some(c)
    })
}

/// The bundled `.desktop` files, those shown in menus first.
fn desktop_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    find_files(dir, MAX_DEPTH, &|p| p.extension().is_some_and(|e| e == "desktop"), &mut found);
    found.sort_by_cached_key(|p| {
        let text = fs::read_to_string(p).unwrap_or_default();
        desktop_value(&text, "NoDisplay") == Some("true")
    });
    found
}

fn from_desktop_file(dir: &Path) -> Option<Detected> {
    desktop_files(dir).iter().find_map(|file| {
        let text = fs::read_to_string(file).ok()?;
        let exec = resolve_in(dir, &exec_program(desktop_value(&text, "Exec")?)?)?;
        let icon_hint = desktop_value(&text, "Icon").map(str::to_owned).filter(|i| !i.is_empty());
        Some(Detected { exec, icon_hint, desktop: Some(file.clone()) })
    })
}

fn from_scoring(dir: &Path, slug: &str) -> Option<Detected> {
    let mut best: Option<(i32, PathBuf)> = None;
    for (folder, in_bin) in [(dir.to_owned(), false), (dir.join("bin"), true)] {
        let Ok(entries) = fs::read_dir(folder) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let Ok(meta) = fs::metadata(&path) else { continue };
            let Some(kind) = meta.is_file().then(|| kind_of(&path)).flatten() else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            let s = score(&name, slug, kind == Kind::Elf, in_bin, meta.len());
            if s > 0 && best.as_ref().is_none_or(|(b, _)| s > *b) {
                best = Some((s, path));
            }
        }
    }
    best.map(|(_, exec)| Detected { exec, icon_hint: None, desktop: None })
}

/// The program to start: a bundled `.desktop` file first, then the best
/// executable in the root or `bin/`.
pub fn detect_entrypoint(dir: &Path, slug: &str) -> Option<Detected> {
    from_desktop_file(dir).or_else(|| from_scoring(dir, slug))
}

fn make_executable(path: &Path) -> std::io::Result<()> {
    let mode = fs::metadata(path)?.permissions().mode();
    fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o755))
}

// ---------------------------------------------------------------------------
// Icon
// ---------------------------------------------------------------------------

/// A PNG's pixel area, from its `IHDR` chunk.
fn png_area(path: &Path) -> Option<u64> {
    let mut head = [0u8; 24];
    fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if &head[..8] != b"\x89PNG\r\n\x1a\n" || &head[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(head[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(head[20..24].try_into().ok()?);
    Some(u64::from(w) * u64::from(h))
}

/// An `.svg`, preferably one named like the app or the `.desktop` hint; else
/// the largest `.png`.
pub fn find_icon(dir: &Path, slug: &str, hint: Option<&str>) -> Option<PathBuf> {
    let ext = |p: &Path, want: &str| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(want));
    let mut files = Vec::new();
    find_files(dir, MAX_DEPTH, &|p| ext(p, "svg") || ext(p, "png"), &mut files);
    files.retain(|p| !p.components().any(|c| matches!(c, Component::Normal(n) if n == "node_modules")));

    let stem = |p: &Path| p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_lowercase();
    let named = |p: &Path| {
        let s = stem(p);
        s == slug || hint.is_some_and(|h| s == h.to_lowercase())
    };
    let svgs: Vec<&PathBuf> = files.iter().filter(|p| ext(p, "svg")).collect();
    if let Some(svg) = svgs.iter().find(|p| named(p.as_path())).or(svgs.first()) {
        return Some((*svg).clone());
    }
    files
        .into_iter()
        .filter_map(|p| png_area(&p).map(|area| (area, named(p.as_path()), p)))
        .max_by_key(|(area, named, _)| (*area, *named))
        .map(|(_, _, p)| p)
}

// ---------------------------------------------------------------------------
// AppImage layout
// ---------------------------------------------------------------------------

/// The real file behind `path`, if it is inside `dir`. AppImages use symlinks
/// for `AppRun`, `.DirIcon` and the top-level `.desktop` file.
fn file_inside(dir: &Path, path: &Path) -> Option<PathBuf> {
    let real = path.canonicalize().ok()?;
    (real.starts_with(dir.canonicalize().ok()?) && real.is_file()).then_some(real)
}

/// The AppImage's top-level `.desktop` file, one shown in menus if possible.
fn appimage_desktop(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "desktop") && file_inside(dir, p).is_some())
        .collect();
    found.sort();
    found.sort_by_cached_key(|p| {
        let text = fs::read_to_string(p).unwrap_or_default();
        desktop_value(&text, "NoDisplay") == Some("true")
    });
    found.into_iter().next()
}

/// Writes the launcher for `entry` (relative to `dir`). The AppImage runtime
/// normally sets `APPDIR`, and many `AppRun` scripts rely on it or on `$0`.
fn write_launcher(dir: &Path, entry: &Path) -> Result<PathBuf, String> {
    let quoted = entry.display().to_string().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\nAPPDIR=\"$(dirname \"$(readlink -f \"$0\")\")\"\nexport APPDIR\n\
         exec \"$APPDIR\"/'{quoted}' \"$@\"\n"
    );
    let launcher = dir.join(APPIMAGE_LAUNCHER);
    // Never write through a symlink shipped under this name.
    remove_if_present(&launcher)?;
    fs::write(&launcher, script).map_err(|e| e.to_string())?;
    make_executable(&launcher).map_err(|e| e.to_string())?;
    Ok(launcher)
}

/// What to start in an extracted AppImage: `AppRun`, else the program named by
/// its top-level `.desktop` file.
fn detect_appimage(dir: &Path) -> Result<Detected, String> {
    let desktop = appimage_desktop(dir);
    let text = desktop.as_ref().and_then(|d| fs::read_to_string(d).ok()).unwrap_or_default();
    let named = || {
        let program = exec_program(desktop_value(&text, "Exec")?)?;
        resolve_in(dir, &program).or_else(|| resolve_in(&dir.join("usr"), &program))
    };
    let app_run = Some(dir.join("AppRun")).filter(|p| file_inside(dir, p).is_some());
    let entry = app_run.or_else(named).ok_or("no_executable")?;
    make_executable(&entry).map_err(|e| e.to_string())?;
    let exec = write_launcher(dir, entry.strip_prefix(dir).map_err(|e| e.to_string())?)?;
    let icon_hint = desktop_value(&text, "Icon").map(str::to_owned).filter(|i| !i.is_empty());
    Ok(Detected { exec, icon_hint, desktop })
}

/// `.DirIcon` as a file with an image extension. A plain `.DirIcon` file is
/// copied to one named after the app.
fn dir_icon(dir: &Path, slug: &str) -> Option<PathBuf> {
    let real = file_inside(dir, &dir.join(".DirIcon"))?;
    let is_image = |e: &std::ffi::OsStr| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("png");
    if real.extension().is_some_and(is_image) {
        // Keep the path under `dir`, which may itself be reached by a symlink.
        return Some(dir.join(real.strip_prefix(dir.canonicalize().ok()?).ok()?));
    }
    let mut head = Vec::new();
    fs::File::open(&real).ok()?.take(256).read_to_end(&mut head).ok()?;
    let ext = if png_area(&real).is_some() {
        "png"
    } else if String::from_utf8_lossy(&head).trim_start().starts_with('<') {
        "svg"
    } else {
        return None;
    };
    let folder = dir.join(".koon-icon");
    fs::create_dir(&folder).ok()?;
    let copy = folder.join(format!("{slug}.{ext}"));
    fs::copy(&real, &copy).ok()?;
    Some(copy)
}

// ---------------------------------------------------------------------------
// Desktop entry
// ---------------------------------------------------------------------------

/// Quotes one `Exec=` argument per the Desktop Entry spec.
fn exec_quote(arg: &str) -> String {
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A single-line value with no control characters.
fn one_line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_owned()
}

pub fn desktop_entry(name: &str, exec: &Path, workdir: &Path, icon: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nVersion=1.0\nName={}\nExec={}\nPath={}\nIcon={}\n\
         Terminal=false\nCategories=Utility;\nX-Koon-Archive-Install=true\n",
        one_line(name),
        exec_quote(&exec.display().to_string()),
        one_line(&workdir.display().to_string()),
        one_line(icon),
    )
}

/// A bundled `.desktop` file made to launch `exec`: `Name`, `Exec`, `Path`
/// and `Icon` are ours, and keys that would bypass `Exec` or hide the entry
/// are dropped. `None` without a `[Desktop Entry]` group.
fn adapt_desktop_entry(
    text: &str,
    name: &str,
    exec: &Path,
    workdir: &Path,
    icon: &str,
    window_class: &str,
) -> Option<String> {
    const OURS: [&str; 10] = [
        "Name",
        "Exec",
        "TryExec",
        "Path",
        "Icon",
        "DBusActivatable",
        "Hidden",
        "NoDisplay",
        "OnlyShowIn",
        "X-Koon-Archive-Install",
    ];
    let program = desktop_value(text, "Exec").and_then(split_exec);
    let main_program = program.as_ref().map(|(_, p, _)| p.as_str());
    let quoted = exec_quote(&exec.display().to_string());
    let launch = |prefix: &str, args: &str| format!("Exec={prefix}{quoted} {args}").trim_end().to_owned();

    let mut out = Vec::new();
    let (mut in_entry, mut seen_entry) = (false, false);
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            out.push(line.to_owned());
            if in_entry {
                seen_entry = true;
                let (prefix, args) = program.as_ref().map_or(("", ""), |(p, _, a)| (p, a));
                out.push(format!("Name={}", one_line(name)));
                out.push(launch(prefix, args));
                out.push(format!("Path={}", one_line(&workdir.display().to_string())));
                out.push(format!("Icon={}", one_line(icon)));
                out.push("X-Koon-Archive-Install=true".to_owned());
                if desktop_value(text, "Type").is_none() {
                    out.push("Type=Application".to_owned());
                }
                // Our file name differs from the bundled one, which the window may be matched by.
                if desktop_value(text, "StartupWMClass").is_none() {
                    out.push(format!("StartupWMClass={}", one_line(window_class)));
                }
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            out.push(line.to_owned());
            continue;
        };
        let key = key.trim_end();
        if in_entry {
            let base = key.split('[').next().unwrap_or(key);
            if !OURS.contains(&base) {
                out.push(line.to_owned());
            }
        } else if key == "Exec" {
            // Desktop actions: redirect those that start the same program.
            match split_exec(value) {
                Some((prefix, p, args)) if Some(p.as_str()) == main_program => {
                    out.push(launch(&prefix, args));
                }
                _ => out.push(line.to_owned()),
            }
        } else {
            out.push(line.to_owned());
        }
    }
    seen_entry.then(|| out.join("\n") + "\n")
}

fn refresh_desktop_database(applications: &Path) {
    if koon_sys::which("update-desktop-database").is_some() {
        let _ = Command::new("update-desktop-database").arg(applications).output();
    }
    // KDE Plasma keeps its own menu cache.
    if koon_sys::which("kbuildsycoca6").is_some() {
        let _ = Command::new("kbuildsycoca6").output();
    }
}

// ---------------------------------------------------------------------------
// Install record
// ---------------------------------------------------------------------------

/// The files recorded for `slug`. Only direct children of the folders this
/// installer writes to are returned, so a damaged record deletes nothing else.
fn recorded_files(paths: &Paths, slug: &str) -> Vec<PathBuf> {
    let allowed = [paths.applications.clone(), paths.svg_icons(), paths.png_icons()];
    fs::read_to_string(paths.record(slug))
        .unwrap_or_default()
        .lines()
        .map(PathBuf::from)
        .filter(|p| p.file_name().is_some() && p.parent().is_some_and(|d| allowed.iter().any(|a| a == d)))
        .collect()
}

fn remove_if_present(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Deletes the recorded files, then the record itself.
fn remove_recorded(paths: &Paths, slug: &str) -> Result<(), String> {
    for file in recorded_files(paths, slug) {
        remove_if_present(&file)?;
    }
    remove_if_present(&paths.record(slug))
}

/// Where `icon` goes in the user's hicolor theme. `None` if a file we did not
/// record already has that name: it belongs to someone else.
fn icon_target(paths: &Paths, icon: &Path) -> Option<PathBuf> {
    let name = icon.file_name()?.to_str()?;
    if name.chars().any(char::is_control) {
        return None;
    }
    let svg = icon.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    let target = if svg { paths.svg_icons() } else { paths.png_icons() }.join(name);
    fs::symlink_metadata(&target).is_err().then_some(target)
}

// ---------------------------------------------------------------------------
// Install / list / remove
// ---------------------------------------------------------------------------

/// `true` if an archive entry could write outside the target folder.
fn unsafe_entry(entry: &str) -> bool {
    entry.starts_with('/') || entry.split('/').any(|part| part == "..")
}

fn tar(args: &[&str]) -> Result<String, String> {
    let out = Command::new("tar").args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { "no_tar".to_owned() } else { e.to_string() }
    })?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let detail = String::from_utf8_lossy(&out.stderr);
        Err(format!("bad_archive: {}", detail.lines().last().unwrap_or_default().trim()))
    }
}

/// Extracts into `staging` and returns the folder holding the app: the
/// single top-level folder when there is exactly one, else `staging`.
fn extract(archive: &Path, staging: &Path) -> Result<PathBuf, String> {
    let archive_arg = archive.display().to_string();
    let listing = tar(&["-tf", &archive_arg])?;
    if listing.lines().any(unsafe_entry) {
        return Err("bad_archive".into());
    }
    fs::create_dir_all(staging).map_err(|e| e.to_string())?;
    let staging_arg = staging.display().to_string();
    tar(&["-xf", &archive_arg, "-C", &staging_arg, "--no-same-owner"])?;

    let entries: Vec<_> = fs::read_dir(staging).map_err(|e| e.to_string())?.flatten().collect();
    match entries.as_slice() {
        [] => Err("bad_archive".into()),
        [only] if only.file_type().is_ok_and(|t| t.is_dir()) => Ok(only.path()),
        _ => Ok(staging.to_owned()),
    }
}

/// `false` for an ELF file without the type 2 AppImage mark. Running one with
/// `--appimage-extract` would start the program instead of unpacking it.
fn can_self_extract(path: &Path) -> bool {
    let mut head = Vec::new();
    let read = fs::File::open(path).and_then(|f| f.take(11).read_to_end(&mut head));
    read.is_ok() && (!head.starts_with(b"\x7fELF") || head.get(8..11) == Some(b"AI\x02"))
}

/// Starts `command`, retrying while the new copy is still open for writing in a
/// child that another thread has just forked.
fn spawn_copy(command: &mut Command) -> std::io::Result<std::process::Child> {
    for _ in 0..50 {
        match command.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
    command.spawn()
}

/// Unpacks an AppImage in `staging` and returns its `squashfs-root`.
fn extract_appimage(appimage: &Path, staging: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(staging).map_err(|e| e.to_string())?;
    let copy = staging.join("package.AppImage");
    fs::copy(appimage, &copy).map_err(|e| format!("bad_archive: {e}"))?;
    if !can_self_extract(&copy) {
        return Err("bad_archive".into());
    }
    make_executable(&copy).map_err(|e| e.to_string())?;

    let mut command = Command::new(&copy);
    command
        .arg("--appimage-extract")
        .current_dir(staging)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()))
        .env("HOME", koon_sys::home_dir())
        .env("APPIMAGE_EXTRACT_AND_RUN", "1")
        // The runtime lists every file it writes.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = spawn_copy(&mut command).map_err(|e| format!("bad_archive: {e}"))?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if started.elapsed() > EXTRACT_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err("bad_archive: extraction timed out".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    let root = staging.join("squashfs-root");
    let is_dir = fs::symlink_metadata(&root).is_ok_and(|m| m.is_dir());
    if status.success() && is_dir { Ok(root) } else { Err(format!("bad_archive: {status}")) }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The manifest of `slug`, if it has a valid one.
pub fn read_manifest(paths: &Paths, slug: &str) -> Option<Manifest> {
    let text = fs::read_to_string(paths.manifest(slug)).ok()?;
    let manifest: Manifest = serde_json::from_str(&text).ok()?;
    (manifest.slug == slug).then_some(manifest)
}

fn write_manifest(paths: &Paths, manifest: &Manifest) -> Result<(), String> {
    let json = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
    let file = paths.manifest(&manifest.slug);
    // Never write through a symlink shipped under this name.
    remove_if_present(&file)?;
    fs::write(file, json + "\n").map_err(|e| e.to_string())
}

/// Unpacks `archive`, swaps it in for the app folder of `slug` and registers it.
/// An existing folder is renamed aside first and put back when anything fails.
fn install_as(
    paths: &Paths,
    archive: &Path,
    name: &str,
    slug: &str,
    origin: Option<&Origin>,
) -> Result<(), String> {
    // Never replace a program the user put in ~/.local/bin themselves.
    let link = paths.link(slug);
    if fs::symlink_metadata(&link).is_ok_and(|m| !m.is_symlink()) {
        return Err("bin_conflict".into());
    }

    fs::create_dir_all(&paths.root).map_err(|e| e.to_string())?;
    let (staging, backup, target) = (paths.staging(slug), paths.backup(slug), paths.app_dir(slug));
    let _ = fs::remove_dir_all(&staging);
    let _ = fs::remove_dir_all(&backup);
    let appimage = is_appimage(archive);
    let unpack = if appimage { extract_appimage } else { extract };
    let result = unpack(archive, &staging).and_then(|app| {
        let had_old = target.exists();
        if had_old {
            fs::rename(&target, &backup).map_err(|e| e.to_string())?;
        }
        let swapped = fs::rename(&app, &target).map_err(|e| e.to_string()).and_then(|()| {
            register(paths, slug, name, &target, appimage)?;
            let manifest = Manifest {
                slug: slug.to_owned(),
                name: name.to_owned(),
                version: origin.map(|o| o.version.clone()).unwrap_or_default(),
                source_type: origin.map_or("local", |o| o.source_type.as_str()).to_owned(),
                repo: origin.map(|o| o.repo.clone()).unwrap_or_default(),
                asset_pattern: origin.map(|o| o.asset_pattern.clone()).unwrap_or_default(),
                installed_at: now_secs(),
            };
            write_manifest(paths, &manifest)
        });
        if let Err(err) = swapped {
            let _ = fs::remove_dir_all(&target);
            if had_old {
                let _ = fs::rename(&backup, &target);
                // The old build's link, menu entry and icon were rebuilt for the new one.
                let _ = register(paths, slug, name, &target, is_old_appimage(&target));
            }
            return Err(err);
        }
        Ok(())
    });
    let _ = fs::remove_dir_all(&staging);
    let _ = fs::remove_dir_all(&backup);
    result
}

/// An extracted AppImage has the launcher script written at install time.
fn is_old_appimage(dir: &Path) -> bool {
    dir.join(APPIMAGE_LAUNCHER).is_file()
}

fn install_blocking(
    paths: &Paths,
    archive: &Path,
    name: &str,
    origin: Option<&Origin>,
) -> Result<Installed, String> {
    if !is_supported(archive) {
        return Err("bad_archive".into());
    }
    let name = one_line(name);
    let slug = slugify(&name).ok_or("bad_name")?;
    install_as(paths, archive, &name, &slug, origin)?;
    refresh_desktop_database(&paths.applications);
    Ok(Installed { manifest: read_manifest(paths, &slug), slug, name })
}

/// Replaces the installed `slug` by the build in `archive`, keeping its name.
fn update_blocking(paths: &Paths, slug: &str, archive: &Path, version: &str) -> Result<Installed, String> {
    if !is_slug(slug) || !is_supported(archive) {
        return Err("bad_archive".into());
    }
    let old = read_manifest(paths, slug).filter(Manifest::checkable).ok_or("bad_name")?;
    let origin = Origin {
        source_type: old.source_type.clone(),
        repo: old.repo.clone(),
        asset_pattern: old.asset_pattern.clone(),
        version: version.to_owned(),
    };
    install_as(paths, archive, &old.name, slug, Some(&origin))?;
    refresh_desktop_database(&paths.applications);
    Ok(Installed { manifest: read_manifest(paths, slug), slug: slug.to_owned(), name: old.name })
}

/// `~/.local/bin` link, icon, `.desktop` file and install record for `dir`.
fn register(paths: &Paths, slug: &str, name: &str, dir: &Path, appimage: bool) -> Result<(), String> {
    let detected =
        if appimage { detect_appimage(dir)? } else { detect_entrypoint(dir, slug).ok_or("no_executable")? };
    make_executable(&detected.exec).map_err(|e| e.to_string())?;

    fs::create_dir_all(&paths.bin).map_err(|e| e.to_string())?;
    let link = paths.link(slug);
    let _ = fs::remove_file(&link);
    symlink(&detected.exec, &link).map_err(|e| e.to_string())?;

    // Reinstalling: drop what the previous version copied.
    remove_recorded(paths, slug)?;
    let desktop = paths.desktop(slug);
    let source_icon = appimage
        .then(|| dir_icon(dir, slug))
        .flatten()
        .or_else(|| find_icon(dir, slug, detected.icon_hint.as_deref()));
    let target_icon = source_icon.as_deref().and_then(|i| icon_target(paths, i));

    // Recorded before copying, so a half-finished install can still be removed.
    let record: String =
        std::iter::once(&desktop).chain(&target_icon).map(|p| format!("{}\n", p.display())).collect();
    fs::write(paths.record(slug), record).map_err(|e| e.to_string())?;

    if let (Some(from), Some(to)) = (&source_icon, &target_icon) {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(from, to).map_err(|e| e.to_string())?;
    }
    // An absolute path works whatever the icon is called and needs no icon cache.
    let icon =
        target_icon.or(source_icon).map_or_else(|| GENERIC_ICON.to_owned(), |p| p.display().to_string());

    // An AppImage's deeper `.desktop` files belong to bundled helpers.
    let others = if appimage { Vec::new() } else { desktop_files(dir) };
    let bundled = detected.desktop.into_iter().chain(others).find_map(|file| {
        let text = fs::read_to_string(&file).ok()?;
        let class = file.file_stem()?.to_str()?;
        adapt_desktop_entry(&text, name, &link, dir, &icon, class)
    });
    let entry = bundled.unwrap_or_else(|| desktop_entry(name, &link, dir, &icon));
    fs::create_dir_all(&paths.applications).map_err(|e| e.to_string())?;
    // Never write through a symlink left at the target.
    remove_if_present(&desktop)?;
    fs::write(&desktop, entry).map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn install(archive: PathBuf, name: String, origin: Option<Origin>) -> Result<Installed, String> {
    tokio::task::spawn_blocking(move || install_blocking(&Paths::user(), &archive, &name, origin.as_ref()))
        .await
        .map_err(|e| e.to_string())?
}

pub async fn update(slug: String, archive: PathBuf, version: String) -> Result<Installed, String> {
    tokio::task::spawn_blocking(move || update_blocking(&Paths::user(), &slug, &archive, &version))
        .await
        .map_err(|e| e.to_string())?
}

pub fn list_in(paths: &Paths) -> Vec<Installed> {
    let Ok(entries) = fs::read_dir(&paths.applications) else { return Vec::new() };
    let mut apps: Vec<Installed> = entries
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().to_str()?.to_owned();
            let slug = file.strip_prefix(DESKTOP_PREFIX)?.strip_suffix(".desktop")?.to_owned();
            let text = fs::read_to_string(e.path()).ok()?;
            let managed = desktop_value(&text, "X-Koon-Archive-Install") == Some("true");
            let name = desktop_value(&text, "Name").unwrap_or(&slug).to_owned();
            (managed && is_slug(&slug)).then(|| Installed {
                manifest: read_manifest(paths, &slug),
                slug,
                name,
            })
        })
        .collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

pub async fn list() -> Vec<Installed> {
    tokio::task::spawn_blocking(|| list_in(&Paths::user())).await.unwrap_or_default()
}

/// Removes everything installed for `slug`: the menu entry first, so it
/// disappears even if something else fails, then the recorded icons, the
/// `~/.local/bin` link and the app folder (with its manifest). Every step is
/// tried; the first error is returned. The menu cache is refreshed at the end.
pub fn remove_in(paths: &Paths, slug: &str) -> Result<(), String> {
    if !is_slug(slug) {
        return Err("bad_name".into());
    }
    let mut first_error: Option<String> = None;
    let mut keep = |result: Result<(), String>| {
        if let Err(e) = result {
            first_error.get_or_insert(e);
        }
    };
    // Installs made before the record existed only have the `.desktop` file.
    keep(remove_if_present(&paths.desktop(slug)));
    keep(remove_recorded(paths, slug));
    let link = paths.link(slug);
    if fs::symlink_metadata(&link).is_ok_and(|m| m.is_symlink()) {
        keep(fs::remove_file(&link).map_err(|e| e.to_string()));
    }
    for dir in [paths.app_dir(slug), paths.staging(slug), paths.backup(slug)] {
        if dir.exists() {
            keep(fs::remove_dir_all(&dir).map_err(|e| e.to_string()));
        }
    }
    refresh_desktop_database(&paths.applications);
    first_error.map_or(Ok(()), Err)
}

pub async fn remove(slug: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || remove_in(&Paths::user(), &slug)).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("koon-archive-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn paths(&self) -> Paths {
            Paths {
                root: self.0.join("share/koon-apps-installed"),
                bin: self.0.join("bin"),
                applications: self.0.join("share/applications"),
                icons: self.0.join("share/icons/hicolor"),
            }
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn supported_suffixes() {
        for ok in ["a.tar.gz", "a.TGZ", "a.tar.xz", "a.tar.zst"] {
            assert!(is_supported(Path::new(ok)), "{ok}");
        }
        for no in ["a.zip", "a.gz", "a.tar", "tar.gz.txt"] {
            assert!(!is_supported(Path::new(no)), "{no}");
        }
        assert_eq!(default_name(Path::new("/x/My-App-1.2.tar.xz")), "My-App-1.2");
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("My Cool App 2!").as_deref(), Some("my-cool-app-2"));
        assert_eq!(slugify("  --Ünï  ").as_deref(), Some("uni"));
        assert_eq!(slugify("Kōon DSP").as_deref(), Some("koon-dsp"));
        assert_eq!(slugify("Şımarık Ğ").as_deref(), Some("simarik-g"));
        assert_eq!(slugify("../etc").as_deref(), Some("etc"));
        assert_eq!(slugify("★★"), None);
        assert!(is_slug("my-app") && !is_slug("My App") && !is_slug("../x"));
    }

    #[test]
    fn scoring_prefers_the_app_binary() {
        let app = score("myapp", "myapp", true, false, 50_000_000);
        assert!(app > score("launcher", "myapp", true, false, 50_000_000));
        assert!(app > score("myapp-helper", "myapp", true, false, 1_000));
        assert!(
            score("launcher", "myapp", true, false, 1 << 20)
                > score("run.sh", "myapp", false, false, 1 << 10)
        );
        for helper in ["chrome-sandbox", "libffmpeg.so", "uninstall", "crashpad_handler", "update-check"] {
            assert!(score(helper, "myapp", true, false, 1 << 20) < 0, "{helper}");
        }
    }

    #[test]
    fn exec_lines() {
        assert_eq!(exec_program("myapp %U").as_deref(), Some("myapp"));
        assert_eq!(exec_program("\"/opt/My App/run\" --x").as_deref(), Some("/opt/My App/run"));
        assert_eq!(exec_program("%U"), None);
        assert_eq!(exec_quote("/a b/$c\"%"), "\"/a b/\\$c\\\"%%\"");
    }

    #[test]
    fn detects_from_bundled_desktop_file() {
        let tmp = Tmp::new("desktop");
        let dir = tmp.0.join("app");
        write(&dir.join("bin/real"), b"\x7fELF....");
        write(&dir.join("huge"), b"\x7fELF....");
        write(
            &dir.join("share/applications/x.desktop"),
            b"[Desktop Entry]\nExec=/usr/bin/real %U\nIcon=shiny\n",
        );
        let found = detect_entrypoint(&dir, "x").unwrap();
        assert_eq!(found.exec, dir.join("bin/real"));
        assert_eq!(found.icon_hint.as_deref(), Some("shiny"));
    }

    #[test]
    fn desktop_exec_cannot_escape_the_folder() {
        let tmp = Tmp::new("escape");
        let dir = tmp.0.join("app");
        write(&tmp.0.join("outside"), b"\x7fELF....");
        write(&dir.join("a.desktop"), b"[Desktop Entry]\nExec=../outside\n");
        assert_eq!(from_desktop_file(&dir), None);
    }

    #[test]
    fn detects_by_score() {
        let tmp = Tmp::new("score");
        let dir = tmp.0.join("app");
        write(&dir.join("notes.txt"), b"hello");
        write(&dir.join("chrome-sandbox"), b"\x7fELF....");
        write(&dir.join("libx.so"), b"\x7fELF....");
        write(&dir.join("bin/tool"), b"\x7fELF....");
        write(&dir.join("coolapp"), b"\x7fELF....");
        assert_eq!(detect_entrypoint(&dir, "coolapp").unwrap().exec, dir.join("coolapp"));
        fs::remove_file(dir.join("coolapp")).unwrap();
        assert_eq!(detect_entrypoint(&dir, "coolapp").unwrap().exec, dir.join("bin/tool"));
        fs::remove_file(dir.join("bin/tool")).unwrap();
        assert_eq!(detect_entrypoint(&dir, "coolapp"), None);
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(w.to_be_bytes());
        bytes.extend(h.to_be_bytes());
        bytes
    }

    #[test]
    fn icon_prefers_svg_then_largest_png() {
        let tmp = Tmp::new("icon");
        let dir = tmp.0.join("app");
        write(&dir.join("icons/16.png"), &png(16, 16));
        write(&dir.join("icons/256.png"), &png(256, 256));
        write(&dir.join("icons/64.png"), &png(64, 64));
        assert_eq!(find_icon(&dir, "app", None), Some(dir.join("icons/256.png")));
        write(&dir.join("res/other.svg"), b"<svg/>");
        write(&dir.join("res/app.svg"), b"<svg/>");
        assert_eq!(find_icon(&dir, "app", None), Some(dir.join("res/app.svg")));
        assert_eq!(find_icon(&tmp.0.join("none"), "app", None), None);
    }

    #[test]
    fn desktop_entry_is_one_clean_block() {
        let text = desktop_entry("Evil\nExec=x", Path::new("/h/.local/bin/a"), Path::new("/h/a"), "icon");
        assert!(text.contains("Name=EvilExec=x\n"));
        assert_eq!(text.matches("\nExec=").count(), 1);
    }

    #[test]
    fn install_list_and_remove_round_trip() {
        if koon_sys::which("tar").is_none() {
            return;
        }
        let tmp = Tmp::new("roundtrip");
        let paths = tmp.paths();
        let src = tmp.0.join("src/wrapper-1.0");
        write(&src.join("coolapp"), b"\x7fELF....");
        write(&src.join("coolapp.png"), &png(32, 32));
        fs::set_permissions(src.join("coolapp"), fs::Permissions::from_mode(0o644)).unwrap();
        let tarball = tmp.0.join("Cool-App.tar.gz");
        let status = Command::new("tar")
            .args(["-czf", &tarball.display().to_string(), "-C", &tmp.0.join("src").display().to_string()])
            .arg("wrapper-1.0")
            .status()
            .unwrap();
        assert!(status.success());

        let app = install_blocking(&paths, &tarball, "Cool App", None).unwrap();
        assert_eq!((app.slug.as_str(), app.name.as_str()), ("cool-app", "Cool App"));
        let m = app.manifest.unwrap();
        assert_eq!((m.source_type.as_str(), m.version.as_str(), m.repo.as_str()), ("local", "", ""));
        let exec = paths.app_dir("cool-app").join("coolapp");
        assert!(exec.is_file(), "wrapper folder is stripped");
        assert_ne!(fs::metadata(&exec).unwrap().permissions().mode() & 0o111, 0);
        assert_eq!(fs::read_link(paths.link("cool-app")).unwrap(), exec);
        let entry = fs::read_to_string(paths.desktop("cool-app")).unwrap();
        let icon = paths.png_icons().join("coolapp.png");
        assert!(icon.is_file());
        assert!(entry.contains(&format!("Icon={}\n", icon.display())), "{entry}");
        assert_eq!(recorded_files(&paths, "cool-app"), vec![paths.desktop("cool-app"), icon.clone()]);
        // Reinstalling replaces our own icon instead of treating it as foreign.
        install_blocking(&paths, &tarball, "Cool App", None).unwrap();
        assert_eq!(recorded_files(&paths, "cool-app"), vec![paths.desktop("cool-app"), icon.clone()]);
        assert_eq!(list_in(&paths).iter().map(|a| a.slug.as_str()).collect::<Vec<_>>(), ["cool-app"]);
        assert!(!paths.root.join(".staging-cool-app").exists());

        remove_in(&paths, "cool-app").unwrap();
        assert!(!paths.app_dir("cool-app").exists());
        assert!(fs::symlink_metadata(paths.link("cool-app")).is_err());
        assert!(!paths.desktop("cool-app").exists());
        assert!(!icon.exists());
        assert!(!paths.record("cool-app").exists());
        assert!(list_in(&paths).is_empty());
    }

    #[test]
    fn bundled_desktop_file_is_copied_and_redirected() {
        let tmp = Tmp::new("bundled");
        let paths = tmp.paths();
        let dir = paths.app_dir("my-app");
        write(&dir.join("real"), b"\x7fELF....");
        write(&dir.join("shiny.svg"), b"<svg/>");
        write(
            &dir.join("org.x.Shiny.desktop"),
            b"[Desktop Entry]\nType=Application\nName=Shiny\nName[tr]=Parlak\nExec=env A=1 real --x %U\n\
              TryExec=real\nDBusActivatable=true\nIcon=shiny\nMimeType=text/plain;\n\n\
              [Desktop Action new]\nName=New\nExec=/opt/x/real --new\n",
        );
        register(&paths, "my-app", "My App", &dir, false).unwrap();

        let entry = fs::read_to_string(paths.desktop("my-app")).unwrap();
        let link = paths.link("my-app").display().to_string();
        assert!(entry.contains(&format!("Exec=env A=1 \"{link}\" --x %U\n")), "{entry}");
        assert!(entry.contains(&format!("Exec=\"{link}\" --new\n")), "{entry}");
        assert!(entry.contains("MimeType=text/plain;\n"));
        assert!(entry.contains("StartupWMClass=org.x.Shiny\n"));
        assert!(entry.contains("Name=My App\n") && entry.contains("Name=New\n"));
        for gone in ["Name[tr]", "TryExec", "DBusActivatable"] {
            assert!(!entry.contains(gone), "{gone}");
        }
        assert!(paths.svg_icons().join("shiny.svg").is_file());
        assert_eq!(
            list_in(&paths),
            vec![Installed { slug: "my-app".into(), name: "My App".into(), manifest: None }]
        );
    }

    fn tarball_with(tmp: &Tmp, tag: &str, body: &[u8]) -> PathBuf {
        let src = tmp.0.join(format!("src-{tag}/wrapper"));
        write(&src.join("coolapp"), b"\x7fELF....");
        write(&src.join("version.txt"), body);
        let tarball = tmp.0.join(format!("Cool-{tag}.tar.gz"));
        let status = Command::new("tar")
            .args([
                "-czf",
                &tarball.display().to_string(),
                "-C",
                &tmp.0.join(format!("src-{tag}")).display().to_string(),
            ])
            .arg("wrapper")
            .status()
            .unwrap();
        assert!(status.success());
        tarball
    }

    #[test]
    fn update_swaps_the_folder_and_bumps_the_manifest() {
        let tmp = Tmp::new("update");
        let paths = tmp.paths();
        let origin = Origin {
            source_type: "github".into(),
            repo: "o/cool".into(),
            asset_pattern: "Cool-*.tar.gz".into(),
            version: "v1.0.0".into(),
        };
        install_blocking(&paths, &tarball_with(&tmp, "1", b"one"), "Cool App", Some(&origin)).unwrap();
        let manifest = read_manifest(&paths, "cool-app").unwrap();
        assert_eq!((manifest.version.as_str(), manifest.repo.as_str()), ("v1.0.0", "o/cool"));
        assert!(manifest.checkable());

        let app = update_blocking(&paths, "cool-app", &tarball_with(&tmp, "2", b"two"), "v1.1.0").unwrap();
        assert_eq!(app.manifest.unwrap().version, "v1.1.0");
        let dir = paths.app_dir("cool-app");
        assert_eq!(fs::read_to_string(dir.join("version.txt")).unwrap(), "two");
        assert_eq!(read_manifest(&paths, "cool-app").unwrap().asset_pattern, "Cool-*.tar.gz");
        assert!(!paths.backup("cool-app").exists() && !paths.staging("cool-app").exists());
        assert!(paths.desktop("cool-app").is_file());

        // A broken download leaves the working install alone.
        let bad = tmp.0.join("bad.tar.gz");
        fs::write(&bad, b"not a tarball").unwrap();
        assert!(update_blocking(&paths, "cool-app", &bad, "v2").is_err());
        assert_eq!(fs::read_to_string(dir.join("version.txt")).unwrap(), "two");
        assert_eq!(read_manifest(&paths, "cool-app").unwrap().version, "v1.1.0");

        // Local installs have nothing to update from.
        install_blocking(&paths, &tarball_with(&tmp, "3", b"x"), "Local App", None).unwrap();
        assert!(update_blocking(&paths, "local-app", &tarball_with(&tmp, "4", b"y"), "v9").is_err());
    }

    #[test]
    fn removal_cleans_menu_entry_icons_manifest_and_leftovers() {
        let tmp = Tmp::new("clean");
        let paths = tmp.paths();
        let src = tmp.0.join("src/coolapp");
        write(&src.join("coolapp"), b"\x7fELF....");
        write(&src.join("coolapp.png"), &png(32, 32));
        let tarball = tmp.0.join("coolapp.tar.gz");
        assert!(
            Command::new("tar")
                .args([
                    "-czf",
                    &tarball.display().to_string(),
                    "-C",
                    &tmp.0.join("src").display().to_string(),
                    "coolapp"
                ])
                .status()
                .unwrap()
                .success()
        );
        install_blocking(&paths, &tarball, "Coolapp", None).unwrap();
        write(&paths.staging("coolapp").join("x"), b"x");
        write(&paths.backup("coolapp").join("x"), b"x");
        assert!(paths.manifest("coolapp").is_file());
        remove_in(&paths, "coolapp").unwrap();
        for gone in [
            paths.app_dir("coolapp"),
            paths.staging("coolapp"),
            paths.backup("coolapp"),
            paths.desktop("coolapp"),
            paths.record("coolapp"),
            paths.png_icons().join("coolapp.png"),
        ] {
            assert!(!gone.exists(), "{}", gone.display());
        }
        assert!(fs::symlink_metadata(paths.link("coolapp")).is_err());
    }

    #[test]
    fn removal_spares_files_it_did_not_create() {
        let tmp = Tmp::new("spare");
        let paths = tmp.paths();
        let theirs = paths.png_icons().join("coolapp.png");
        write(&theirs, b"someone else's");
        let dir = paths.app_dir("coolapp");
        write(&dir.join("coolapp"), b"\x7fELF....");
        write(&dir.join("coolapp.png"), &png(32, 32));
        register(&paths, "coolapp", "Coolapp", &dir, false).unwrap();
        assert_eq!(fs::read(&theirs).unwrap(), b"someone else's");

        // A tampered record cannot reach outside our folders.
        let outside = tmp.0.join("outside");
        write(&outside, b"keep");
        let record = format!("{}\n{}\n", outside.display(), paths.png_icons().join("..").display());
        fs::write(paths.record("coolapp"), record).unwrap();
        remove_in(&paths, "coolapp").unwrap();
        assert!(outside.is_file() && theirs.is_file());
    }

    #[test]
    fn install_refuses_bad_input() {
        let tmp = Tmp::new("bad");
        let paths = tmp.paths();
        write(&paths.bin.join("mine"), b"user's own program");
        assert_eq!(install_blocking(&paths, &tmp.0.join("a.zip"), "x", None).unwrap_err(), "bad_archive");
        assert_eq!(install_blocking(&paths, &tmp.0.join("a.tar.gz"), "★", None).unwrap_err(), "bad_name");
        assert_eq!(
            install_blocking(&paths, &tmp.0.join("a.tar.gz"), "mine", None).unwrap_err(),
            "bin_conflict"
        );
        assert!(fs::read(paths.bin.join("mine")).is_ok());
        assert_eq!(remove_in(&paths, "../x").unwrap_err(), "bad_name");
    }

    #[test]
    fn appimage_names() {
        for ok in ["a.AppImage", "a.appimage", "a.APPIMAGE"] {
            assert!(is_supported(Path::new(ok)), "{ok}");
        }
        assert!(!is_supported(Path::new("a.AppImage.zsync")));
        for (file, name, slug) in [
            ("Obsidian-1.5.3.AppImage", "Obsidian", "obsidian"),
            ("Cursor-0.42.3-x86_64.AppImage", "Cursor", "cursor"),
            ("My_App_v2-linux-amd64.appimage", "My_App", "my-app"),
            ("LM-Studio-0.3.5-2-x64.AppImage", "LM-Studio-0.3.5-2", "lm-studio-0-3-5-2"),
            ("krita-5.2.2-x86_64.appimage", "krita", "krita"),
            ("Tool.x86_64.AppImage", "Tool", "tool"),
            ("Studio-3.AppImage", "Studio-3", "studio-3"),
            ("Box64.AppImage", "Box64", "box64"),
            ("x86_64.AppImage", "x86_64", "x86-64"),
        ] {
            assert_eq!(default_name(Path::new(file)), name, "{file}");
            assert_eq!(slugify(name).as_deref(), Some(slug), "{file}");
        }
    }

    /// A script standing in for an AppImage: `--appimage-extract` runs `body`.
    fn mock_appimage(path: &Path, body: &str) {
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = --appimage-extract ] || exit 2\n\
             [ \"$APPIMAGE_EXTRACT_AND_RUN\" = 1 ] || exit 3\n{body}\n"
        );
        write(path, script.as_bytes());
    }

    #[test]
    fn appimage_install_list_and_remove() {
        let tmp = Tmp::new("appimage");
        let paths = tmp.paths();
        let file = tmp.0.join("Cool-App-1.0-x86_64.AppImage");
        mock_appimage(
            &file,
            r#"mkdir -p squashfs-root/usr/share/applications squashfs-root/usr/share/icons
cd squashfs-root
printf '#!/bin/sh\necho "$APPDIR|$1"\n' > AppRun
printf '[Desktop Entry]\nType=Application\nName=Cool\nExec=AppRun --no-sandbox %%U\nIcon=cool\n' > usr/share/applications/cool.desktop
ln -s usr/share/applications/cool.desktop cool.desktop
printf '<svg/>' > usr/share/icons/cool.svg
ln -s usr/share/icons/cool.svg .DirIcon"#,
        );

        let app = install_blocking(&paths, &file, "Cool App", None).unwrap();
        let dir = paths.app_dir("cool-app");
        assert_eq!(fs::read_link(paths.link("cool-app")).unwrap(), dir.join(APPIMAGE_LAUNCHER));
        assert_ne!(fs::metadata(dir.join("AppRun")).unwrap().permissions().mode() & 0o111, 0);
        assert!(!paths.root.join(".staging-cool-app").exists());

        // The link starts AppRun with APPDIR set and the arguments passed on.
        let out = Command::new(paths.link("cool-app")).arg("a b").env_remove("APPDIR").output().unwrap();
        let expected = format!("{}|a b\n", dir.canonicalize().unwrap().display());
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);

        let entry = fs::read_to_string(paths.desktop("cool-app")).unwrap();
        let link = paths.link("cool-app").display().to_string();
        assert!(entry.contains(&format!("Exec=\"{link}\" --no-sandbox %U\n")), "{entry}");
        assert!(entry.contains("X-Koon-Archive-Install=true\n"));
        assert!(entry.contains("StartupWMClass=cool\n"));
        let icon = paths.svg_icons().join("cool.svg");
        assert!(icon.is_file() && entry.contains(&format!("Icon={}\n", icon.display())), "{entry}");
        assert_eq!(list_in(&paths), vec![app]);

        remove_in(&paths, "cool-app").unwrap();
        assert!(!dir.exists() && !icon.exists() && !paths.desktop("cool-app").exists());
        assert!(fs::symlink_metadata(paths.link("cool-app")).is_err());
        assert!(list_in(&paths).is_empty());
    }

    #[test]
    fn appimage_without_app_run_uses_the_desktop_program() {
        let tmp = Tmp::new("appimage-exec");
        let paths = tmp.paths();
        let file = tmp.0.join("tool.AppImage");
        mock_appimage(
            &file,
            r#"mkdir -p squashfs-root/usr/bin
cd squashfs-root
printf '#!/bin/sh\necho ran\n' > usr/bin/tool
printf '[Desktop Entry]\nExec=tool\n' > tool.desktop
printf '\211PNG\r\n\032\n\000\000\000\rIHDR\000\000\000\100\000\000\000\100' > .DirIcon"#,
        );
        install_blocking(&paths, &file, "Tool", None).unwrap();
        let out = Command::new(paths.link("tool")).output().unwrap();
        assert_eq!(out.stdout, b"ran\n");
        assert!(paths.png_icons().join("tool.png").is_file());
    }

    #[test]
    fn appimage_failures_leave_nothing_behind() {
        let tmp = Tmp::new("appimage-bad");
        let paths = tmp.paths();
        let file = tmp.0.join("bad.AppImage");
        let outside = tmp.0.join("outside");
        write(&outside, b"#!/bin/sh\n");
        let escape = format!("mkdir squashfs-root && ln -s '{}' squashfs-root/AppRun", outside.display());
        for (body, error) in [
            ("exit 1", "bad_archive"),
            ("true", "bad_archive"),
            ("ln -s /tmp squashfs-root", "bad_archive"),
            (escape.as_str(), "no_executable"),
        ] {
            mock_appimage(&file, body);
            let err = install_blocking(&paths, &file, "Bad", None).unwrap_err();
            assert!(err.starts_with(error), "{body}: {err}");
            assert!(!paths.app_dir("bad").exists() && !paths.root.join(".staging-bad").exists());
            assert!(list_in(&paths).is_empty());
        }
        // An ordinary program renamed to .AppImage is never started.
        write(&file, b"\x7fELF\x02\x01\x01\0\0\0\0\0");
        assert_eq!(install_blocking(&paths, &file, "Bad", None).unwrap_err(), "bad_archive");
    }
}
