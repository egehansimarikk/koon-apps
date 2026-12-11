//! Read-only sysfs queries for PCI devices.

use std::path::{Path, PathBuf};

/// Where the kernel lists PCI devices.
pub const PCI_DEVICES: &str = "/sys/bus/pci/devices";
const NVIDIA_VENDOR: &str = "0x10de";
/// PCI base class of display controllers.
const DISPLAY_CLASS: &str = "0x03";

/// First device ID of Turing (GTX 16, RTX 20), the oldest generation NVIDIA's
/// open kernel modules support.
const FIRST_TURING_ID: u16 = 0x1e00;

/// `true` if the system's NVIDIA cards are all older than Turing, so the open
/// NVIDIA driver of the system image supports none of them.
pub fn only_legacy_nvidia(devices: &[PathBuf]) -> bool {
    let id = |dev: &PathBuf| {
        let text = std::fs::read_to_string(dev.join("device")).ok()?;
        u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
    };
    !devices.is_empty() && devices.iter().all(|dev| id(dev).is_some_and(|id| id < FIRST_TURING_ID))
}

/// PCI device directories under `root` of NVIDIA display controllers.
pub fn nvidia_display_devices(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|dev| {
            let read = |f: &str| std::fs::read_to_string(dev.join(f)).unwrap_or_default();
            read("vendor").trim() == NVIDIA_VENDOR && read("class").trim().starts_with(DISPLAY_CLASS)
        })
        .collect()
}

/// `true` if every device in `devices` reports `runtime_status = suspended`.
/// Querying a suspended GPU would wake it.
pub fn all_suspended(devices: &[PathBuf]) -> bool {
    !devices.is_empty()
        && devices.iter().all(|dev| {
            std::fs::read_to_string(dev.join("power/runtime_status"))
                .map(|s| s.trim() == "suspended")
                .unwrap_or(false)
        })
}

/// The name of the kernel driver bound to `device`.
pub fn driver_name(device: &Path) -> Option<String> {
    let target = std::fs::read_link(device.join("driver")).ok()?;
    Some(target.file_name()?.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(root: &Path, address: &str, vendor: &str, class: &str, status: &str) -> PathBuf {
        let dir = root.join(address);
        std::fs::create_dir_all(dir.join("power")).unwrap();
        std::fs::write(dir.join("vendor"), format!("{vendor}\n")).unwrap();
        std::fs::write(dir.join("class"), format!("{class}\n")).unwrap();
        std::fs::write(dir.join("power/runtime_status"), format!("{status}\n")).unwrap();
        dir
    }

    #[test]
    fn finds_only_nvidia_display_controllers() {
        let root = std::env::temp_dir().join(format!("koon-sys-pci-{}", std::process::id()));
        let gpu = device(&root, "0000:01:00.0", "0x10de", "0x030000", "suspended");
        device(&root, "0000:01:00.1", "0x10de", "0x040300", "active");
        device(&root, "0000:00:02.0", "0x8086", "0x030000", "active");
        std::os::unix::fs::symlink("../../drivers/vfio-pci", gpu.join("driver")).unwrap();

        let found = nvidia_display_devices(&root);
        assert_eq!(found, std::slice::from_ref(&gpu));
        assert!(all_suspended(&found));
        assert!(!all_suspended(&[]));
        assert!(!only_legacy_nvidia(&found), "unknown device ID");
        for (id, legacy) in [("0x1c03", true), ("0x1d81", true), ("0x1e04", false), ("0x2d19", false)] {
            std::fs::write(gpu.join("device"), format!("{id}\n")).unwrap();
            assert_eq!(only_legacy_nvidia(&found), legacy, "{id}");
        }
        assert!(!only_legacy_nvidia(&[]));
        assert_eq!(driver_name(&gpu).as_deref(), Some("vfio-pci"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
