//! Instant replay: a background recording buffer whose last N seconds can be
//! saved on demand.
//!
//! * **gpu-screen-recorder** (preferred): native replay mode (`-r N`), hardware
//!   NVENC/VAAPI encoding, saved with `SIGUSR1`.
//! * **wf-recorder** (best-effort fallback): records into rolling 5-second
//!   segments via `ffmpeg -f segment`; saving concatenates the newest ones.
//!
//! The recorder is owned by `koon-capture --daemon`, which exports
//! `org.koon.Capture`. The GUI and CLI are clients of that service.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use chrono::NaiveDateTime;
use koon_ipc::zbus::{self, Connection};
use koon_ipc::{CaptureProxy, CaptureRequest, ReplayStatus};
use koon_sys::{home_dir, run, runtime_dir, which};
use tokio::process::{Child, Command};
use tokio::sync::OnceCell;
use tracing::{debug, warn};

use crate::shot::timestamped_path;

/// Length of a wf-recorder segment.
pub const SEGMENT_SECONDS: u32 = 5;
const SAVE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    GpuScreenRecorder,
    WfRecorder,
}

impl Backend {
    pub const fn name(self) -> &'static str {
        match self {
            Self::GpuScreenRecorder => "gpu-screen-recorder",
            Self::WfRecorder => "wf-recorder",
        }
    }

    /// Picks the best available backend.
    pub fn detect() -> Option<Self> {
        Self::detect_with(|p| which(p).is_some())
    }

    pub fn detect_with(has: impl Fn(&str) -> bool) -> Option<Self> {
        if has("gpu-screen-recorder") {
            Some(Self::GpuScreenRecorder)
        } else if has("wf-recorder") && has("ffmpeg") {
            Some(Self::WfRecorder)
        } else {
            None
        }
    }
}

/// Video encoder preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoder {
    /// Hardware encoding on whichever GPU drives the display.
    #[default]
    Auto,
    Nvenc,
    Vaapi,
    Software,
}

