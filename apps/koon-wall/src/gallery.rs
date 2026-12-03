//! Wallpaper discovery, thumbnails and imports.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Kōon's bundled wallpapers.
pub const SYSTEM_DIR: &str = "/usr/share/wallpapers/koon";
/// How deep to look below a wallpaper directory (KDE-style packages keep
/// images in `<name>/contents/images/`).
const MAX_DEPTH: usize = 3;
pub const EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
/// Thumbnail bounding box.
pub const THUMB_SIZE: (u32, u32) = (360, 240);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Wallpaper {
    pub path: PathBuf,
    pub name: String,
}

/// `~/Pictures/Wallpapers`.
pub fn user_dir() -> PathBuf {
    koon_sys::home_dir().join("Pictures/Wallpapers")
}

pub fn default_dirs() -> Vec<PathBuf> {
    vec![PathBuf::from(SYSTEM_DIR), user_dir()]
}

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

fn display_name(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("wallpaper");
    // KDE packages: use the package directory name instead of "1920x1080".
    let generic = stem.chars().all(|c| c.is_ascii_digit() || c == 'x');
    let name = if generic {
        path.ancestors().nth(3).and_then(|p| p.file_name()).and_then(|s| s.to_str()).unwrap_or(stem)
    } else {
        stem
    };
    name.replace(['_', '-'], " ")
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && depth < MAX_DEPTH {
            walk(&path, depth + 1, out);
        } else if (kind.is_file() || kind.is_symlink()) && is_image(&path) {
            out.push(path);
        }
    }
}

/// Finds wallpapers in `dirs`, deduplicated by canonical path, sorted by name.
pub fn scan(dirs: &[PathBuf]) -> Vec<Wallpaper> {
    let mut paths = Vec::new();
    for dir in dirs {
        walk(dir, 0, &mut paths);
    }
    let mut seen = HashSet::new();
    let mut found: Vec<Wallpaper> = paths
        .into_iter()
        .filter(|p| seen.insert(std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())))
        .map(|path| Wallpaper { name: display_name(&path), path })
        .collect();
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.path.cmp(&b.path)));
    found
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Cache path of `path`'s thumbnail; changes when the file is modified.
pub fn thumbnail_path(cache: &Path, path: &Path) -> PathBuf {
    let mtime = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let key = format!("{}:{mtime}", path.display());
    cache.join(format!("{:016x}.png", fnv1a(key.as_bytes())))
}

/// `~/.cache/koon-wall/thumbs`.
pub fn thumb_cache() -> PathBuf {
    koon_sys::cache_dir().join("koon-wall/thumbs")
}

/// Returns the cached thumbnail, generating it if needed (blocking).
pub fn ensure_thumbnail(cache: &Path, path: &Path) -> Result<PathBuf, String> {
    let thumb = thumbnail_path(cache, path);
    if thumb.exists() {
        return Ok(thumb);
    }
    let image = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| format!("{}: {e}", path.display()))?
        .decode()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let small = if image.width() > THUMB_SIZE.0 || image.height() > THUMB_SIZE.1 {
        image.thumbnail(THUMB_SIZE.0, THUMB_SIZE.1)
    } else {
        image
    };
    small
        .to_rgb8()
        .save_with_format(&thumb, image::ImageFormat::Png)
        .map_err(|e| format!("{}: {e}", thumb.display()))?;
    Ok(thumb)
}

/// A free destination for `file_name` in `dir` (`name-1.png`, … on clashes).
pub fn unique_destination(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(file_name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("wallpaper");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("png");
    (1..).map(|i| dir.join(format!("{stem}-{i}.{ext}"))).find(|p| !p.exists()).expect("unbounded range")
}

/// Copies an image into `~/Pictures/Wallpapers` (or returns it unchanged if
/// it already lives there).
pub async fn import(src: PathBuf) -> Result<PathBuf, String> {
    if !is_image(&src) {
        return Err(format!("{} is not a PNG, JPEG or WebP image", src.display()));
    }
    let dir = user_dir();
    if src.parent() == Some(dir.as_path()) {
        return Ok(src);
    }
    tokio::fs::create_dir_all(&dir).await.map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("wallpaper.png").to_owned();
    let dest = unique_destination(&dir, &name);
    tokio::fs::copy(&src, &dest).await.map_err(|e| format!("{}: {e}", src.display()))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("koon-wall-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_png(path: &Path, color: [u8; 3]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::RgbImage::from_pixel(40, 20, image::Rgb(color)).save(path).unwrap();
    }

    #[test]
    fn scan_finds_nested_images_sorted() {
        let root = temp_dir("scan");
        write_png(&root.join("b_dunes.png"), [200, 150, 90]);
        write_png(&root.join("Aurora.PNG"), [20, 200, 150]);
        write_png(&root.join("Forest/contents/images/1920x1080.png"), [10, 90, 30]);
        std::fs::write(root.join("notes.txt"), "not an image").unwrap();
        write_png(&root.join("a/b/c/d/too-deep.png"), [0, 0, 0]);

        let found = scan(&[root.clone(), root.clone()]);
        let names: Vec<&str> = found.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["Aurora", "b dunes", "Forest"]);
        assert!(scan(&[root.join("missing")]).is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn thumbnails_are_cached() {
        let root = temp_dir("thumbs");
        let img = root.join("wide.png");
        write_png(&img, [1, 2, 3]);
        let cache = root.join("cache");
        let thumb = ensure_thumbnail(&cache, &img).unwrap();
        assert!(thumb.exists());
        assert_eq!(ensure_thumbnail(&cache, &img).unwrap(), thumb);
        assert_eq!(image::image_dimensions(&thumb).unwrap(), (40, 20));
        assert!(ensure_thumbnail(&cache, &root.join("nope.png")).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn destinations_never_overwrite() {
        let root = temp_dir("dest");
        assert_eq!(unique_destination(&root, "a.png"), root.join("a.png"));
        std::fs::write(root.join("a.png"), "x").unwrap();
        std::fs::write(root.join("a-1.png"), "x").unwrap();
        assert_eq!(unique_destination(&root, "a.png"), root.join("a-2.png"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn image_extensions() {
        assert!(is_image(Path::new("/x/a.JPG")));
        assert!(is_image(Path::new("b.webp")));
        assert!(!is_image(Path::new("c.gif")));
        assert!(!is_image(Path::new("noext")));
    }
}
