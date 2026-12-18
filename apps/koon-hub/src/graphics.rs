//! The graphics cards, their drivers and the graphics profile in use, for
//! hybrid laptops (Intel or AMD plus NVIDIA) and everything else.
//!
//! Only reads, and never wakes a sleeping GPU: cards come from sysfs, the
//! NVIDIA driver's version from `/proc/driver/nvidia/version` (the module's
//! own file) and names from `lspci`. `nvidia-smi` is left out on purpose,
//! because running it powers up an NVIDIA GPU that is runtime-suspended.

use std::path::{Path, PathBuf};
use std::time::Duration;

use koon_sys::pci::{self, PCI_DEVICES, display_devices, driver_name, gpu_names};
use koon_sys::{run, which};

const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
const NVIDIA_VERSION: &str = "/proc/driver/nvidia/version";
const NVIDIA_MODULE: &str = "/sys/module/nvidia";
const NOUVEAU_MODULE: &str = "/sys/module/nouveau";
const NVIDIA_VENDOR: &str = "0x10de";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Intel,
    Amd,
    Nvidia,
    Other,
}

impl Vendor {
    fn from_id(id: &str) -> Self {
        match id.trim() {
            "0x8086" => Self::Intel,
            "0x1002" => Self::Amd,
            NVIDIA_VENDOR => Self::Nvidia,
            _ => Self::Other,
        }
    }
}

/// One display controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    pub name: String,
    pub vendor: Vendor,
    /// The kernel driver bound to it, if any (`i915`, `amdgpu`, `nvidia`,
    /// `nouveau`, `vfio-pci`, …).
    pub driver: Option<String>,
    /// The card the firmware and the boot console use (`boot_vga`).
    pub primary: bool,
    /// `power/runtime_status`: `active`, `suspended`, …
    pub power: Option<String>,
}

impl Gpu {
    pub fn suspended(&self) -> bool {
        self.power.as_deref() == Some("suspended")
    }

    /// A driver draws on it. A card given to `vfio-pci` is not in use.
    pub fn in_use(&self) -> bool {
        self.driver.as_deref().is_some_and(|d| d != "vfio-pci")
    }
}

/// How the graphics are split between the cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Profile {
    /// One card (or the other one is off the bus).
    Single,
    /// Only the integrated card is in use.
    Integrated,
    /// The integrated card draws the desktop, the discrete one works on demand.
    Hybrid,
    /// The discrete card draws the desktop.
    Dedicated,
    /// A `supergfxctl` mode without a plain meaning here (`Vfio`, `Compute`, …).
    Named(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub gpus: Vec<Gpu>,
    /// The loaded NVIDIA driver's version; empty while the module is loaded
    /// but its version could not be read.
    pub nvidia: Option<String>,
    pub nouveau: bool,
    /// Every NVIDIA card is older than the driver in the system image supports.
    pub legacy_nvidia: bool,
    /// `supergfxctl -g`.
    pub supergfx: Option<String>,
    /// The command that runs a program on the discrete GPU.
    pub offload: Option<&'static str>,
}

impl Status {
    pub fn has_nvidia(&self) -> bool {
        self.gpus.iter().any(|g| g.vendor == Vendor::Nvidia)
    }

    /// `true` if an NVIDIA card is there and its driver is not.
    pub fn nvidia_driver_missing(&self) -> bool {
        self.has_nvidia() && self.nvidia.is_none()
    }

    pub fn profile(&self) -> Profile {
        profile(&self.gpus, self.supergfx.as_deref())
    }
}

/// `supergfxctl`'s answer wins; without it the profile follows from which
/// cards have a driver and which one is primary.
pub fn profile(gpus: &[Gpu], supergfx: Option<&str>) -> Profile {
    match supergfx.map(str::trim) {
        Some("Integrated") => return Profile::Integrated,
        Some("Hybrid") => return Profile::Hybrid,
        Some("Dedicated" | "AsusMuxDgpu") => return Profile::Dedicated,
        Some(other) if !other.is_empty() => return Profile::Named(other.to_owned()),
        _ => {}
    }
    if gpus.len() < 2 {
        return Profile::Single;
    }
    if gpus.iter().filter(|g| g.in_use()).count() < 2 {
        return Profile::Integrated;
    }
    if gpus.iter().any(|g| g.primary && g.vendor == Vendor::Nvidia) {
        Profile::Dedicated
    } else {
        Profile::Hybrid
    }
}

