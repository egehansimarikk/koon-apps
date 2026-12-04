//! Temperatures from sysfs and memory pressure from procfs, shared by
//! `koon-perf` and the `koon-hub` error watcher.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Where the kernel lists hardware monitors.
pub const HWMON: &str = "/sys/class/hwmon";
pub const PROC: &str = "/proc";

/// CPU drivers, with the labels of the sensor that stands for the whole chip,
/// best first. An empty label list takes the hottest sensor.
const CPU_SENSORS: [(&str, &[&str]); 4] = [
    ("coretemp", &["Package id"]),
    // Tctl carries a fan-control offset on some models; Tdie does not.
    ("k10temp", &["Tdie", "Tctl"]),
    ("zenpower", &["Tdie", "Tctl"]),
    ("cpu_thermal", &[]),
];
/// GPU drivers with a hwmon sensor. NVIDIA's has none: see [`crate::nvidia`].
const GPU_SENSORS: [&str; 2] = ["amdgpu", "nouveau"];

/// `(driver name, directory)` of every hardware monitor under `root`.
fn monitors(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let dir = entry.path();
            let name = std::fs::read_to_string(dir.join("name")).ok()?;
            Some((name.trim().to_owned(), dir))
        })
        .collect()
}

/// `(label, °C)` of each temperature input of one monitor.
fn temperatures(dir: &Path) -> Vec<(String, f32)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let stem = file.strip_suffix("_input").filter(|s| s.starts_with("temp"))?;
            let milli: f32 = std::fs::read_to_string(entry.path()).ok()?.trim().parse().ok()?;
            let label = std::fs::read_to_string(dir.join(format!("{stem}_label"))).unwrap_or_default();
            let celsius = milli / 1000.0;
            // Disconnected sensors report absurd values.
            (celsius > 0.0 && celsius < 150.0).then(|| (label.trim().to_owned(), celsius))
        })
        .collect()
}

fn hottest(temps: impl IntoIterator<Item = f32>) -> Option<f32> {
    temps.into_iter().reduce(f32::max)
}

/// The processor's temperature in °C; with several packages, the hottest.
pub fn cpu_temperature(root: &Path) -> Option<f32> {
    let monitors = monitors(root);
    CPU_SENSORS.iter().find_map(|(driver, labels)| {
        hottest(monitors.iter().filter(|(name, _)| name == driver).filter_map(|(_, dir)| {
            let temps = temperatures(dir);
            labels
                .iter()
                .find_map(|wanted| {
                    hottest(temps.iter().filter(|(l, _)| l.starts_with(wanted)).map(|(_, t)| *t))
                })
                .or_else(|| hottest(temps.iter().map(|(_, t)| *t)))
        }))
    })
}

/// The hottest AMD or nouveau GPU that is awake, in °C. The `edge` sensor is
/// used: `junction` runs far hotter by design.
pub fn gpu_temperature(root: &Path) -> Option<f32> {
    let monitors = monitors(root);
    hottest(monitors.iter().filter(|(name, _)| GPU_SENSORS.contains(&name.as_str())).filter_map(
        |(_, dir)| {
            let asleep = std::fs::read_to_string(dir.join("device/power/runtime_status"))
                .is_ok_and(|s| s.trim() == "suspended");
            if asleep {
                return None;
            }
            let temps = temperatures(dir);
            temps
                .iter()
                .find(|(label, _)| label == "edge")
                .map(|(_, t)| *t)
                .or_else(|| hottest(temps.iter().filter(|(l, _)| l.is_empty()).map(|(_, t)| *t)))
        },
    ))
}

/// Bytes of RAM and swap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

/// Parses `/proc/meminfo`.
pub fn parse_meminfo(text: &str) -> Option<Memory> {
    let field = |name: &str| {
        let line = text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))?;
        line.split_whitespace().next()?.parse::<u64>().ok().map(|kib| kib * 1024)
    };
    Some(Memory {
        total: field("MemTotal").filter(|t| *t > 0)?,
        available: field("MemAvailable")?,
        swap_total: field("SwapTotal").unwrap_or(0),
        swap_free: field("SwapFree").unwrap_or(0),
    })
}

/// The share of the last minute in which every task waited for memory, from
/// `/proc/pressure/memory`.
pub fn parse_full_pressure(text: &str) -> Option<f32> {
    let line = text.lines().find(|l| l.starts_with("full "))?;
    line.split_whitespace().find_map(|f| f.strip_prefix("avg60="))?.parse().ok()
}

