//! Applying, saving and broadcasting the theme palette.

use std::path::{Path, PathBuf};
use std::time::Duration;

use koon_ipc::{ThemePalette, WallHandle};

use crate::palette;
use crate::setter::{self, Backend};

pub fn load() -> Option<ThemePalette> {
    koon_ui::load_palette()
}

pub fn to_json(palette: &ThemePalette) -> String {
    serde_json::to_string_pretty(palette).unwrap_or_default() + "\n"
}

/// Writes `~/.config/koon/theme.json`.
pub async fn save(palette: &ThemePalette) -> Result<(), String> {
    koon_sys::write_file(&koon_ui::accent::theme_file(), &to_json(palette)).await
}

/// The stock palette, keeping the current wallpaper.
pub fn reset_palette(current: Option<&ThemePalette>) -> ThemePalette {
    ThemePalette::koon_default(current.map(|p| p.wallpaper.clone()).unwrap_or_default())
}

/// Extracts the palette of an image off the async runtime.
pub async fn extract(path: PathBuf) -> Result<ThemePalette, String> {
    let wallpaper = path.to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || palette::from_path(&path))
        .await
        .map_err(|e| e.to_string())?
        .map(|p| p.to_theme(&wallpaper))
}

/// Outcome of [`apply_wallpaper`].
#[derive(Debug, Clone)]
pub struct Applied {
    pub palette: ThemePalette,
    /// Setting the wallpaper itself failed or no backend exists; the
    /// palette was still saved.
    pub warning: Option<String>,
}

/// Sets the wallpaper, extracts and saves its palette.
pub async fn apply_wallpaper(path: &Path, backend: Option<Backend>) -> Result<Applied, String> {
    if !path.is_file() {
        return Err(format!("{} does not exist", path.display()));
    }
    let palette = extract(path.to_path_buf()).await?;
    let warning = match backend {
        Some(b) => setter::apply(b, path).await.err().map(|e| format!("{}: {e}", b.name())),
        None => Some(setter::MISSING.to_owned()),
    };
    save(&palette).await?;
    Ok(Applied { palette, warning })
}

/// Broadcasts `palette` from a short-lived `org.koon.Wall` export (CLI modes).
/// When the GUI owns the name it relays the change from `theme.json` itself.
pub async fn broadcast(palette: ThemePalette) {
    let handle = WallHandle::serve(palette.clone()).await;
    if handle.is_active() {
        handle.publish_palette(palette).await;
        // Let the signal leave the socket before the connection drops.
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_keeps_wallpaper() {
        let current = ThemePalette {
            accent_hex: "#f97316".into(),
            surface_hex: "#1c1410".into(),
            bg_hex: "#120c08".into(),
            wallpaper: "/w/ember.png".into(),
        };
        let reset = reset_palette(Some(&current));
        assert!(reset.is_koon_default());
        assert_eq!(reset.accent_hex, "#38bdf8");
        assert_eq!(reset.wallpaper, "/w/ember.png");
        assert_eq!(reset_palette(None).wallpaper, "");
    }

    #[test]
    fn json_matches_koon_ui_parser() {
        let palette = ThemePalette {
            accent_hex: "#a855f7".into(),
            surface_hex: "#18122b".into(),
            bg_hex: "#0d0a18".into(),
            wallpaper: "/w/x.png".into(),
        };
        let json = to_json(&palette);
        assert!(json.contains("\"accent_hex\": \"#a855f7\""));
        assert_eq!(koon_ui::accent::parse_palette(&json), Some(palette));
    }

    #[tokio::test]
    async fn extract_from_file() {
        let dir = std::env::temp_dir().join(format!("koon-wall-extract-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("red.png");
        image::RgbImage::from_pixel(16, 16, image::Rgb([220, 30, 30])).save(&path).unwrap();
        let palette = extract(path.clone()).await.unwrap();
        assert_eq!(palette.wallpaper, path.to_string_lossy());
        assert!(!palette.is_koon_default());
        assert!(extract(dir.join("missing.png")).await.is_err());
        assert!(apply_wallpaper(&dir.join("missing.png"), None).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
