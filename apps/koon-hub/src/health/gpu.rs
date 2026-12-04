//! Is an NVIDIA GPU present whose driver did not load, and why?

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use koon_sys::pci::{PCI_DEVICES, all_suspended, driver_name, nvidia_display_devices};
use koon_sys::{run, which};
use serde::{Deserialize, Serialize};

const NVIDIA_MODULE: &str = "/sys/module/nvidia";
const QUERY_TIMEOUT: Duration = Duration::from_secs(20);
const PKCS7_REJECTION: &str = "pkcs#7 signature not signed with a trusted key";
const KEY_REJECTION: &str = "key was rejected by service";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuCause {
    /// Secure Boot refused the module: its signing key is not enrolled.
    SecureBoot,
    /// The driver did not load or initialise, or `akmods` could not build it.
    Driver,
}

/// What was observed about the driver.
#[derive(Debug, Clone, Default)]
struct Facts {
    module_loaded: bool,
    smi_failed: bool,
    akmods_failed: bool,
    /// This boot's journal lines about rejected signatures.
    journal: String,
}

impl Facts {
    fn driver_broken(&self) -> bool {
        !self.module_loaded || self.smi_failed
    }
}

/// `true` if the journal shows Secure Boot refusing the NVIDIA module.
fn signature_rejected(journal: &str, module_loaded: bool) -> bool {
    journal.lines().map(str::to_ascii_lowercase).any(|line| {
        // modprobe names the module; the kernel's PKCS#7 line does not, so it
        // only counts while the NVIDIA module is the one missing.
        (line.contains(KEY_REJECTION) && line.contains("nvidia"))
            || (!module_loaded && line.contains(PKCS7_REJECTION))
    })
}

fn classify(facts: &Facts) -> Option<GpuCause> {
    if facts.driver_broken() && signature_rejected(&facts.journal, facts.module_loaded) {
        Some(GpuCause::SecureBoot)
    } else if facts.driver_broken() || facts.akmods_failed {
        Some(GpuCause::Driver)
    } else {
        None
    }
}

