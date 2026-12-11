//! The Secure Boot key and the WebHID device rules, checked as the earlier
//! Kōon OS welcome window checked them.

use std::path::Path;
use std::time::Duration;

use koon_sys::cmd::run;

/// The key the image's kernel and NVIDIA modules are signed with.
pub const SECUREBOOT_CERT: &str = "/etc/pki/akmods/certs/akmods-blue-build.der";
/// The Kōon OS rules that give the session its keyboards, mice and controllers.
pub const WEBHID_RULES: &str = "/etc/udev/rules.d/99-webhid.rules";
/// Must stay empty, or every HID device is open to every user.
pub const VIIA_OVERRIDE: &str = "/etc/udev/rules.d/92-viia.rules";

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SecureBoot {
    /// Not started in UEFI mode.
    Bios,
    #[default]
    Unknown,
    Off,
    Enrolled,
    /// Waits for the next boot's MOK manager.
    Queued,
    Missing,
}

impl SecureBoot {
    pub fn text_key(self) -> &'static str {
        match self {
            Self::Bios => "welcome.sb_bios",
            Self::Unknown => "welcome.sb_unknown",
            Self::Off => "welcome.sb_off",
            Self::Enrolled => "welcome.sb_ok",
            Self::Queued => "welcome.sb_queued",
            Self::Missing => "welcome.sb_missing",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum WebHid {
    #[default]
    Missing,
    /// The 92-viia override is not empty.
    Open,
    /// Devices the session can open, by name.
    Devices(Vec<String>),
    None,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checks {
    pub secure_boot: SecureBoot,
    pub webhid: WebHid,
}

pub async fn run_checks() -> Checks {
    let (secure_boot, webhid) =
        tokio::join!(secure_boot(), async { tokio::task::spawn_blocking(webhid).await });
    Checks { secure_boot, webhid: webhid.unwrap_or_default() }
}

/// `mokutil`'s answer; `None` if it could not run. Its messages are read in English.
async fn mokutil(args: &[&str]) -> Option<String> {
    let args: Vec<&str> = ["LC_ALL=C", "mokutil"].into_iter().chain(args.iter().copied()).collect();
    run("env", &args, TIMEOUT).await.ok().map(|out| format!("{}{}", out.stdout, out.stderr))
}

async fn secure_boot() -> SecureBoot {
    if !Path::new("/sys/firmware/efi").is_dir() {
        return SecureBoot::Bios;
    }
    let state = mokutil(&["--sb-state"]).await;
    let cert = Path::new(SECUREBOOT_CERT).is_file();
    let test = if cert { mokutil(&["--test-key", SECUREBOOT_CERT]).await } else { None };
    let queued = if test.is_some() { mokutil(&["--list-new"]).await } else { None };
    secure_boot_state(state.as_deref(), cert, test.as_deref(), queued.as_deref())
}

/// What `mokutil --sb-state`, `--test-key` and `--list-new` said.
pub fn secure_boot_state(
    state: Option<&str>,
    cert: bool,
    test: Option<&str>,
    queued: Option<&str>,
) -> SecureBoot {
    let Some(first) = state.and_then(|s| s.lines().find(|l| !l.trim().is_empty())) else {
        return SecureBoot::Unknown;
    };
    if !first.to_ascii_lowercase().contains("enabled") {
        return SecureBoot::Off;
    }
    let Some(test) = test.filter(|_| cert) else { return SecureBoot::Unknown };
    if test.to_ascii_lowercase().contains("already enrolled") {
        SecureBoot::Enrolled
    } else if queued.is_some_and(|q| q.to_ascii_lowercase().contains("fingerprint")) {
        SecureBoot::Queued
    } else {
        SecureBoot::Missing
    }
}

fn webhid() -> WebHid {
    let rules = Path::new(WEBHID_RULES).is_file();
    let viia = std::fs::read_to_string(VIIA_OVERRIDE).ok();
    let mut names: Vec<String> = std::fs::read_dir("/dev")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("hidraw"))
        .filter(|e| {
            rustix::fs::access(e.path(), rustix::fs::Access::READ_OK | rustix::fs::Access::WRITE_OK).is_ok()
        })
        .map(|e| {
            let node = e.file_name().to_string_lossy().into_owned();
            let uevent = std::fs::read_to_string(format!("/sys/class/hidraw/{node}/device/uevent"));
            uevent.ok().as_deref().and_then(hid_name).unwrap_or(node)
        })
        .collect();
    names.sort();
    names.dedup();
    webhid_state(rules, viia.as_deref(), names)
}

/// `HID_NAME=` of a device's `uevent`.
pub fn hid_name(uevent: &str) -> Option<String> {
    uevent
        .lines()
        .find_map(|l| l.strip_prefix("HID_NAME="))
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(Into::into)
}

/// `viia`: the override's text, `None` if it cannot be read.
pub fn webhid_state(rules: bool, viia: Option<&str>, names: Vec<String>) -> WebHid {
    if !rules {
        return WebHid::Missing;
    }
    let active = |text: &str| text.lines().map(str::trim).any(|l| !l.is_empty() && !l.starts_with('#'));
    match viia {
        None => WebHid::Open,
        Some(text) if active(text) => WebHid::Open,
        Some(_) if names.is_empty() => WebHid::None,
        Some(_) => WebHid::Devices(names),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_boot_states() {
        let on = Some("SecureBoot enabled\n");
        assert_eq!(secure_boot_state(None, true, None, None), SecureBoot::Unknown);
        assert_eq!(secure_boot_state(Some("SecureBoot disabled\n"), true, None, None), SecureBoot::Off);
        assert_eq!(secure_boot_state(on, false, None, None), SecureBoot::Unknown, "no certificate");
        let enrolled = Some("/etc/pki/akmods/certs/akmods-blue-build.der is already enrolled\n");
        assert_eq!(secure_boot_state(on, true, enrolled, None), SecureBoot::Enrolled);
        let not = Some("/etc/pki/akmods/certs/akmods-blue-build.der is not enrolled\n");
        assert_eq!(
            secure_boot_state(on, true, not, Some("[key 1]\nSHA1 Fingerprint: aa\n")),
            SecureBoot::Queued
        );
        assert_eq!(secure_boot_state(on, true, not, Some("MokNew is empty\n")), SecureBoot::Missing);
    }

    #[test]
    fn webhid_states() {
        let names = || vec!["Wooting 60HE".to_owned()];
        assert_eq!(webhid_state(false, Some(""), names()), WebHid::Missing);
        assert_eq!(webhid_state(true, None, names()), WebHid::Open);
        assert_eq!(webhid_state(true, Some("# empty on purpose\n"), Vec::new()), WebHid::None);
        assert_eq!(webhid_state(true, Some("KERNEL==\"hidraw*\", MODE=\"0666\"\n"), names()), WebHid::Open);
        assert_eq!(webhid_state(true, Some("\n# kept empty\n"), names()), WebHid::Devices(names()));
        assert_eq!(hid_name("HID_ID=0003:1\nHID_NAME=Wooting 60HE\n").as_deref(), Some("Wooting 60HE"));
        assert_eq!(hid_name("HID_ID=0003:1\n"), None);
    }
}
