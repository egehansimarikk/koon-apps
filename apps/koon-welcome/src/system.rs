//! What the overview shows, and what the quick setup cards need to know.

use std::path::{Path, PathBuf};
use std::time::Duration;

use koon_sys::pci;

/// The overview. `None` where a value could not be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub os: Option<String>,
    pub kernel: Option<String>,
    pub cpu: Option<String>,
    pub gpus: Vec<String>,
    pub memory: Option<String>,
    pub gpu: GpuState,
}

/// Which driver the graphics card runs with, as far as the card needs a hand.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GpuState {
    /// The NVIDIA driver is loaded.
    Nvidia,
    /// An older NVIDIA card runs with nouveau.
    Nouveau,
    /// An NVIDIA card older than Turing, with neither driver.
    Legacy,
    /// The NVIDIA driver should run but did not load (often Secure Boot).
    Unloaded,
    /// Intel or AMD: Mesa drives it.
    Mesa,
    #[default]
    None,
}

impl GpuState {
    /// What the graphics card says about it.
    pub fn text_key(self) -> &'static str {
        match self {
            Self::Nvidia => "welcome.gpu_nvidia",
            Self::Nouveau => "welcome.gpu_nouveau",
            Self::Legacy => "welcome.gpu_legacy",
            Self::Unloaded => "welcome.gpu_unloaded",
            Self::Mesa => "welcome.gpu_mesa",
            Self::None => "welcome.gpu_none",
        }
    }
}

/// What can be run from the cards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tools {
    pub koon_hub: bool,
    pub ujust: bool,
    /// Kōon DSP as `koon-hub --install-pick` installs it, or on `PATH`.
    pub dsp: Option<PathBuf>,
}

impl Tools {
    pub fn detect() -> Self {
        let installed = koon_sys::fs::home_dir().join(".local/bin").join(DSP_BINARY);
        Self {
            koon_hub: koon_sys::cmd::which("koon-hub").is_some(),
            ujust: koon_sys::cmd::which("ujust").is_some(),
            dsp: Some(installed).filter(|p| p.is_file()).or_else(|| koon_sys::cmd::which(DSP_BINARY)),
        }
    }
}

/// The command `koon-hub --install-pick koondsp` leaves in `~/.local/bin`.
pub const DSP_BINARY: &str = "koon-dsp";

pub async fn facts() -> Facts {
    let read = |path: &'static str| async move { tokio::fs::read_to_string(path).await.ok() };
    let release = read("/etc/os-release").await.unwrap_or_default();
    let lspci = koon_sys::cmd::run_ok("lspci", &["-mm", "-D"], Duration::from_secs(5)).await.ok();
    let root = Path::new(pci::PCI_DEVICES);
    let gpus = display_devices(root);
    let nvidia = pci::nvidia_display_devices(root);
    Facts {
        os: os_name(&release),
        kernel: read("/proc/sys/kernel/osrelease").await.map(|k| k.trim().to_owned()),
        cpu: read("/proc/cpuinfo").await.as_deref().and_then(cpu_name),
        gpus: gpu_names(&gpus, lspci.as_deref().unwrap_or_default()),
        memory: read("/proc/meminfo").await.as_deref().and_then(memory),
        gpu: gpu_state(
            !gpus.is_empty(),
            &nvidia,
            Path::new("/proc/driver/nvidia/version").exists(),
            Path::new("/sys/module/nouveau").is_dir(),
        ),
    }
}

/// `Kōon OS 45.20261202`: the name with the image version, if there is one.
pub fn os_name(release: &str) -> Option<String> {
    let value = |key: &str| {
        release.lines().find_map(|line| {
            let (k, v) = line.split_once('=')?;
            (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']).to_owned()).filter(|v| !v.is_empty())
        })
    };
    let name = value("PRETTY_NAME").or_else(|| value("NAME"))?;
    match value("OSTREE_VERSION").or_else(|| value("IMAGE_VERSION")) {
        Some(version) if !name.contains(&version) => Some(format!("{name} · {version}")),
        _ => Some(name),
    }
}

/// The first processor's model and the thread count.
pub fn cpu_name(cpuinfo: &str) -> Option<String> {
    let model = cpuinfo.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        matches!(key.trim(), "model name" | "Model" | "Hardware").then(|| value.trim().to_owned())
    })?;
    let model = model.split_whitespace().collect::<Vec<_>>().join(" ");
    let threads =
        cpuinfo.lines().filter(|l| l.split(':').next().is_some_and(|k| k.trim() == "processor")).count();
    Some(if threads > 1 { format!("{model} ×{threads}") } else { model })
}

/// `15.5 GiB`, from `MemTotal`.
pub fn memory(meminfo: &str) -> Option<String> {
    let kib: u64 = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(format!("{:.1} GiB", kib as f64 / (1024.0 * 1024.0)))
}

/// PCI display controllers (class `0x03…`).
pub fn display_devices(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut devices: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| std::fs::read_to_string(p.join("class")).is_ok_and(|c| c.trim().starts_with("0x03")))
        .collect();
    devices.sort();
    devices
}

