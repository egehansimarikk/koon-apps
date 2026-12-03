//! Wayland screenshots via `grim` / `slurp` / `wl-copy`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use chrono::NaiveDateTime;
use koon_sys::{SysError, home_dir, run, which};
use serde_json::Value;
use tokio::process::Command;

use crate::cli::ShotKind;

const TOOL_TIMEOUT: Duration = Duration::from_secs(10);
/// Region selection waits for the user.
const SELECT_TIMEOUT: Duration = Duration::from_secs(300);

/// Optional tools, probed once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tools {
    pub grim: bool,
    pub slurp: bool,
    pub wl_copy: bool,
    pub notify_send: bool,
}

impl Tools {
    pub fn detect() -> Self {
        Self {
            grim: which("grim").is_some(),
            slurp: which("slurp").is_some(),
            wl_copy: which("wl-copy").is_some(),
            notify_send: which("notify-send").is_some(),
        }
    }

    /// The tool a capture mode is missing, if any.
    pub fn missing_for(self, kind: ShotKind, compositor: Compositor) -> Option<&'static str> {
        if !self.grim {
            return Some("grim");
        }
        match kind {
            ShotKind::Region if !self.slurp => Some("slurp"),
            ShotKind::Window => compositor.ipc_tool().filter(|t| which(t).is_none()),
            _ => None,
        }
    }
}

/// Compositors whose IPC can report the focused window's geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compositor {
    Hyprland,
    Sway,
    Niri,
    Unknown,
}

impl Compositor {
    /// Detects the running compositor from its IPC environment variables.
    pub fn detect_with(env: impl Fn(&str) -> Option<String>) -> Self {
        let set = |k: &str| env(k).is_some_and(|v| !v.is_empty());
        if set("HYPRLAND_INSTANCE_SIGNATURE") {
            Self::Hyprland
        } else if set("NIRI_SOCKET") {
            Self::Niri
        } else if set("SWAYSOCK") {
            Self::Sway
        } else {
            Self::Unknown
        }
    }

    pub fn detect() -> Self {
        Self::detect_with(|k| std::env::var(k).ok())
    }

    pub fn ipc_tool(self) -> Option<&'static str> {
        match self {
            Self::Hyprland => Some("hyprctl"),
            Self::Sway => Some("swaymsg"),
            Self::Niri => Some("niri"),
            Self::Unknown => None,
        }
    }

    pub fn supports_window(self) -> bool {
        self != Self::Unknown
    }
}

/// A rectangle in the compositor's global logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl fmt::Display for Geometry {
    /// The `X,Y WxH` format understood by `grim -g` and printed by `slurp`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{} {}x{}", self.x, self.y, self.w, self.h)
    }
}

impl Geometry {
    fn new(x: f64, y: f64, w: f64, h: f64) -> Option<Self> {
        (w >= 1.0 && h >= 1.0).then(|| Self {
            x: x.round() as i32,
            y: y.round() as i32,
            w: w.round() as u32,
            h: h.round() as u32,
        })
    }
}

/// Parses `slurp` output (`"10,20 300x200"`).
pub fn parse_slurp(out: &str) -> Option<Geometry> {
    let (pos, size) = out.trim().split_once(' ')?;
    let (x, y) = pos.split_once(',')?;
    let (w, h) = size.split_once('x')?;
    Geometry::new(x.parse().ok()?, y.parse().ok()?, w.parse().ok()?, h.parse().ok()?)
}

fn pair(v: &Value) -> Option<(f64, f64)> {
    Some((v.get(0)?.as_f64()?, v.get(1)?.as_f64()?))
}

/// Parses `hyprctl activewindow -j`.
pub fn parse_hyprland_active(json: &str) -> Option<Geometry> {
    let v: Value = serde_json::from_str(json).ok()?;
    let (x, y) = pair(v.get("at")?)?;
    let (w, h) = pair(v.get("size")?)?;
    Geometry::new(x, y, w, h)
}

/// Parses `swaymsg -t get_tree`, returning the focused view's rect.
pub fn parse_sway_focused(json: &str) -> Option<Geometry> {
    fn find(node: &Value) -> Option<Geometry> {
        let is_view = node.get("pid").is_some() || node.get("app_id").is_some_and(|a| !a.is_null());
        if node.get("focused").and_then(Value::as_bool) == Some(true) && is_view {
            let r = node.get("rect")?;
            return Geometry::new(
                r.get("x")?.as_f64()?,
                r.get("y")?.as_f64()?,
                r.get("width")?.as_f64()?,
                r.get("height")?.as_f64()?,
            );
        }
        ["nodes", "floating_nodes"].iter().filter_map(|k| node.get(*k)?.as_array()).flatten().find_map(find)
    }
    find(&serde_json::from_str(json).ok()?)
}

