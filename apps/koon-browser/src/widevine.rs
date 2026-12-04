//! Points Chromium at the Widevine CDM Kōon Hub installed, before
//! `initialize`. Chromium loads the CDM at startup on Linux, so a CDM
//! installed while the browser runs is used after a restart.
//!
//! `--disable-component-update` (see `flags`) keeps Chromium from
//! downloading a CDM by itself.

use std::path::Path;

use koon_sys::widevine::{self, Cdm, HINT_FILE};

/// Writes Chromium's hint file for the highest complete CDM under `root`
/// (`<profile>/WidevineCdm`), or removes it when there is none.
pub fn prepare(root: &Path) {
    let hint = root.join(HINT_FILE);
    let result = match widevine::latest(root) {
        Some(cdm) => write_hint(&hint, &cdm).map(|()| tracing::info!("Widevine CDM {}", cdm.version)),
        None => match std::fs::remove_file(&hint) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.to_string()),
            _ => Ok(()),
        },
    };
    if let Err(err) = result {
        tracing::warn!("Widevine hint {}: {err}", hint.display());
    }
}

/// `{"Path": "<version dir>"}`.
fn hint_json(cdm: &Cdm) -> Option<String> {
    let dir = cdm.dir.to_str()?;
    Some(serde_json::json!({ "Path": dir }).to_string())
}

fn write_hint(hint: &Path, cdm: &Cdm) -> Result<(), String> {
    let json = hint_json(cdm).ok_or("the profile path is not UTF-8")?;
    if std::fs::read_to_string(hint).is_ok_and(|old| old == json) {
        return Ok(());
    }
    let tmp = hint.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, hint).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_follows_the_installed_cdm() {
        let root = std::env::temp_dir().join(format!("koon-browser-widevine-{}", std::process::id()));
        let dir = root.join("4.10.3112.0");
        std::fs::create_dir_all(dir.join("_platform_specific/linux_x64")).unwrap();
        std::fs::write(dir.join("manifest.json"), "{}").unwrap();
        std::fs::write(dir.join(widevine::LIBRARY), "").unwrap();

        prepare(&root);
        let written = std::fs::read_to_string(root.join(HINT_FILE)).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&written).unwrap();
        assert_eq!(parsed["Path"], dir.to_str().unwrap());

        std::fs::remove_dir_all(&dir).unwrap();
        prepare(&root);
        let gone = !root.join(HINT_FILE).exists();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(gone);
    }

    #[test]
    fn hint_json_escapes() {
        let cdm = Cdm { version: widevine::CdmVersion::parse("1").unwrap(), dir: r#"/a "b"\c/1"#.into() };
        assert_eq!(hint_json(&cdm).unwrap(), r#"{"Path":"/a \"b\"\\c/1"}"#);
    }
}