/// A name for each device: from `lspci -mm -D`, else from its vendor.
pub fn gpu_names(devices: &[PathBuf], lspci: &str) -> Vec<String> {
    devices
        .iter()
        .map(|device| {
            let slot = device.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            lspci_name(lspci, &slot).unwrap_or_else(|| {
                let vendor = std::fs::read_to_string(device.join("vendor")).unwrap_or_default();
                match vendor.trim() {
                    "0x10de" => "NVIDIA".to_owned(),
                    "0x1002" => "AMD".to_owned(),
                    "0x8086" => "Intel".to_owned(),
                    other => other.to_owned(),
                }
            })
        })
        .collect()
}

/// `0000:01:00.0 "VGA compatible controller" "NVIDIA Corporation" "TU106 [GeForce RTX 2060]" …`
fn lspci_name(lspci: &str, slot: &str) -> Option<String> {
    let line = lspci.lines().find(|l| l.split_whitespace().next() == Some(slot))?;
    let fields: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
    let (vendor, device) = (fields.get(1)?, fields.get(2)?);
    let vendor = vendor.replace(" Corporation", "").replace(", Inc.", "").replace(" [AMD/ATI]", "");
    Some(format!("{vendor} {device}"))
}

pub fn gpu_state(any: bool, nvidia: &[PathBuf], nvidia_loaded: bool, nouveau_loaded: bool) -> GpuState {
    if nvidia_loaded {
        GpuState::Nvidia
    } else if nouveau_loaded && !nvidia.is_empty() {
        GpuState::Nouveau
    } else if !nvidia.is_empty() && pci::only_legacy_nvidia(nvidia) {
        GpuState::Legacy
    } else if !nvidia.is_empty() {
        GpuState::Unloaded
    } else if any {
        GpuState::Mesa
    } else {
        GpuState::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_name_with_version() {
        let release = "NAME=\"Kōon OS\"\nPRETTY_NAME=\"Kōon OS (KDE)\"\nOSTREE_VERSION='45.20261202'\n";
        assert_eq!(os_name(release).as_deref(), Some("Kōon OS (KDE) · 45.20261202"));
        assert_eq!(
            os_name("NAME=Fedora\nPRETTY_NAME=\"Fedora Linux 45\"\n").as_deref(),
            Some("Fedora Linux 45")
        );
        assert_eq!(os_name(""), None);
    }

    #[test]
    fn cpu_and_memory() {
        let cpuinfo = "processor\t: 0\nmodel name\t: AMD Ryzen 7  5800X 8-Core Processor\nprocessor\t: 1\n";
        assert_eq!(cpu_name(cpuinfo).as_deref(), Some("AMD Ryzen 7 5800X 8-Core Processor ×2"));
        assert_eq!(cpu_name("processor : 0\n"), None);
        assert_eq!(memory("MemTotal:       16303428 kB\nMemFree: 1 kB\n").as_deref(), Some("15.5 GiB"));
        assert_eq!(memory("MemFree: 1 kB\n"), None);
    }

    fn device(root: &Path, slot: &str, class: &str, vendor: &str, id: &str) -> PathBuf {
        let path = root.join(slot);
        std::fs::create_dir_all(&path).unwrap();
        for (file, value) in [("class", class), ("vendor", vendor), ("device", id)] {
            std::fs::write(path.join(file), format!("{value}\n")).unwrap();
        }
        path
    }

    #[test]
    fn graphics_devices_and_names() {
        let root = std::env::temp_dir().join(format!("koon-welcome-pci-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let nvidia = device(&root, "0000:01:00.0", "0x030000", "0x10de", "0x1f08");
        device(&root, "0000:00:02.0", "0x038000", "0x8086", "0x9bc4");
        device(&root, "0000:00:1f.3", "0x040300", "0x8086", "0x02c8");
        let devices = display_devices(&root);
        assert_eq!(devices.len(), 2);
        let lspci = "0000:01:00.0 \"VGA compatible controller\" \"NVIDIA Corporation\" \"TU106 [GeForce RTX 2060]\" -ra1\n";
        assert_eq!(gpu_names(&devices, lspci), ["Intel", "NVIDIA TU106 [GeForce RTX 2060]"]);

        assert_eq!(gpu_state(true, std::slice::from_ref(&nvidia), true, false), GpuState::Nvidia);
        assert_eq!(gpu_state(true, std::slice::from_ref(&nvidia), false, false), GpuState::Unloaded);
        assert_eq!(gpu_state(true, std::slice::from_ref(&nvidia), false, true), GpuState::Nouveau);
        let old = device(&root, "0000:02:00.0", "0x030000", "0x10de", "0x1c82");
        assert_eq!(gpu_state(true, &[old], false, false), GpuState::Legacy);
        assert_eq!(gpu_state(true, &[], false, true), GpuState::Mesa);
        assert_eq!(gpu_state(false, &[], false, false), GpuState::None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