/// `true` if the user turned the NVIDIA GPU off or gave it to a virtual
/// machine, so a missing driver is intended.
fn intentionally_off(drivers: &[Option<String>], supergfx_mode: Option<&str>) -> bool {
    drivers.iter().any(|d| d.as_deref() == Some("vfio-pci"))
        || matches!(supergfx_mode.map(str::trim), Some("Integrated" | "Vfio"))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Akmods {
    building: bool,
    failed: bool,
}

/// Parses `systemctl list-units --all --plain --no-legend 'akmods*'`.
fn parse_akmods(output: &str) -> Akmods {
    let mut akmods = Akmods::default();
    for line in output.lines() {
        // UNIT LOAD ACTIVE SUB DESCRIPTION
        match line.split_whitespace().nth(2) {
            Some("activating") => akmods.building = true,
            Some("failed") => akmods.failed = true,
            _ => {}
        }
    }
    akmods
}

async fn stdout_of(program: &str, args: &[&str]) -> Option<String> {
    run(program, args, QUERY_TIMEOUT).await.ok().filter(|o| o.success()).map(|o| o.stdout)
}

/// `true` if the proprietary driver is installed here. Systems that only use
/// nouveau have nothing to report.
async fn driver_expected() -> bool {
    which("nvidia-smi").is_some() || stdout_of("modinfo", &["-n", "nvidia"]).await.is_some()
}

/// Checks the driver, remembering what was already reported.
#[derive(Debug, Default)]
pub struct GpuMonitor {
    /// `nvidia-smi` runs once: repeating it would keep waking a laptop GPU.
    smi_failed: Option<bool>,
    alerted: HashSet<GpuCause>,
}

impl GpuMonitor {
    /// A cause that has not been reported yet.
    pub async fn check(&mut self) -> Option<GpuCause> {
        let devices = nvidia_display_devices(Path::new(PCI_DEVICES));
        if devices.is_empty() {
            return None;
        }
        let drivers: Vec<_> = devices.iter().map(|d| driver_name(d)).collect();
        let mode = match which("supergfxctl") {
            Some(_) => stdout_of("supergfxctl", &["-g"]).await,
            None => None,
        };
        if intentionally_off(&drivers, mode.as_deref()) || !driver_expected().await {
            return None;
        }

        let units = ["list-units", "--all", "--plain", "--no-legend", "akmods*.service"];
        let akmods = parse_akmods(&stdout_of("systemctl", &units).await.unwrap_or_default());
        if akmods.building {
            // Try again once the driver build finished.
            return None;
        }

        let module_loaded = Path::new(NVIDIA_MODULE).exists();
        if module_loaded
            && self.smi_failed.is_none()
            && which("nvidia-smi").is_some()
            && !all_suspended(&devices)
        {
            self.smi_failed =
                Some(!run("nvidia-smi", &["-L"], QUERY_TIMEOUT).await.is_ok_and(|o| o.success()));
        }
        let mut facts = Facts {
            module_loaded,
            smi_failed: self.smi_failed == Some(true),
            akmods_failed: akmods.failed,
            journal: String::new(),
        };
        if facts.driver_broken() {
            // Unreadable (not an administrator): reported as a driver failure.
            let pattern = format!("--grep={PKCS7_REJECTION}|{KEY_REJECTION}");
            let args = ["--boot", "--no-pager", "-o", "cat", "--case-sensitive=no", &pattern];
            facts.journal = stdout_of("journalctl", &args).await.unwrap_or_default();
        }
        classify(&facts).filter(|cause| self.alerted.insert(*cause))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KERNEL_REJECTION: &str = "\
PKCS#7 signature not signed with a trusted key
Loading of module with unavailable key is rejected
";
    const MODPROBE_REJECTION: &str =
        "modprobe: ERROR: could not insert 'nvidia': Key was rejected by service";

    fn facts(module_loaded: bool, journal: &str) -> Facts {
        Facts { module_loaded, journal: journal.into(), ..Facts::default() }
    }

    #[test]
    fn secure_boot_rejection_logs() {
        for journal in [KERNEL_REJECTION, MODPROBE_REJECTION] {
            assert_eq!(classify(&facts(false, journal)), Some(GpuCause::SecureBoot), "{journal}");
        }
        // Another module's rejection does not explain NVIDIA.
        let other = "modprobe: ERROR: could not insert 'v4l2loopback': Key was rejected by service";
        assert_eq!(classify(&facts(false, other)), Some(GpuCause::Driver));
        // A working driver is fine whatever else was rejected.
        assert_eq!(classify(&facts(true, KERNEL_REJECTION)), None);
    }

    #[test]
    fn driver_and_akmods_failures() {
        assert_eq!(classify(&facts(false, "")), Some(GpuCause::Driver));
        assert_eq!(classify(&Facts { smi_failed: true, ..facts(true, "") }), Some(GpuCause::Driver));
        assert_eq!(classify(&Facts { akmods_failed: true, ..facts(true, "") }), Some(GpuCause::Driver));
        assert_eq!(classify(&facts(true, "")), None);
        // The kernel's unnamed line cannot be about a module that is loaded.
        assert_eq!(
            classify(&Facts { smi_failed: true, ..facts(true, KERNEL_REJECTION) }),
            Some(GpuCause::Driver)
        );
    }

    #[test]
    fn akmods_unit_states() {
        let out = "akmods@6.1.service loaded failed failed Builds kmods\n\
                   akmods.service loaded active exited Builds kmods\n";
        assert_eq!(parse_akmods(out), Akmods { building: false, failed: true });
        let out = "akmods.service loaded activating start Builds kmods\n";
        assert_eq!(parse_akmods(out), Akmods { building: true, failed: false });
        assert_eq!(parse_akmods(""), Akmods::default());
    }

    #[test]
    fn disabled_gpus_are_left_alone() {
        let nvidia = [Some("nvidia".to_owned())];
        assert!(!intentionally_off(&nvidia, Some("Hybrid\n")));
        assert!(!intentionally_off(&[None], None));
        assert!(intentionally_off(&nvidia, Some("Integrated\n")));
        assert!(intentionally_off(&nvidia, Some("Vfio")));
        assert!(intentionally_off(&[Some("vfio-pci".to_owned())], None));
    }
}
