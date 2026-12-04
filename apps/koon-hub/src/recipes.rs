//! The `ujust` recipes offered as one-click cards.
//!
//! Recipes run as the logged-in user. Those that need root ask through
//! `pkexec` themselves when there is no terminal, so user-scope steps
//! (services, files in `$HOME`) apply to the right account.

use koon_sys::CommandSpec;

use crate::i18n::Lang;

pub const SECURE_BOOT: &str = "koon-secureboot";
/// Password `koon-secureboot` queues the key with; typed once in the firmware.
pub const MOK_PASSWORD: &str = "koonos";

/// A string in both languages.
#[derive(Debug, Clone, Copy)]
pub struct Text {
    en: &'static str,
    tr: &'static str,
}

impl Text {
    pub fn get(self, lang: Lang) -> &'static str {
        match lang {
            Lang::En => self.en,
            Lang::Tr => self.tr,
        }
    }
}

const fn text(en: &'static str, tr: &'static str) -> Text {
    Text { en, tr }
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
        title: text("Secure Boot Key", "Secure Boot Anahtarı"),
        description: text(
            "Queues the Kōon OS key so the NVIDIA driver loads with Secure Boot on.",
            "NVIDIA sürücüsünün Secure Boot açıkken yüklenmesi için Kōon OS anahtarını sıraya alır.",
        ),
        confirm: Some(text(
            "This queues the Kōon OS key for enrolment. You will be asked for an administrator \
             password, then you must reboot and confirm the key on a blue screen.",
            "Kōon OS anahtarı kayıt için sıraya alınacak. Yönetici parolası istenecek; ardından \
             yeniden başlatıp mavi ekranda anahtarı onaylamanız gerekecek.",
        )),
    },
    RecipeDef {
        name: "setup-gaming",
        title: text("Gaming Setup", "Oyun Kurulumu"),
        description: text(
            "Installs Steam, Heroic, ProtonUp-Qt and Vesktop and applies gaming tweaks.",
            "Steam, Heroic, ProtonUp-Qt ve Vesktop'u kurar, oyun ayarlarını uygular.",
        ),
        confirm: None,
    },
    RecipeDef {
        name: "koon-gaming",
        title: text("GameMode & MangoHud", "GameMode ve MangoHud"),
        description: text(
            "Sets up GameMode, the MangoHud overlay and Steam's MangoHud layer.",
            "GameMode'u, MangoHud göstergesini ve Steam için MangoHud katmanını ayarlar.",
        ),
        confirm: None,
    },
    RecipeDef {
        name: "setup-codecs",
        title: text("Multimedia Codecs", "Çoklu Ortam Kodekleri"),
        description: text(
            "Installs VLC, which plays almost any audio and video file.",
            "Neredeyse her ses ve video dosyasını oynatan VLC'yi kurar.",
        ),
        confirm: None,
    },
    RecipeDef {
        name: "koon-kargs",
        title: text("Driver Boot Options", "Sürücü Açılış Seçenekleri"),
        description: text(
            "Adds any missing NVIDIA kernel arguments from the system image.",
            "Sistem imajındaki eksik NVIDIA çekirdek parametrelerini ekler.",
        ),
        confirm: Some(text(
            "This changes the kernel arguments used from the next boot.",
            "Bir sonraki açılıştan itibaren kullanılacak çekirdek parametreleri değişecek.",
        )),
    },
    RecipeDef {
        name: "koon-audio-eq",
        title: text("Audio EQ", "Ses Ekolayzırı"),
        description: text(
            "Installs EasyEffects with a flat 10-band starting preset.",
            "EasyEffects'i düz 10 bantlı başlangıç ayarıyla kurar.",
        ),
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
pub fn mok_steps(lang: Lang) -> [String; 5] {
    match lang {
        Lang::En => [
            "Reboot the computer.".into(),
            "On the blue screen choose \"Enroll MOK\".".into(),
            "Choose \"Continue\", then \"Yes\".".into(),
            format!("Enter the password: {MOK_PASSWORD}"),
            "Choose \"Reboot\".".into(),
        ],
        Lang::Tr => [
            "Bilgisayarı yeniden başlatın.".into(),
            "Mavi ekranda \"Enroll MOK\" seçeneğini seçin.".into(),
            "\"Continue\", ardından \"Yes\" seçin.".into(),
            format!("Parolayı girin: {MOK_PASSWORD}"),
            "\"Reboot\" seçeneğini seçin.".into(),
        ],
    }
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
