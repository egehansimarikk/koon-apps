//! What Prism and the system can play: Prism's optional H.264/AAC runtime,
//! Widevine modules, and the H.264 and AAC decoders of GStreamer and FFmpeg.
//!
//! Everything here only reads. Nothing is installed, copied or changed, and
//! no Widevine bytes are touched beyond looking for their file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use koon_sys::{run, which};

const QUERY_TIMEOUT: Duration = Duration::from_secs(10);

/// `/usr/bin/prism` and its desktop entry, packaged or in the user's home.
const PRISM_BINARY: &str = "/usr/bin/prism";
const PRISM_DESKTOP: &str = "prism.desktop";
/// Prism's packaged CEF, which has no H.264 or AAC.
const PRISM_CEF: &str = "/usr/lib/prism/libcef.so";

/// Where Widevine modules are looked for besides Prism's own folder. Each may
/// hold `WidevineCdm/` or version folders, as Chromium lays them out.
const SYSTEM_CDM_ROOTS: [&str; 10] = [
    "/opt/google/chrome/WidevineCdm",
    "/opt/google/chrome-beta/WidevineCdm",
    "/opt/brave.com/brave",
    "/opt/brave-bin",
    "/opt/microsoft/msedge",
    "/opt/vivaldi",
    "/usr/lib/chromium",
    "/usr/lib/chromium-browser",
    "/usr/lib64/chromium-browser",
    "/var/lib/widevine",
];

const H264_GSTREAMER: [&str; 4] = ["avdec_h264", "openh264dec", "vah264dec", "nvh264dec"];
const AAC_GSTREAMER: [&str; 3] = ["avdec_aac", "faad", "fdkaacdec"];

/// The Widevine platform folder of this machine.
pub const fn cdm_platform() -> &'static str {
    if cfg!(target_arch = "aarch64") { "linux_arm64" } else { "linux_x64" }
}

/// A Widevine module on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cdm {
    /// The folder with `_platform_specific/`.
    pub dir: PathBuf,
    /// `version` of its `manifest.json`.
    pub version: Option<String>,
}

/// Which of the two codecs a decoder source has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Codecs {
    pub h264: bool,
    pub aac: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// The `prism` program, if installed.
    pub prism: Option<PathBuf>,
    /// Prism's packaged CEF is there.
    pub packaged_cef: bool,
    /// Folders of Prism's optional H.264/AAC runtime, by name.
    pub runtimes: Vec<String>,
    pub cdms: Vec<Cdm>,
    /// `None` where the tool is not installed.
    pub gstreamer: Option<Codecs>,
    pub ffmpeg: Option<Codecs>,
}

impl Status {
    pub fn runtime_installed(&self) -> bool {
        !self.runtimes.is_empty()
    }

    /// How many of the three — H.264/AAC in Prism, Widevine and system
    /// decoders — are available.
    pub fn ready(&self) -> usize {
        let system = [self.gstreamer, self.ffmpeg].into_iter().flatten().any(|c| c.h264 && c.aac);
        [self.runtime_installed(), !self.cdms.is_empty(), system].into_iter().filter(|r| *r).count()
    }
}

