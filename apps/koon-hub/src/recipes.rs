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

/// How a recipe runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Run {
    /// `ujust` with these arguments; the first names the recipe.
    Ujust(&'static [&'static str]),
    /// Lets nouveau drive NVIDIA cards older than Turing: removes the kernel
    /// arguments that block it (`ujust koon-kargs` adds them back).
    Nouveau,
}

#[derive(Debug)]
pub struct RecipeDef {
    pub name: &'static str,
    pub title: Text,
    pub description: Text,
    /// Asked before running, for recipes that change how the system boots.
    pub confirm: Option<Text>,
    pub run: Run,
    /// An `Icons.named` name.
    pub icon: &'static str,
}

/// The arguments apply from the next boot.
const NOUVEAU_KARGS: [&str; 3] = [
    "kargs",
    "--delete-if-present=rd.driver.blacklist=nouveau",
    "--delete-if-present=modprobe.blacklist=nouveau",
];

impl RecipeDef {
    pub fn command(&self) -> CommandSpec {
        match self.run {
            Run::Ujust(args) => CommandSpec::new("ujust", args),
            Run::Nouveau => koon_sys::elevate(CommandSpec::new("rpm-ostree", &NOUVEAU_KARGS)),
        }
    }

    /// The `ujust` recipe it needs, if any.
    pub fn just_recipe(&self) -> Option<&'static str> {
        match self.run {
            Run::Ujust(args) => args.first().copied(),
            Run::Nouveau => None,
        }
    }
}

pub const NOUVEAU: &str = "nouveau";

/// Quick actions, in the order the Tools tab shows them.
pub const RECIPES: [RecipeDef; 9] = [
    RecipeDef {
        name: "setup-gaming",
        title: text("hub.recipes.gaming_setup"),
        description: text("hub.recipes.installs_steam_heroic_protonup_qt"),
        confirm: None,
        run: Run::Ujust(&["setup-gaming"]),
        icon: "game",
    },
    RecipeDef {
        name: NOUVEAU,
        title: text("hub.recipes.nouveau"),
        description: text("hub.recipes.nouveau_description"),
        confirm: Some(text("hub.recipes.nouveau_confirm")),
        run: Run::Nouveau,
        icon: "chip",
    },
    RecipeDef {
        name: "koon-audio",
        title: text("hub.recipes.audio_buffer"),
        description: text("hub.recipes.audio_buffer_description"),
        confirm: None,
        run: Run::Ujust(&["koon-audio", "toggle"]),
        icon: "headphones",
    },
    RecipeDef {
        name: "setup-gpu",
        title: text("hub.recipes.gpu_check"),
        description: text("hub.recipes.gpu_check_description"),
        confirm: None,
        run: Run::Ujust(&["setup-gpu"]),
        icon: "video",
    },
    RecipeDef {
        name: SECURE_BOOT,
        title: text("hub.recipes.secure_boot_key"),
        description: text("hub.recipes.queues_koon_os_key_so"),
        confirm: Some(text("hub.recipes.this_queues_koon_os_key")),
        run: Run::Ujust(&[SECURE_BOOT]),
        icon: "key",
    },
    RecipeDef {
        name: "koon-gaming",
        title: text("hub.recipes.gamemode_mangohud"),
        description: text("hub.recipes.sets_up_gamemode_mangohud_overlay"),
        confirm: None,
        run: Run::Ujust(&["koon-gaming"]),
        icon: "speed",
    },
    RecipeDef {
        name: "setup-codecs",
        title: text("hub.recipes.multimedia_codecs"),
        description: text("hub.recipes.installs_vlc_which_plays_almost"),
        confirm: None,
        run: Run::Ujust(&["setup-codecs"]),
        icon: "video",
    },
    RecipeDef {
        name: "koon-kargs",
        title: text("hub.recipes.driver_boot_options"),
        description: text("hub.recipes.adds_any_missing_nvidia_kernel"),
        confirm: Some(text("hub.recipes.this_changes_kernel_arguments_used")),
        run: Run::Ujust(&["koon-kargs"]),
        icon: "tune",
    },
    // Kōon Picks installs Nocturne now; this stays for installs made with it.
    RecipeDef {
        name: NOCTURNE,
        title: text("hub.recipes.nocturne"),
        description: text("hub.recipes.installs_nocturne_deezer_client"),
        confirm: None,
        run: Run::Ujust(&[NOCTURNE]),
        icon: "headphones",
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

/// What the NVIDIA cards of this computer need from nouveau.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nouveau {
    /// No NVIDIA card older than Turing.
    NotNeeded,
    /// nouveau already drives it.
    Active,
    /// The card has no driver: nouveau can be allowed.
    Possible,
}

impl Nouveau {
    pub fn detect() -> Self {
        let devices = koon_sys::pci::nvidia_display_devices(Path::new(koon_sys::pci::PCI_DEVICES));
        Self::from(koon_sys::pci::only_legacy_nvidia(&devices), Path::new("/sys/module/nouveau").exists())
    }

    fn from(legacy: bool, loaded: bool) -> Self {
        match (legacy, loaded) {
            (false, _) => Self::NotNeeded,
            (true, true) => Self::Active,
            (true, false) => Self::Possible,
        }
    }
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
        for def in RECIPES.iter().filter(|d| d.run != Run::Nouveau) {
            assert!(def.command().display().starts_with(&format!("ujust {}", def.name)));
            assert_eq!(def.just_recipe(), Some(def.name));
        }
        assert!(find("koon-audio-eq").is_none(), "Kōon DSP replaces EasyEffects");
        assert_eq!(find(NOCTURNE).map(|d| d.command().display()), Some("ujust install-nocturne".into()));
        assert_eq!(find("koon-audio").map(|d| d.command().display()), Some("ujust koon-audio toggle".into()));
        assert_eq!(installed(find("koon-audio").unwrap()), None);
        assert!(find("rm -rf").is_none());
    }

    #[test]
    fn nouveau_only_for_older_cards() {
        let command = find(NOUVEAU).unwrap().command().display();
        assert!(command.ends_with(
            "rpm-ostree kargs --delete-if-present=rd.driver.blacklist=nouveau \
             --delete-if-present=modprobe.blacklist=nouveau"
        ));
        assert_eq!(Nouveau::from(false, true), Nouveau::NotNeeded);
        assert_eq!(Nouveau::from(true, true), Nouveau::Active);
        assert_eq!(Nouveau::from(true, false), Nouveau::Possible);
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
