//! The `ujust` recipes offered as one-click cards.
//!
//! Recipes run as the logged-in user. Those that need root ask through
//! `pkexec` themselves when there is no terminal, so user-scope steps
//! (services, files in `$HOME`) apply to the right account.

use koon_sys::CommandSpec;

use koon_i18n::Lang;

pub const SECURE_BOOT: &str = "koon-secureboot";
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

pub const RECIPES: [RecipeDef; 6] = [
    RecipeDef {
        name: SECURE_BOOT,
        title: text("hub.recipes.secure_boot_key"),
        description: text("hub.recipes.queues_koon_os_key_so"),
        confirm: Some(text("hub.recipes.this_queues_koon_os_key")),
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
        assert!(find("rm -rf").is_none());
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