/// Folders of Prism's runtime under `root` (`<release>-<sha8>`): those that
/// hold a `libcef.so`. Newest name last.
pub fn find_runtimes(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().join("libcef.so").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

fn is_cdm(dir: &Path, platform: &str) -> bool {
    dir.join("_platform_specific").join(platform).join("libwidevinecdm.so").is_file()
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> =
        entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs
}

fn cdm_version(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("manifest.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    json["version"].as_str().map(str::to_owned)
}

/// Widevine modules under `roots`. A folder counts when it holds
/// `_platform_specific/<platform>/libwidevinecdm.so`; each root is looked at
/// itself, as `WidevineCdm/` inside it, and one level down (Chromium's version
/// folders).
pub fn find_cdms(roots: &[PathBuf], platform: &str) -> Vec<Cdm> {
    let mut found: Vec<Cdm> = Vec::new();
    for root in roots {
        let holder = root.join("WidevineCdm");
        let mut candidates = vec![root.clone(), holder.clone()];
        candidates.extend(subdirs(root));
        candidates.extend(subdirs(&holder));
        for dir in candidates {
            if is_cdm(&dir, platform) && !found.iter().any(|c| c.dir == dir) {
                found.push(Cdm { version: cdm_version(&dir), dir });
            }
        }
    }
    found
}

/// The folders searched for Widevine: Prism's own, then the system's.
pub fn cdm_roots(data_dir: &Path) -> Vec<PathBuf> {
    std::iter::once(data_dir.join("prism/WidevineCdm"))
        .chain(SYSTEM_CDM_ROOTS.iter().map(PathBuf::from))
        .collect()
}

/// H.264 and AAC in the output of `ffmpeg -decoders`.
pub fn parse_ffmpeg_decoders(output: &str) -> Codecs {
    let mut codecs = Codecs::default();
    for line in output.lines() {
        let mut fields = line.split_whitespace();
        let (Some(flags), Some(name)) = (fields.next(), fields.next()) else { continue };
        // `V....D h264 …`: six flag characters, the first one `V` or `A`.
        if flags.len() != 6 {
            continue;
        }
        match name {
            "h264" | "libopenh264" => codecs.h264 = true,
            "aac" | "aac_fixed" | "libfdk_aac" => codecs.aac = true,
            _ => {}
        }
    }
    codecs
}

async fn gstreamer() -> Option<Codecs> {
    which("gst-inspect-1.0")?;
    let exists = |elements: &'static [&'static str]| async move {
        for element in elements {
            if run("gst-inspect-1.0", &["--exists", element], QUERY_TIMEOUT).await.is_ok_and(|o| o.success())
            {
                return true;
            }
        }
        false
    };
    let (h264, aac) = tokio::join!(exists(&H264_GSTREAMER), exists(&AAC_GSTREAMER));
    Some(Codecs { h264, aac })
}

async fn ffmpeg() -> Option<Codecs> {
    which("ffmpeg")?;
    let out = run("ffmpeg", &["-hide_banner", "-decoders"], QUERY_TIMEOUT).await.ok()?;
    Some(parse_ffmpeg_decoders(&out.stdout))
}

fn prism_program(applications: &[PathBuf]) -> Option<PathBuf> {
    which("prism")
        .or_else(|| Path::new(PRISM_BINARY).is_file().then(|| PathBuf::from(PRISM_BINARY)))
        .or_else(|| applications.iter().map(|d| d.join(PRISM_DESKTOP)).find(|p| p.is_file()))
}

/// Looks at everything above. Never fails: what is missing is reported as
/// missing.
pub async fn detect() -> Status {
    let data = koon_sys::data_dir();
    let applications = [data.join("applications"), PathBuf::from("/usr/share/applications")];
    let (gstreamer, ffmpeg) = tokio::join!(gstreamer(), ffmpeg());
    Status {
        prism: prism_program(&applications),
        packaged_cef: Path::new(PRISM_CEF).is_file(),
        runtimes: find_runtimes(&data.join("prism/cef-runtime")),
        cdms: find_cdms(&cdm_roots(&data), cdm_platform()),
        gstreamer,
        ffmpeg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("koon-media-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, rel: &str, text: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn finds_modules_in_every_layout() {
        let tmp = Dir::new("cdm");
        let lib = "_platform_specific/linux_x64/libwidevinecdm.so";
        // Prism: versioned folders inside `WidevineCdm/`.
        tmp.file(&format!("prism/WidevineCdm/4.10.2891.0/{lib}"), "");
        tmp.file("prism/WidevineCdm/4.10.2891.0/manifest.json", r#"{"version": "4.10.2891.0"}"#);
        // Chrome: the module sits in the root itself.
        tmp.file(&format!("chrome/WidevineCdm/{lib}"), "");
        // Brave: `WidevineCdm/` inside the install folder.
        tmp.file(&format!("brave/WidevineCdm/{lib}"), "");
        // Not modules: wrong platform, library missing.
        tmp.file("old/WidevineCdm/_platform_specific/linux_arm64/libwidevinecdm.so", "");
        tmp.file("empty/WidevineCdm/manifest.json", "{}");

        let root = |p: &str| tmp.0.join(p);
        let roots = [
            root("prism/WidevineCdm"),
            root("chrome/WidevineCdm"),
            root("brave"),
            root("old"),
            root("empty"),
        ];
        let found = find_cdms(&roots, "linux_x64");
        let dirs: Vec<&Path> = found.iter().map(|c| c.dir.as_path()).collect();
        assert_eq!(
            dirs,
            [root("prism/WidevineCdm/4.10.2891.0"), root("chrome/WidevineCdm"), root("brave/WidevineCdm"),]
        );
        assert_eq!(found[0].version.as_deref(), Some("4.10.2891.0"));
        assert_eq!(found[1].version, None);
        // The same folder reached through two roots is listed once.
        let twice = find_cdms(&[root("brave"), root("brave/WidevineCdm")], "linux_x64");
        assert_eq!(twice.len(), 1);
        assert_eq!(find_cdms(&[root("missing")], "linux_x64"), []);
    }

    #[test]
    fn runtimes_need_a_cef_library() {
        let tmp = Dir::new("runtime");
        tmp.file("v1.2.0-abcd1234/libcef.so", "");
        tmp.file("v1.1.0-0000ffff/libcef.so", "");
        tmp.file("partial-download/readme", "");
        assert_eq!(find_runtimes(&tmp.0), ["v1.1.0-0000ffff", "v1.2.0-abcd1234"]);
        assert!(find_runtimes(&tmp.0.join("nope")).is_empty());
    }

    #[test]
    fn ffmpeg_decoder_list() {
        let full = " Decoders:\n V..... = Video\n ------\n V....D h264                 H.264 / AVC\n A....D aac                  AAC (Advanced Audio Coding)\n";
        assert_eq!(parse_ffmpeg_decoders(full), Codecs { h264: true, aac: true });
        // ffmpeg-free: no H.264 decoder of its own.
        let free = " V....D hevc                 HEVC\n A....D aac                  AAC\n A....D mp3 MP3\n";
        assert_eq!(parse_ffmpeg_decoders(free), Codecs { h264: false, aac: true });
        // The legend line has no decoder name of the right shape.
        assert_eq!(parse_ffmpeg_decoders(" V..... = Video\n"), Codecs::default());
        assert_eq!(parse_ffmpeg_decoders(""), Codecs::default());
    }

    #[test]
    fn ready_counts_what_is_available() {
        let mut status = Status::default();
        assert_eq!(status.ready(), 0);
        status.runtimes.push("v1-abcd1234".into());
        status.ffmpeg = Some(Codecs { h264: true, aac: false });
        assert_eq!(status.ready(), 1);
        status.gstreamer = Some(Codecs { h264: true, aac: true });
        status.cdms.push(Cdm { dir: "/x".into(), version: None });
        assert_eq!(status.ready(), 3);
    }

    #[test]
    fn module_search_starts_with_prism() {
        let roots = cdm_roots(Path::new("/home/u/.local/share"));
        assert_eq!(roots[0], Path::new("/home/u/.local/share/prism/WidevineCdm"));
        assert_eq!(roots.len(), 1 + SYSTEM_CDM_ROOTS.len());
    }
}