/// Parses `niri msg -j focused-window` + `niri msg -j focused-output`.
///
/// Requires niri ≥ 25.08, which reports window layout positions.
pub fn parse_niri_focused(window_json: &str, output_json: &str) -> Option<Geometry> {
    let win: Value = serde_json::from_str(window_json).ok()?;
    let out: Value = serde_json::from_str(output_json).ok()?;
    let layout = win.get("layout")?;
    let (tx, ty) = pair(layout.get("tile_pos_in_workspace_view")?)?;
    let (ox, oy) = layout.get("window_offset_in_tile").and_then(pair).unwrap_or((0.0, 0.0));
    let (w, h) = pair(layout.get("window_size")?)?;
    let logical = out.get("logical")?;
    let (lx, ly) = (logical.get("x")?.as_f64()?, logical.get("y")?.as_f64()?);
    Geometry::new(lx + tx + ox, ly + ty + oy, w, h)
}

/// `~/Pictures/Screenshots`.
pub fn screenshot_dir() -> PathBuf {
    home_dir().join("Pictures/Screenshots")
}

/// Builds a timestamped path in `dir`, adding `-1`, `-2`, … if taken.
pub fn timestamped_path(
    dir: &Path,
    prefix: &str,
    ext: &str,
    now: NaiveDateTime,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    let stem = format!("{prefix}_{}", now.format("%Y-%m-%d_%H-%M-%S"));
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 1;
    while exists(&path) {
        path = dir.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    path
}

/// `Screenshot_2026-12-03_14-05-09.png`.
pub fn screenshot_path(dir: &Path, now: NaiveDateTime, exists: impl Fn(&Path) -> bool) -> PathBuf {
    timestamped_path(dir, "Screenshot", "png", now, exists)
}

/// Arguments for `grim`.
pub fn grim_args(geometry: Option<Geometry>, path: &Path) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(g) = geometry {
        args.extend(["-g".to_owned(), g.to_string()]);
    }
    args.push(path.to_string_lossy().into_owned());
    args
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShotError {
    #[error("selection cancelled")]
    Cancelled,
    #[error("`{0}` is not installed")]
    MissingTool(&'static str),
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Failed(String),
}

impl From<SysError> for ShotError {
    fn from(e: SysError) -> Self {
        Self::Failed(e.to_string())
    }
}

async fn select_region() -> Result<Geometry, ShotError> {
    let out = run("slurp", &[], SELECT_TIMEOUT).await?;
    if !out.success() {
        // slurp exits 1 when the selection is cancelled with Escape.
        return Err(ShotError::Cancelled);
    }
    parse_slurp(&out.stdout)
        .ok_or_else(|| ShotError::Failed(format!("unexpected slurp output: {}", out.stdout.trim())))
}

async fn json_of(program: &str, args: &[&str]) -> Result<String, ShotError> {
    let out = run(program, args, TOOL_TIMEOUT).await?;
    if out.success() {
        Ok(out.stdout)
    } else {
        Err(ShotError::Failed(format!("`{program}` failed: {}", out.detail())))
    }
}

async fn focused_window(compositor: Compositor) -> Result<Geometry, ShotError> {
    let none = || ShotError::Failed("no focused window".into());
    match compositor {
        Compositor::Hyprland => {
            parse_hyprland_active(&json_of("hyprctl", &["activewindow", "-j"]).await?).ok_or_else(none)
        }
        Compositor::Sway => {
            parse_sway_focused(&json_of("swaymsg", &["-t", "get_tree", "-r"]).await?).ok_or_else(none)
        }
        Compositor::Niri => {
            let (win, out) = tokio::join!(
                json_of("niri", &["msg", "-j", "focused-window"]),
                json_of("niri", &["msg", "-j", "focused-output"])
            );
            let (win, out) = (win?, out?);
            if win.trim() == "null" {
                return Err(none());
            }
            parse_niri_focused(&win, &out).ok_or_else(|| {
                ShotError::Unsupported(
                    "this niri version does not report window positions (needs ≥ 25.08)".into(),
                )
            })
        }
        Compositor::Unknown => {
            Err(ShotError::Unsupported("Active-window capture needs Hyprland, Sway or niri".into()))
        }
    }
}

/// Copies a PNG to the Wayland clipboard.
pub async fn copy_to_clipboard(path: &Path) -> Result<(), ShotError> {
    let file =
        std::fs::File::open(path).map_err(|e| ShotError::Failed(format!("{}: {e}", path.display())))?;
    let status = Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(Stdio::from(file))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match tokio::time::timeout(TOOL_TIMEOUT, status).await {
        Ok(Ok(s)) if s.success() => Ok(()),
        Ok(Ok(s)) => Err(ShotError::Failed(format!("wl-copy exited with {}", s.code().unwrap_or(-1)))),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Err(ShotError::MissingTool("wl-copy")),
        Ok(Err(e)) => Err(ShotError::Failed(format!("wl-copy: {e}"))),
        Err(_) => Err(ShotError::Failed("wl-copy timed out".into())),
    }
}

/// Outcome of a successful capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub path: PathBuf,
    /// `Some(err)` if saving worked but copying to the clipboard did not.
    pub clipboard_error: Option<String>,
    pub copied: bool,
}

/// Takes a screenshot, saves it under [`screenshot_dir`] and optionally
/// copies it to the clipboard.
pub async fn take(
    kind: ShotKind,
    clipboard: bool,
    tools: Tools,
    compositor: Compositor,
) -> Result<Shot, ShotError> {
    if let Some(tool) = tools.missing_for(kind, compositor) {
        return Err(ShotError::MissingTool(tool));
    }
    let geometry = match kind {
        ShotKind::Fullscreen => None,
        ShotKind::Region => Some(select_region().await?),
        ShotKind::Window => Some(focused_window(compositor).await?),
    };
    let dir = screenshot_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| ShotError::Failed(format!("{}: {e}", dir.display())))?;
    let path = screenshot_path(&dir, chrono::Local::now().naive_local(), |p| p.exists());
    let args = grim_args(geometry, &path);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run("grim", &args, TOOL_TIMEOUT).await?;
    if !out.success() {
        return Err(ShotError::Failed(format!("grim failed: {}", out.detail())));
    }

    let mut shot = Shot { path, clipboard_error: None, copied: false };
    if clipboard {
        if !tools.wl_copy {
            shot.clipboard_error = Some("wl-copy is not installed".into());
        } else {
            match copy_to_clipboard(&shot.path).await {
                Ok(()) => shot.copied = true,
                Err(e) => shot.clipboard_error = Some(e.to_string()),
            }
        }
    }
    Ok(shot)
}

