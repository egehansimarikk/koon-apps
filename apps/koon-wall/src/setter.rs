//! Applies wallpapers with swww (animated) or swaybg.

use std::path::Path;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Swww,
    Swaybg,
}

impl Backend {
    /// The best installed backend.
    pub fn detect() -> Option<Self> {
        if koon_sys::which("swww").is_some() {
            Some(Self::Swww)
        } else if koon_sys::which("swaybg").is_some() {
            Some(Self::Swaybg)
        } else {
            None
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Swww => "swww",
            Self::Swaybg => "swaybg",
        }
    }
}

/// Error shown when neither backend is installed.
pub const MISSING: &str =
    "No wallpaper tool found: install swww or swaybg. The accent palette was still applied.";

async fn swww_ready() -> bool {
    koon_sys::run("swww", &["query"], TIMEOUT).await.is_ok_and(|o| o.success())
}

/// Sets `path` as the wallpaper on all outputs.
pub async fn apply(backend: Backend, path: &Path) -> Result<(), String> {
    let path = path.to_str().ok_or("the wallpaper path is not valid UTF-8")?;
    match backend {
        Backend::Swww => {
            if !swww_ready().await {
                koon_sys::spawn_detached("swww-daemon", &[]).map_err(|e| e.to_string())?;
                let mut ready = false;
                for _ in 0..25 {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if swww_ready().await {
                        ready = true;
                        break;
                    }
                }
                if !ready {
                    return Err("swww-daemon did not start".into());
                }
            }
            koon_sys::run_ok(
                "swww",
                &[
                    "img",
                    path,
                    "--transition-type",
                    "grow",
                    "--transition-pos",
                    "center",
                    "--transition-fps",
                    "60",
                ],
                TIMEOUT,
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
        }
        Backend::Swaybg => {
            // swaybg has no IPC: replace the running instance.
            let _ = koon_sys::run("pkill", &["-x", "swaybg"], TIMEOUT).await;
            koon_sys::spawn_detached("swaybg", &["-m", "fill", "-i", path])
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
    }
}