/// `595.58.03` from `/proc/driver/nvidia/version`, whose first line reads
/// `NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  595.58.03  Release Build …`.
pub fn parse_nvidia_version(text: &str) -> Option<String> {
    let first = text.lines().next()?;
    let is_version = |t: &&str| {
        let parts: Vec<&str> = t.split('.').collect();
        (2..=4).contains(&parts.len())
            && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    first.split_whitespace().find(is_version).map(str::to_owned)
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|t| t.trim().to_owned())
}

/// The display controllers under `root` (`/sys/bus/pci/devices`).
pub fn read_gpus(root: &Path, lspci: &str) -> Vec<Gpu> {
    let devices: Vec<PathBuf> = display_devices(root);
    let names = gpu_names(&devices, lspci);
    devices
        .iter()
        .zip(names)
        .map(|(device, name)| Gpu {
            name,
            vendor: Vendor::from_id(&read(&device.join("vendor")).unwrap_or_default()),
            driver: driver_name(device),
            primary: read(&device.join("boot_vga")).as_deref() == Some("1"),
            power: read(&device.join("power/runtime_status")),
        })
        .collect()
}

fn offload_tool() -> Option<&'static str> {
    if which("prime-run").is_some() {
        Some("prime-run")
    } else if which("switcherooctl").is_some() {
        Some("switcherooctl launch")
    } else {
        None
    }
}

