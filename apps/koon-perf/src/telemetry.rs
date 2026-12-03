//! Live telemetry sampling (CPU, RAM, NVIDIA GPU) off the UI thread.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use sysinfo::System;

use crate::backend;
use crate::parsers::NvidiaGpu;

/// Number of samples kept for sparklines (60 × 1.5 s = 90 s).
pub const HISTORY_LEN: usize = 60;

/// Fixed-size history of samples for sparklines.
#[derive(Debug, Clone, Default)]
pub struct History(VecDeque<f32>);

impl History {
    pub fn push(&mut self, value: f32) {
        if self.0.len() == HISTORY_LEN {
            self.0.pop_front();
        }
        self.0.push_back(value);
    }

    pub fn values(&self) -> impl Iterator<Item = f32> + '_ {
        self.0.iter().copied()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

/// State of NVIDIA GPU telemetry for one sample.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum GpuTelemetry {
    /// No NVIDIA GPU / `nvidia-smi` on this system.
    #[default]
    NotPresent,
    /// The dGPU is runtime-suspended; we skip `nvidia-smi` so we don't wake it.
    Sleeping,
    Ready(Vec<NvidiaGpu>),
    Error(String),
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub cpu_brand: String,
    /// Average CPU usage across all logical cores, in percent.
    pub cpu_usage: f32,
    pub per_core: Vec<f32>,
    /// Average core frequency in MHz.
    pub cpu_freq_mhz: u64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub gpu: GpuTelemetry,
}

impl Snapshot {
    pub fn mem_percent(&self) -> f32 {
        percent(self.mem_used, self.mem_total)
    }
}

fn percent(used: u64, total: u64) -> f32 {
    if total == 0 { 0.0 } else { (used as f64 / total as f64 * 100.0) as f32 }
}

/// Cheap-to-clone sampler that keeps a persistent [`System`] so CPU usage is
/// computed as a delta between consecutive refreshes.
#[derive(Clone)]
pub struct Sampler {
    system: Arc<Mutex<Option<System>>>,
    nvidia_smi: bool,
    nvidia_pci: Arc<[PathBuf]>,
}

impl std::fmt::Debug for Sampler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sampler").field("nvidia_smi", &self.nvidia_smi).finish_non_exhaustive()
    }
}

impl Sampler {
    pub fn new(nvidia_smi: bool) -> Self {
        Self { system: Arc::new(Mutex::new(None)), nvidia_smi, nvidia_pci: nvidia_pci_devices().into() }
    }

    /// Takes one sample. sysinfo work runs on the blocking pool and
    /// `nvidia-smi` runs concurrently as an async subprocess.
    pub async fn sample(self) -> Snapshot {
        let system = Arc::clone(&self.system);
        let host = tokio::task::spawn_blocking(move || sample_host(&system));
        let gpu = self.sample_gpu();
        let (host, gpu) = tokio::join!(host, gpu);
        let mut snapshot = host.unwrap_or_default();
        snapshot.gpu = gpu;
        snapshot
    }

    async fn sample_gpu(&self) -> GpuTelemetry {
        if !self.nvidia_smi {
            return GpuTelemetry::NotPresent;
        }
        if dgpu_suspended(&self.nvidia_pci) {
            return GpuTelemetry::Sleeping;
        }
        match backend::query_nvidia().await {
            Ok(gpus) => GpuTelemetry::Ready(gpus),
            Err(err) => GpuTelemetry::Error(err.to_string()),
        }
    }
}

fn sample_host(system: &Mutex<Option<System>>) -> Snapshot {
    let mut guard = system.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.is_none() {
        match System::new() {
            Ok(mut sys) => {
                // Prime CPU counters so the first delta is meaningful.
                sys.refresh_cpu_usage();
                *guard = Some(sys);
            }
            Err(err) => {
                tracing::warn!("sysinfo unavailable: {err}");
                return Snapshot::default();
            }
        }
    }
    let Some(sys) = guard.as_mut() else { return Snapshot::default() };

    sys.refresh_cpu_usage();
    sys.refresh_cpu_frequency();
    sys.refresh_memory();

    let cpus = sys.cpus();
    let per_core: Vec<f32> = cpus.iter().map(|c| c.usage()).collect();
    let cpu_freq_mhz =
        if cpus.is_empty() { 0 } else { cpus.iter().map(|c| c.frequency()).sum::<u64>() / cpus.len() as u64 };

    Snapshot {
        cpu_brand: cpus.first().map(|c| c.brand().trim().to_owned()).unwrap_or_default(),
        cpu_usage: sys.global_cpu_usage(),
        per_core,
        cpu_freq_mhz,
        mem_used: sys.used_memory(),
        mem_total: sys.total_memory(),
        swap_used: sys.used_swap(),
        swap_total: sys.total_swap(),
        gpu: GpuTelemetry::NotPresent,
    }
}

/// PCI device directories of NVIDIA display controllers.
fn nvidia_pci_devices() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir("/sys/bus/pci/devices") else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|dev| {
            let read = |f: &str| std::fs::read_to_string(dev.join(f)).unwrap_or_default();
            read("vendor").trim() == "0x10de" && read("class").trim().starts_with("0x03")
        })
        .collect()
}

/// `true` if every NVIDIA display device reports `runtime_status = suspended`.
fn dgpu_suspended(devices: &[PathBuf]) -> bool {
    !devices.is_empty()
        && devices.iter().all(|dev| {
            std::fs::read_to_string(dev.join("power/runtime_status"))
                .map(|s| s.trim() == "suspended")
                .unwrap_or(false)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_is_bounded() {
        let mut h = History::default();
        for i in 0..(HISTORY_LEN + 10) {
            h.push(i as f32);
        }
        assert_eq!(h.len(), HISTORY_LEN);
        assert_eq!(h.values().next(), Some(10.0));
    }

    #[test]
    fn percentages() {
        assert_eq!(percent(0, 0), 0.0);
        assert_eq!(percent(1, 4), 25.0);
    }

    #[tokio::test]
    async fn sampler_reads_host() {
        let snap = Sampler::new(false).sample().await;
        assert!(snap.mem_total > 0);
        assert!(!snap.per_core.is_empty());
        assert_eq!(snap.gpu, GpuTelemetry::NotPresent);
    }
}
