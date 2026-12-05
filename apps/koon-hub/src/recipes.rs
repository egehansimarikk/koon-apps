//! The `ujust` recipes offered as one-click cards.
//!
//! Recipes run as the logged-in user. Those that need root ask through
//! `pkexec` themselves when there is no terminal, so user-scope steps
//! (services, files in `$HOME`) apply to the right account.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use koon_sys::{CommandSpec, home_dir};

use koon_i18n::Lang;

pub const SECURE_BOOT: &str = "koon-secureboot";
/// Installs the latest Nocturne release into `~/.local`, as the user.
pub const NOCTURNE: &str = "install-nocturne";
/// Where `install-nocturne` (Nocturne's `install.sh`) puts the program.
const NOCTURNE_BIN: &str = ".local/bin/nocturne-deezer";
/// Password `koon-secureboot` queues the key with; typed once in the firmware.
pub const MOK_PASSWORD: &str = "koonos";

/// A catalog key (see `koon-i18n`).
#[derive(Debug, Clone, Copy)]
pub struct Text(&'static str);

impl Text {
    pub fn get(self, lang: Lang) -> &'static str {
        lang.t(self.0)
    }
}

const fn text(key: &'static str) -> Text {
    Text(key)
}

#[derive(Debug)]
pub struct RecipeDef {
    pub name: &'static str,
    pub title: Text,
    pub description: Text,
    /// Asked before running, for recipes that change how the system boots.
    pub confirm: Option<Text>,
}

impl RecipeDef {
    pub fn command(&self) -> CommandSpec {
        CommandSpec::new("ujust", &[self.name])
    }
}

pub const RECIPES: [RecipeDef; 7] = [
    RecipeDef {
        name: SECURE_BOOT,
        title: text("hub.recipes.secure_boot_key"),
        description: text("hub.recipes.queues_koon_os_key_so"),
        confirm: Some(text("hub.recipes.this_queues_koon_os_key")),
    },
    // Second, so it shares the first row with the Secure Boot key.
    RecipeDef {
        name: NOCTURNE,
        title: text("hub.recipes.nocturne"),
        description: text("hub.recipes.installs_nocturne_deezer_client"),
        confirm: None,
    },
    RecipeDef {
        name: "setup-gaming",
        title: text("hub.recipes.gaming_setup"),
        description: text("hub.recipes.installs_steam_heroic_protonup_qt"),
        confirm: None,
    },
    RecipeDef {
        name: "koon-gaming",
        title: text("hub.recipes.gamemode_mangohud"),
        description: text("hub.recipes.sets_up_gamemode_mangohud_overlay"),
        confirm: None,
    },
    RecipeDef {
        name: "setup-codecs",
        title: text("hub.recipes.multimedia_codecs"),
        description: text("hub.recipes.installs_vlc_which_plays_almost"),
        confirm: None,
    },
    RecipeDef {
        name: "koon-kargs",
        title: text("hub.recipes.driver_boot_options"),
        description: text("hub.recipes.adds_any_missing_nvidia_kernel"),
        confirm: Some(text("hub.recipes.this_changes_kernel_arguments_used")),
    },
    RecipeDef {
        name: "koon-audio-eq",
        title: text("hub.recipes.audio_eq"),
        description: text("hub.recipes.installs_easyeffects_with_flat_10"),
        confirm: None,
    },
];

pub fn find(name: &str) -> Option<&'static RecipeDef> {
    RECIPES.iter().find(|r| r.name == name)
}

/// Whether what the recipe installs is there: `Some` only for recipes that
/// install a program (Nocturne).
pub fn installed(def: &RecipeDef) -> Option<bool> {
    (def.name == NOCTURNE).then(|| nocturne_installed_in(&home_dir()))
}

fn nocturne_path(home: &Path) -> PathBuf {
    home.join(NOCTURNE_BIN)
}

/// `~/.local/bin/nocturne-deezer` exists and is executable.
fn nocturne_installed_in(home: &Path) -> bool {
    std::fs::metadata(nocturne_path(home)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// What `koon-secureboot` reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecureBootOutcome {
    /// Secure Boot is off, nothing to do.
    Off,
    AlreadyEnrolled,
    /// `mokutil --import` ran: the user must now finish in the firmware.
    Queued,
}

/// Recognises the closing lines `koon-secureboot` prints. `mokutil`'s own
/// output is lower-cased differently, so only these sentences match.
pub fn secure_boot_outcome(line: &str) -> Option<SecureBootOutcome> {
    if line.starts_with("Secure Boot is off") {
        Some(SecureBootOutcome::Off)
    } else if line.starts_with("The Kōon OS key is already enrolled") {
        Some(SecureBootOutcome::AlreadyEnrolled)
    } else if line.starts_with("The key is queued") {
        Some(SecureBootOutcome::Queued)
    } else {
        None
    }
}

/// What to do on the next boot after the key was queued.
/// The firmware's menu shows its labels ("Enroll MOK", "Continue") in
/// English, so every language quotes them as they are.
pub fn mok_steps(lang: Lang) -> [String; 5] {
    ["1", "2", "3", "4", "5"]
        .map(|n| lang.tf(&format!("hub.recipes.mok_step_{n}"), &[("password", MOK_PASSWORD)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipes_run_as_the_user() {
        for def in &RECIPES {
            assert_eq!(def.command().display(), format!("ujust {}", def.name));
        }
        assert!(find("koon-audio-eq").is_some());
        assert_eq!(find(NOCTURNE).map(|d| d.command().display()), Some("ujust install-nocturne".into()));
        assert_eq!(installed(find("koon-audio-eq").unwrap()), None);
        assert!(find("rm -rf").is_none());
    }

    #[test]
    fn nocturne_detection() {
        let home = std::env::temp_dir().join(format!("koon-hub-nocturne-{}", std::process::id()));
        let bin = nocturne_path(&home);
        let _ = std::fs::remove_dir_all(&home);
        assert!(!nocturne_installed_in(&home));

        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!nocturne_installed_in(&home), "not executable");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(nocturne_installed_in(&home));

        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn secure_boot_messages() {
        assert_eq!(
            secure_boot_outcome("Secure Boot is off, so no key is needed."),
            Some(SecureBootOutcome::Off)
        );
        assert_eq!(
            secure_boot_outcome("The Kōon OS key is already enrolled."),
            Some(SecureBootOutcome::AlreadyEnrolled)
        );
        assert_eq!(
            secure_boot_outcome("The key is queued. Reboot, then at the blue screen choose:"),
            Some(SecureBootOutcome::Queued)
        );
        assert_eq!(secure_boot_outcome("SecureBoot disabled"), None);
    }
}