/// Looks at everything above. Never fails: what is missing is left out.
pub async fn detect() -> Status {
    let lspci = if which("lspci").is_some() {
        run("lspci", &["-mm", "-D"], QUERY_TIMEOUT).await.ok().filter(|o| o.success()).map(|o| o.stdout)
    } else {
        None
    };
    let supergfx = if which("supergfxctl").is_some() {
        run("supergfxctl", &["-g"], QUERY_TIMEOUT).await.ok().filter(|o| o.success()).map(|o| o.stdout)
    } else {
        None
    };
    let root = Path::new(PCI_DEVICES);
    let nvidia_cards = pci::nvidia_display_devices(root);
    let nvidia = Path::new(NVIDIA_MODULE)
        .is_dir()
        .then(|| read(Path::new(NVIDIA_VERSION)).and_then(|t| parse_nvidia_version(&t)).unwrap_or_default());
    Status {
        gpus: read_gpus(root, lspci.as_deref().unwrap_or_default()),
        nvidia,
        nouveau: Path::new(NOUVEAU_MODULE).is_dir(),
        legacy_nvidia: pci::only_legacy_nvidia(&nvidia_cards),
        supergfx: supergfx.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        offload: offload_tool(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(root: &Path, slot: &str, vendor: &str, primary: bool, driver: Option<&str>, power: &str) {
        let dir = root.join("devices").join(slot);
        std::fs::create_dir_all(dir.join("power")).unwrap();
        std::fs::write(dir.join("class"), "0x030000\n").unwrap();
        std::fs::write(dir.join("vendor"), format!("{vendor}\n")).unwrap();
        std::fs::write(dir.join("boot_vga"), if primary { "1\n" } else { "0\n" }).unwrap();
        std::fs::write(dir.join("power/runtime_status"), format!("{power}\n")).unwrap();
        if let Some(driver) = driver {
            let target = root.join("drivers").join(driver);
            std::fs::create_dir_all(&target).unwrap();
            std::os::unix::fs::symlink(&target, dir.join("driver")).unwrap();
        }
    }

    fn gpu(vendor: Vendor, driver: Option<&str>, primary: bool) -> Gpu {
        Gpu { name: "GPU".into(), vendor, driver: driver.map(str::to_owned), primary, power: None }
    }

    #[test]
    fn reads_a_hybrid_laptop() {
        let root = std::env::temp_dir().join(format!("koon-graphics-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        card(&root, "0000:00:02.0", "0x8086", true, Some("i915"), "active");
        card(&root, "0000:01:00.0", "0x10de", false, Some("nvidia"), "suspended");
        let lspci = "0000:01:00.0 \"VGA compatible controller\" \"NVIDIA Corporation\" \"AD107M [GeForce RTX 4060 Max-Q]\" -ra1\n";

        let gpus = read_gpus(&root.join("devices"), lspci);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].vendor, Vendor::Intel);
        assert!(gpus[0].primary && gpus[0].in_use() && !gpus[0].suspended());
        assert_eq!(gpus[1].name, "NVIDIA AD107M [GeForce RTX 4060 Max-Q]");
        assert_eq!(gpus[1].driver.as_deref(), Some("nvidia"));
        assert!(gpus[1].suspended() && !gpus[1].primary);
        assert_eq!(profile(&gpus, None), Profile::Hybrid);
        // Nothing there is not an error.
        assert!(read_gpus(&root.join("missing"), "").is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn profile_follows_supergfxctl_then_the_hardware() {
        let intel = gpu(Vendor::Intel, Some("i915"), true);
        let nvidia = gpu(Vendor::Nvidia, Some("nvidia"), false);
        let both = [intel.clone(), nvidia.clone()];
        assert_eq!(profile(&both, None), Profile::Hybrid);
        assert_eq!(profile(&both, Some("Integrated\n")), Profile::Integrated);
        assert_eq!(profile(&both, Some("Dedicated")), Profile::Dedicated);
        assert_eq!(profile(&both, Some("Vfio")), Profile::Named("Vfio".into()));
        assert_eq!(profile(&both, Some("  ")), Profile::Hybrid, "an empty answer says nothing");

        // The discrete card is primary: a MUX switch or an external display.
        let primary = [gpu(Vendor::Intel, Some("i915"), false), gpu(Vendor::Nvidia, Some("nvidia"), true)];
        assert_eq!(profile(&primary, None), Profile::Dedicated);
        // The NVIDIA card without a driver, or given to a virtual machine.
        let unbound = [intel.clone(), gpu(Vendor::Nvidia, None, false)];
        assert_eq!(profile(&unbound, None), Profile::Integrated);
        let vfio = [intel.clone(), gpu(Vendor::Nvidia, Some("vfio-pci"), false)];
        assert_eq!(profile(&vfio, None), Profile::Integrated);
        // AMD plus AMD.
        let amd = [gpu(Vendor::Amd, Some("amdgpu"), true), gpu(Vendor::Amd, Some("amdgpu"), false)];
        assert_eq!(profile(&amd, None), Profile::Hybrid);
        assert_eq!(profile(&[intel], None), Profile::Single);
        assert_eq!(profile(&[], None), Profile::Single);
    }

    #[test]
    fn nvidia_version_lines() {
        let open = "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  595.58.03  Release Build  (dvs-builder@U22)  Wed Dec  3 2026\nGCC version:  gcc 15.2.1\n";
        assert_eq!(parse_nvidia_version(open).as_deref(), Some("595.58.03"));
        let closed =
            "NVRM version: NVIDIA UNIX x86_64 Kernel Module  550.54.14  Thu Feb 22 01:44:30 UTC 2024\n";
        assert_eq!(parse_nvidia_version(closed).as_deref(), Some("550.54.14"));
        assert_eq!(parse_nvidia_version("garbage\n"), None);
        assert_eq!(parse_nvidia_version(""), None);
    }

    #[test]
    fn missing_driver_is_only_reported_for_nvidia_hardware() {
        let mut status = Status { gpus: vec![gpu(Vendor::Intel, Some("i915"), true)], ..Status::default() };
        assert!(!status.nvidia_driver_missing());
        status.gpus.push(gpu(Vendor::Nvidia, None, false));
        assert!(status.nvidia_driver_missing());
        status.nvidia = Some("595.58.03".into());
        assert!(!status.nvidia_driver_missing());
    }
}