/// Fire-and-forget desktop notification (ignored when unavailable).
pub async fn notify(tools: Tools, summary: &str, body: &str) {
    if tools.notify_send {
        let _ = run(
            "notify-send",
            &["--app-name=Kōon Capture", "--icon=camera-photo", summary, body],
            TOOL_TIMEOUT,
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn t() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 3).unwrap().and_hms_opt(14, 5, 9).unwrap()
    }

    #[test]
    fn screenshot_filenames() {
        let dir = Path::new("/home/u/Pictures/Screenshots");
        assert_eq!(
            screenshot_path(dir, t(), |_| false),
            Path::new("/home/u/Pictures/Screenshots/Screenshot_2026-12-03_14-05-09.png")
        );
        let taken = [
            dir.join("Screenshot_2026-12-03_14-05-09.png"),
            dir.join("Screenshot_2026-12-03_14-05-09-1.png"),
        ];
        assert_eq!(
            screenshot_path(dir, t(), |p| taken.iter().any(|x| x == p)),
            dir.join("Screenshot_2026-12-03_14-05-09-2.png")
        );
    }

    #[test]
    fn grim_arguments() {
        let p = Path::new("/tmp/a.png");
        assert_eq!(grim_args(None, p), ["/tmp/a.png"]);
        let g = Geometry { x: -1920, y: 0, w: 800, h: 600 };
        assert_eq!(grim_args(Some(g), p), ["-g", "-1920,0 800x600", "/tmp/a.png"]);
    }

    #[test]
    fn slurp_parsing() {
        assert_eq!(parse_slurp("10,20 300x200\n"), Some(Geometry { x: 10, y: 20, w: 300, h: 200 }));
        assert_eq!(parse_slurp("-5,0 1x1"), Some(Geometry { x: -5, y: 0, w: 1, h: 1 }));
        assert_eq!(parse_slurp("10,20 0x0"), None);
        assert_eq!(parse_slurp("garbage"), None);
    }

    #[test]
    fn hyprland_parsing() {
        let json = r#"{"address":"0x1","mapped":true,"at":[1930,60],"size":[1280,720],"workspace":{"id":1},"title":"x"}"#;
        assert_eq!(parse_hyprland_active(json), Some(Geometry { x: 1930, y: 60, w: 1280, h: 720 }));
        assert_eq!(parse_hyprland_active("{}"), None);
        assert_eq!(parse_hyprland_active("Invalid"), None);
    }

    #[test]
    fn sway_parsing() {
        let json = r#"{"id":1,"type":"root","focused":false,"rect":{"x":0,"y":0,"width":3840,"height":1080},"nodes":[
            {"id":2,"type":"output","focused":false,"rect":{"x":0,"y":0,"width":1920,"height":1080},"nodes":[
              {"id":3,"type":"workspace","focused":false,"rect":{"x":0,"y":0,"width":1920,"height":1080},"nodes":[
                {"id":4,"type":"con","focused":false,"pid":10,"app_id":"foot","rect":{"x":0,"y":0,"width":960,"height":1080},"nodes":[]}
              ],"floating_nodes":[
                {"id":5,"type":"floating_con","focused":true,"pid":11,"app_id":"mpv","rect":{"x":100,"y":200,"width":640,"height":360},"nodes":[]}
              ]}
            ]}
        ]}"#;
        assert_eq!(parse_sway_focused(json), Some(Geometry { x: 100, y: 200, w: 640, h: 360 }));
        // A focused workspace (no window) yields nothing.
        let empty = r#"{"type":"root","focused":false,"nodes":[{"type":"workspace","focused":true,"rect":{"x":0,"y":0,"width":10,"height":10},"nodes":[]}]}"#;
        assert_eq!(parse_sway_focused(empty), None);
    }

    #[test]
    fn niri_parsing() {
        let win = r#"{"id":12,"title":"t","app_id":"kitty","is_focused":true,"layout":{
            "pos_in_scrolling_layout":[1,1],"tile_size":[964.0,1056.0],"window_size":[960,1052],
            "tile_pos_in_workspace_view":[16.0,12.0],"window_offset_in_tile":[2.0,2.0]}}"#;
        let out = r#"{"name":"DP-1","logical":{"x":1920,"y":0,"width":2560,"height":1440,"scale":1.0,"transform":"Normal"}}"#;
        assert_eq!(parse_niri_focused(win, out), Some(Geometry { x: 1938, y: 14, w: 960, h: 1052 }));
        let old = r#"{"id":12,"title":"t","app_id":"kitty","is_focused":true}"#;
        assert_eq!(parse_niri_focused(old, out), None);
        let offscreen = win.replace("[16.0,12.0]", "null");
        assert_eq!(parse_niri_focused(&offscreen, out), None);
    }

    #[test]
    fn compositor_detection() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).to_owned())
        };
        assert_eq!(
            Compositor::detect_with(env(&[("HYPRLAND_INSTANCE_SIGNATURE", "abc")])),
            Compositor::Hyprland
        );
        assert_eq!(Compositor::detect_with(env(&[("SWAYSOCK", "/run/sway.sock")])), Compositor::Sway);
        assert_eq!(
            Compositor::detect_with(env(&[("SWAYSOCK", "/x"), ("NIRI_SOCKET", "/y")])),
            Compositor::Niri
        );
        assert_eq!(Compositor::detect_with(env(&[("HYPRLAND_INSTANCE_SIGNATURE", "")])), Compositor::Unknown);
        assert!(!Compositor::Unknown.supports_window());
    }

    #[test]
    fn missing_tools() {
        let none = Tools::default();
        assert_eq!(none.missing_for(ShotKind::Fullscreen, Compositor::Unknown), Some("grim"));
        let grim = Tools { grim: true, ..none };
        assert_eq!(grim.missing_for(ShotKind::Fullscreen, Compositor::Unknown), None);
        assert_eq!(grim.missing_for(ShotKind::Region, Compositor::Unknown), Some("slurp"));
        assert_eq!(grim.missing_for(ShotKind::Window, Compositor::Unknown), None);
    }
}
