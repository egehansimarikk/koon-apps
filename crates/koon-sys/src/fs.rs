//! XDG directories and small async file helpers.

use std::path::{Path, PathBuf};

/// `$HOME`, falling back to `/tmp` when unset.
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| "/tmp".into())
}

/// `$XDG_CONFIG_HOME`, or `~/.config`.
pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".config"))
}

/// `$XDG_DATA_HOME`, or `~/.local/share`.
pub fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".local/share"))
}

/// `$XDG_CACHE_HOME`, or `~/.cache`.
pub fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".cache"))
}

/// `$XDG_RUNTIME_DIR`, or the system temp dir.
pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
}

/// Writes `contents` atomically (temp file + rename), creating parent
/// directories as needed.
pub async fn write_file(path: &Path, contents: &str) -> Result<(), String> {
    write_bytes(path, contents.as_bytes()).await
}

/// Writes binary `contents` atomically (temp file + rename), creating parent
/// directories as needed.
pub async fn write_bytes(path: &Path, contents: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    tokio::fs::write(&tmp, contents).await.map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Err(e) = tokio::fs::rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

/// Removes a file; a missing file is not an error.
pub async fn remove_file(path: &Path) -> Result<(), String> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn write_and_remove_roundtrip() {
        let dir = std::env::temp_dir().join(format!("koon-sys-test-{}", std::process::id()));
        let file = dir.join("nested/a.conf");
        write_file(&file, "one").await.unwrap();
        write_file(&file, "two").await.unwrap();
        assert_eq!(tokio::fs::read_to_string(&file).await.unwrap(), "two");
        // No temp file left behind.
        let entries: Vec<_> = std::fs::read_dir(file.parent().unwrap()).unwrap().collect();
        assert_eq!(entries.len(), 1);
        write_bytes(&file, &[0, 159, 255]).await.unwrap();
        assert_eq!(tokio::fs::read(&file).await.unwrap(), [0, 159, 255]);
        remove_file(&file).await.unwrap();
        remove_file(&file).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dirs_are_absolute() {
        assert!(home_dir().is_absolute());
        assert!(config_dir().is_absolute());
        assert!(runtime_dir().is_absolute());
        assert!(data_dir().is_absolute());
        assert!(cache_dir().is_absolute());
    }
}