/// The programs using the most resident memory, as `(name, bytes)`; processes
/// with one name are added up.
pub fn largest_programs(proc: &Path, count: usize) -> Vec<(String, u64)> {
    let Ok(entries) = std::fs::read_dir(proc) else { return Vec::new() };
    let mut programs: HashMap<String, u64> = HashMap::new();
    for entry in entries.filter_map(Result::ok) {
        if !entry.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else { continue };
        let value = |name: &str| status.lines().find_map(|l| l.strip_prefix(name)).map(str::trim);
        let (Some(name), Some(rss)) = (value("Name:"), value("VmRSS:")) else { continue };
        let Some(kib) = rss.split_whitespace().next().and_then(|v| v.parse::<u64>().ok()) else { continue };
        *programs.entry(name.to_owned()).or_default() += kib * 1024;
    }
    let mut programs: Vec<_> = programs.into_iter().collect();
    programs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    programs.truncate(count);
    programs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("koon-sys-{name}-{}", std::process::id()))
    }

    fn monitor(root: &Path, dir: &str, name: &str, temps: &[(&str, u32)]) -> PathBuf {
        let dir = root.join(dir);
        std::fs::create_dir_all(dir.join("device/power")).unwrap();
        std::fs::write(dir.join("name"), format!("{name}\n")).unwrap();
        for (i, (label, milli)) in temps.iter().enumerate() {
            std::fs::write(dir.join(format!("temp{}_input", i + 1)), format!("{milli}\n")).unwrap();
            if !label.is_empty() {
                std::fs::write(dir.join(format!("temp{}_label", i + 1)), format!("{label}\n")).unwrap();
            }
        }
        dir
    }

    #[test]
    fn reads_the_package_temperature() {
        let root = temp_root("cpu");
        monitor(&root, "hwmon0", "acpitz", &[("", 99_000)]);
        assert_eq!(cpu_temperature(&root), None);
        monitor(&root, "hwmon1", "coretemp", &[("Core 0", 97_000), ("Package id 0", 91_000)]);
        assert_eq!(cpu_temperature(&root), Some(91.0));
        std::fs::remove_dir_all(&root).unwrap();

        let root = temp_root("amd");
        monitor(&root, "hwmon0", "k10temp", &[("Tctl", 95_000), ("Tdie", 75_000)]);
        assert_eq!(cpu_temperature(&root), Some(75.0));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_awake_gpus_only() {
        let root = temp_root("gpu");
        let gpu = monitor(&root, "hwmon0", "amdgpu", &[("edge", 70_000), ("junction", 101_000)]);
        assert_eq!(gpu_temperature(&root), Some(70.0));
        std::fs::write(gpu.join("device/power/runtime_status"), "suspended\n").unwrap();
        assert_eq!(gpu_temperature(&root), None);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(gpu_temperature(&root), None);
    }

    #[test]
    fn parses_memory_files() {
        let info = "MemTotal:       16000 kB\nMemFree:  1 kB\nMemAvailable:    8000 kB\n\
                    SwapCached: 5 kB\nSwapTotal:  4000 kB\nSwapFree:   1000 kB\n";
        assert_eq!(
            parse_meminfo(info),
            Some(Memory {
                total: 16000 * 1024,
                available: 8000 * 1024,
                swap_total: 4000 * 1024,
                swap_free: 1000 * 1024
            })
        );
        assert_eq!(parse_meminfo("MemTotal: 5 kB\n"), None);
        let psi = "some avg10=1.00 avg60=2.00 avg300=0.29 total=1\nfull avg10=0.5 avg60=12.34 total=2\n";
        assert_eq!(parse_full_pressure(psi), Some(12.34));
        assert_eq!(parse_full_pressure(""), None);
    }

    #[test]
    fn adds_up_processes_by_name() {
        let root = temp_root("proc");
        for (pid, name, kib) in [("1", "init", 10), ("2", "browser", 300), ("3", "browser", 200)] {
            std::fs::create_dir_all(root.join(pid)).unwrap();
            let status = format!("Name:\t{name}\nVmRSS:\t  {kib} kB\n");
            std::fs::write(root.join(pid).join("status"), status).unwrap();
        }
        std::fs::create_dir_all(root.join("self")).unwrap();
        let found = largest_programs(&root, 1);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, [("browser".to_owned(), 500 * 1024)]);
    }
}