impl Encoder {
    /// Parses `KOON_CAPTURE_ENCODER` (`auto`, `nvenc`, `vaapi`, `cpu`).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" | "gpu" => Some(Self::Auto),
            "nvenc" | "nvidia" => Some(Self::Nvenc),
            "vaapi" => Some(Self::Vaapi),
            "cpu" | "software" | "x264" => Some(Self::Software),
            _ => None,
        }
    }

    fn from_env() -> Self {
        std::env::var("KOON_CAPTURE_ENCODER").ok().and_then(|v| Self::parse(&v)).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayConfig {
    pub seconds: u32,
    pub fps: u32,
    pub encoder: Encoder,
    /// Record desktop audio.
    pub audio: bool,
    /// VAAPI render node for wf-recorder, if present.
    pub vaapi_device: Option<PathBuf>,
}

impl ReplayConfig {
    pub fn new(seconds: u32) -> Self {
        let vaapi = Path::new("/dev/dri/renderD128");
        Self {
            seconds,
            fps: 60,
            encoder: Encoder::from_env(),
            audio: true,
            vaapi_device: vaapi.exists().then(|| vaapi.to_owned()),
        }
    }
}

/// `~/Videos/Clips`.
pub fn clips_dir() -> PathBuf {
    home_dir().join("Videos/Clips")
}

/// `Replay_2026-12-03_14-05-09.mp4` (wf-recorder backend; gpu-screen-recorder
/// names its own files).
pub fn clip_path(dir: &Path, now: NaiveDateTime, exists: impl Fn(&Path) -> bool) -> PathBuf {
    timestamped_path(dir, "Replay", "mp4", now, exists)
}

/// Arguments for gpu-screen-recorder in replay mode.
pub fn gsr_args(cfg: &ReplayConfig, out_dir: &Path) -> Vec<String> {
    let mut args: Vec<String> = ["-w", "screen", "-f"].map(str::to_owned).to_vec();
    args.push(cfg.fps.to_string());
    args.extend([
        "-r".into(),
        cfg.seconds.to_string(),
        "-c".into(),
        "mp4".into(),
        "-k".into(),
        "auto".into(),
    ]);
    args.extend(["-encoder".into(), if cfg.encoder == Encoder::Software { "cpu" } else { "gpu" }.into()]);
    if cfg.audio {
        args.extend(["-a".into(), "default_output".into()]);
    }
    args.extend(["-o".into(), out_dir.to_string_lossy().into_owned()]);
    args
}

/// Arguments for wf-recorder (output appended by the segment pipeline).
pub fn wf_args(cfg: &ReplayConfig) -> Vec<String> {
    let mut args = vec!["-r".to_owned(), cfg.fps.to_string()];
    let vaapi = cfg.vaapi_device.as_deref();
    match (cfg.encoder, vaapi) {
        (Encoder::Nvenc, _) => args.extend(["-c".into(), "h264_nvenc".into()]),
        (Encoder::Vaapi | Encoder::Auto, Some(dev)) => {
            args.extend(["-c".into(), "h264_vaapi".into(), "-d".into(), dev.to_string_lossy().into_owned()]);
        }
        _ => args.extend(["-c".into(), "libx264".into(), "-p".into(), "preset=veryfast".into()]),
    }
    if cfg.audio {
        args.push("--audio=@DEFAULT_MONITOR@".into());
    }
    args
}

/// Number of rolling segments kept on disk for a buffer of `seconds`.
pub fn segment_wrap(seconds: u32) -> u32 {
    seconds.div_ceil(SEGMENT_SECONDS) + 2
}

/// `sh -c` pipeline: wf-recorder → ffmpeg segment muxer. wf-recorder args are
/// passed as positional parameters so no quoting is needed.
const WF_PIPELINE: &str = r#"wf-recorder "$@" -m matroska -f /dev/stdout | ffmpeg -nostdin -loglevel error -i pipe:0 -c copy -f segment -segment_time "$KOON_SEG_TIME" -segment_wrap "$KOON_SEG_WRAP" -reset_timestamps 1 "$KOON_SEG_DIR/seg%03d.mkv""#;

/// The segments to concatenate: the newest `ceil(seconds/segment)+1`, oldest first.
pub fn pick_segments(mut segments: Vec<(PathBuf, SystemTime)>, seconds: u32) -> Vec<PathBuf> {
    segments.sort_by_key(|(_, t)| *t);
    let keep = (seconds.div_ceil(SEGMENT_SECONDS) + 1) as usize;
    let skip = segments.len().saturating_sub(keep);
    segments.into_iter().skip(skip).map(|(p, _)| p).collect()
}

/// ffmpeg concat-demuxer list file contents.
pub fn concat_list(paths: &[PathBuf]) -> String {
    paths.iter().map(|p| format!("file '{}'\n", p.to_string_lossy().replace('\'', r"'\''"))).collect()
}

async fn send_signal(signal: &str, target: &str) -> Result<(), String> {
    let out =
        run("kill", &[signal, "--", target], Duration::from_secs(5)).await.map_err(|e| e.to_string())?;
    if out.success() { Ok(()) } else { Err(format!("kill {signal} {target}: {}", out.detail())) }
}

async fn list_files(dir: &Path, ext: &str) -> Vec<(PathBuf, SystemTime)> {
    let mut out = Vec::new();
    let Ok(mut rd) = tokio::fs::read_dir(dir).await else { return out };
    while let Ok(Some(entry)) = rd.next_entry().await {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == ext)
            && let Ok(meta) = entry.metadata().await
        {
            out.push((path, meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
        }
    }
    out
}

/// A running replay buffer. Dropping it kills the whole process group.
pub struct Recorder {
    child: Option<Child>,
    pgid: Option<u32>,
    pub backend: Backend,
    pub cfg: ReplayConfig,
    out_dir: PathBuf,
    seg_dir: PathBuf,
    log_path: PathBuf,
}

impl Recorder {
    /// Spawns the recorder and checks it survives start-up.
    pub async fn start(backend: Backend, cfg: ReplayConfig) -> Result<Self, String> {
        let out_dir = clips_dir();
        let work = runtime_dir().join("koon-capture");
        let seg_dir = work.join("segments");
        tokio::fs::create_dir_all(&out_dir).await.map_err(|e| format!("{}: {e}", out_dir.display()))?;
        tokio::fs::create_dir_all(&seg_dir).await.map_err(|e| format!("{}: {e}", seg_dir.display()))?;
        for (old, _) in list_files(&seg_dir, "mkv").await {
            let _ = tokio::fs::remove_file(old).await;
        }
        let log_path = work.join("recorder.log");
        let log = std::fs::File::create(&log_path).map_err(|e| format!("{}: {e}", log_path.display()))?;

        let mut cmd = match backend {
            Backend::GpuScreenRecorder => {
                let mut c = Command::new("gpu-screen-recorder");
                c.args(gsr_args(&cfg, &out_dir));
                c
            }
            Backend::WfRecorder => {
                let mut c = Command::new("sh");
                c.arg("-c")
                    .arg(WF_PIPELINE)
                    .arg("sh")
                    .args(wf_args(&cfg))
                    .env("KOON_SEG_TIME", SEGMENT_SECONDS.to_string())
                    .env("KOON_SEG_WRAP", segment_wrap(cfg.seconds).to_string())
                    .env("KOON_SEG_DIR", &seg_dir);
                c
            }
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .process_group(0)
            .kill_on_drop(true);
        debug!("starting {} replay buffer ({} s)", backend.name(), cfg.seconds);
        let child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("`{}` is not installed", backend.name()),
            _ => format!("failed to start {}: {e}", backend.name()),
        })?;
        let pgid = child.id();
        let mut rec = Self { child: Some(child), pgid, backend, cfg, out_dir, seg_dir, log_path };

        // Most configuration errors (no portal, bad encoder) fail fast.
        tokio::time::sleep(Duration::from_millis(800)).await;
        if !rec.alive() {
            let log = tokio::fs::read_to_string(&rec.log_path).await.unwrap_or_default();
            let tail: Vec<&str> = log.lines().rev().take(3).collect();
            let detail = tail.into_iter().rev().collect::<Vec<_>>().join(" / ");
            return Err(format!("{} exited during start-up: {detail}", backend.name()));
        }
        Ok(rec)
    }

    pub fn alive(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    /// Saves the buffer and returns the clip path.
    pub async fn save(&self) -> Result<PathBuf, String> {
        match self.backend {
            Backend::GpuScreenRecorder => self.save_gsr().await,
            Backend::WfRecorder => self.save_segments().await,
        }
    }

    async fn save_gsr(&self) -> Result<PathBuf, String> {
        let pid = self.pgid.ok_or("recorder is not running")?;
        let before: Vec<PathBuf> =
            list_files(&self.out_dir, "mp4").await.into_iter().map(|(p, _)| p).collect();
        send_signal("-USR1", &pid.to_string()).await?;
        // Wait for a new file whose size has stopped changing.
        let deadline = tokio::time::Instant::now() + SAVE_TIMEOUT;
        let mut last: Option<(PathBuf, u64)> = None;
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let mut new: Vec<_> = list_files(&self.out_dir, "mp4")
                .await
                .into_iter()
                .filter(|(p, _)| !before.contains(p))
                .collect();
            new.sort_by_key(|(_, t)| *t);
            let Some((path, _)) = new.pop() else { continue };
            let size = tokio::fs::metadata(&path).await.map(|m| m.len()).unwrap_or(0);
            if size > 0 && last.as_ref() == Some(&(path.clone(), size)) {
                return Ok(path);
            }
            last = Some((path, size));
        }
        last.map(|(p, _)| p).ok_or_else(|| "gpu-screen-recorder did not write a clip".into())
    }

    async fn save_segments(&self) -> Result<PathBuf, String> {
        let segments = pick_segments(list_files(&self.seg_dir, "mkv").await, self.cfg.seconds);
        if segments.is_empty() {
            return Err("the replay buffer is still empty".into());
        }
        let list = self.seg_dir.join("concat.txt");
        tokio::fs::write(&list, concat_list(&segments)).await.map_err(|e| e.to_string())?;
        let out = clip_path(&self.out_dir, chrono::Local::now().naive_local(), |p| p.exists());
        let (list_s, out_s) = (list.to_string_lossy().into_owned(), out.to_string_lossy().into_owned());
        let res = run(
            "ffmpeg",
            &[
                "-nostdin",
                "-loglevel",
                "error",
                "-f",
                "concat",
                "-safe",
                "0",
                "-i",
                &list_s,
                "-c",
                "copy",
                &out_s,
            ],
            SAVE_TIMEOUT,
        )
        .await
        .map_err(|e| e.to_string())?;
        if !res.success() {
            return Err(format!("ffmpeg concat failed: {}", res.detail()));
        }
        Ok(out)
    }

    /// Stops gracefully (SIGINT to the process group), then forcefully.
    pub async fn stop(mut self) {
        let Some(mut child) = self.child.take() else { return };
        if let Some(pgid) = self.pgid.take() {
            let _ = send_signal("-INT", &format!("-{pgid}")).await;
        }
        if tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
            warn!("recorder did not stop on SIGINT; killing");
            let _ = child.kill().await;
        }
        let _ = tokio::fs::remove_dir_all(&self.seg_dir).await;
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // Ensure pipeline children (wf-recorder | ffmpeg) die with us.
        if let Some(pgid) = self.pgid {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", "--", &format!("-{pgid}")])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

// ---------------------------------------------------------------------------
// Client side (GUI / CLI)
// ---------------------------------------------------------------------------

static SESSION: OnceCell<Connection> = OnceCell::const_new();

async fn proxy() -> Result<CaptureProxy<'static>, String> {
    let conn = SESSION.get_or_try_init(Connection::session).await.map_err(|e| format!("session bus: {e}"))?;
    CaptureProxy::builder(conn)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(|e| e.to_string())
}

/// Current replay status from the daemon; `None` if it is not running.
pub async fn status() -> Option<ReplayStatus> {
    proxy().await.ok()?.get_status().await.ok()
}

fn fdo_message(err: zbus::Error) -> String {
    match err {
        zbus::Error::MethodError(_, Some(msg), _) => msg,
        zbus::Error::FDO(e) => match *e {
            zbus::fdo::Error::Failed(msg) => msg,
            other => other.to_string(),
        },
        other => other.to_string(),
    }
}

/// Sends a request to the running daemon.
pub async fn control(req: CaptureRequest) -> Result<(), String> {
    let p = proxy().await?;
    match req {
        CaptureRequest::SaveReplay => p.save_replay().await,
        CaptureRequest::StartReplay(s) => p.start_replay(s).await,
        CaptureRequest::StopReplay => p.stop_replay().await,
    }
    .map_err(fdo_message)
}

/// Launches `koon-capture --daemon <seconds>` detached from this process.
pub fn spawn_daemon(seconds: u32) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = std::process::Command::new(exe);
    std::os::unix::process::CommandExt::process_group(&mut child, 0);
    let mut child = child
        .args(["--daemon", &seconds.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to start the replay daemon: {e}"))?;
    // Reap it if it ever exits while we are still alive.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Starts the replay buffer, launching the daemon if necessary, and waits
/// until it reports itself active.
pub async fn ensure_started(seconds: u32) -> Result<ReplayStatus, String> {
    if status().await.is_some() {
        control(CaptureRequest::StartReplay(seconds)).await?;
    } else {
        spawn_daemon(seconds)?;
    }
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Some(s) = status().await
            && s.active
            && s.seconds == seconds
        {
            return Ok(s);
        }
    }
    Err("the replay buffer did not start — run `koon-capture --daemon 30` in a terminal to see why".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn cfg(seconds: u32) -> ReplayConfig {
        ReplayConfig { seconds, fps: 60, encoder: Encoder::Auto, audio: true, vaapi_device: None }
    }

    #[test]
    fn gsr_arguments() {
        let args = gsr_args(&cfg(30), Path::new("/home/u/Videos/Clips"));
        assert_eq!(
            args.join(" "),
            "-w screen -f 60 -r 30 -c mp4 -k auto -encoder gpu -a default_output -o /home/u/Videos/Clips"
        );
        let soft = ReplayConfig { encoder: Encoder::Software, audio: false, ..cfg(60) };
        let args = gsr_args(&soft, Path::new("/c")).join(" ");
        assert!(args.contains("-r 60") && args.contains("-encoder cpu") && !args.contains("-a "));
    }

    #[test]
    fn wf_arguments() {
        let vaapi = ReplayConfig { vaapi_device: Some("/dev/dri/renderD128".into()), ..cfg(15) };
        assert_eq!(
            wf_args(&vaapi).join(" "),
            "-r 60 -c h264_vaapi -d /dev/dri/renderD128 --audio=@DEFAULT_MONITOR@"
        );
        let nv = ReplayConfig { encoder: Encoder::Nvenc, audio: false, ..vaapi.clone() };
        assert_eq!(wf_args(&nv).join(" "), "-r 60 -c h264_nvenc");
        assert!(wf_args(&cfg(15)).join(" ").contains("-c libx264"));
    }

    #[test]
    fn segments() {
        assert_eq!(segment_wrap(15), 5);
        assert_eq!(segment_wrap(30), 8);
        assert_eq!(segment_wrap(60), 14);
        let t = |s| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
        let segs: Vec<_> =
            (0..8).map(|i| (PathBuf::from(format!("seg{:03}.mkv", (i + 5) % 8)), t(i))).collect();
        let picked = pick_segments(segs, 15);
        assert_eq!(picked, ["seg001.mkv", "seg002.mkv", "seg003.mkv", "seg004.mkv"].map(PathBuf::from));
        assert!(pick_segments(Vec::new(), 30).is_empty());
        assert_eq!(
            concat_list(&[PathBuf::from("/r/a.mkv"), PathBuf::from("/r/it's.mkv")]),
            "file '/r/a.mkv'\nfile '/r/it'\\''s.mkv'\n"
        );
    }

    #[test]
    fn clip_names() {
        let now = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap().and_hms_opt(3, 4, 5).unwrap();
        let dir = Path::new("/v");
        assert_eq!(clip_path(dir, now, |_| false), Path::new("/v/Replay_2026-01-02_03-04-05.mp4"));
        assert_eq!(
            clip_path(dir, now, |p| p.ends_with("Replay_2026-01-02_03-04-05.mp4")),
            Path::new("/v/Replay_2026-01-02_03-04-05-1.mp4")
        );
    }

    #[test]
    fn encoder_names() {
        assert_eq!(Encoder::parse("NVENC"), Some(Encoder::Nvenc));
        assert_eq!(Encoder::parse("vaapi"), Some(Encoder::Vaapi));
        assert_eq!(Encoder::parse("cpu"), Some(Encoder::Software));
        assert_eq!(Encoder::parse(""), Some(Encoder::Auto));
        assert_eq!(Encoder::parse("quantum"), None);
    }

    #[test]
    fn backend_detection() {
        assert_eq!(Backend::detect_with(|_| true), Some(Backend::GpuScreenRecorder));
        assert_eq!(Backend::detect_with(|p| p != "gpu-screen-recorder"), Some(Backend::WfRecorder));
        assert_eq!(Backend::detect_with(|p| p == "wf-recorder"), None);
        assert_eq!(Backend::detect_with(|_| false), None);
    }

    #[tokio::test]
    async fn recorder_drop_kills_process_group() {
        // Stand-in for a recorder pipeline: a shell with a sleeping child.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30 & wait"]).process_group(0).kill_on_drop(true);
        let child = cmd.spawn().unwrap();
        let pgid = child.id();
        let rec = Recorder {
            child: Some(child),
            pgid,
            backend: Backend::WfRecorder,
            cfg: cfg(15),
            out_dir: PathBuf::new(),
            seg_dir: PathBuf::from("/nonexistent"),
            log_path: PathBuf::new(),
        };
        drop(rec);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let alive =
            run("kill", &["-0", "--", &format!("-{}", pgid.unwrap())], Duration::from_secs(2)).await.unwrap();
        assert!(!alive.success(), "process group still alive");
    }
}
