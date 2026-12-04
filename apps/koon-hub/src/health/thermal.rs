//! CPU and GPU overheating, from the sensors `koon-perf` reads too.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use koon_sys::pci::{PCI_DEVICES, all_suspended, nvidia_display_devices};
use koon_sys::{nvidia, sensors, which};
use serde::{Deserialize, Serialize};
use tracing::debug;

use super::Sustained;
use crate::alert::Failure;

/// Hotter than this is overheating.
pub const LIMIT_C: f32 = 90.0;
const NVIDIA_TIMEOUT: Duration = Duration::from_secs(5);
/// An NVIDIA GPU cooler than this is asked less often, so a laptop's can go
/// back to sleep between queries.
const NVIDIA_COOL_C: f32 = 70.0;
/// Samples skipped after a cool reading: one query a minute.
const NVIDIA_COOL_SKIP: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sensor {
    Cpu,
    Gpu,
}

impl Sensor {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
        }
    }
}

#[derive(Debug, Default)]
pub struct ThermalMonitor {
    cpu: Sustained,
    gpu: Sustained,
    /// Found once: whether to ask `nvidia-smi`, and about which devices.
    nvidia: Option<(bool, Vec<PathBuf>)>,
    /// Samples to leave `nvidia-smi` alone.
    nvidia_skip: u8,
}

fn skip_after(celsius: Option<f32>) -> u8 {
    if celsius.is_some_and(|c| c < NVIDIA_COOL_C) { NVIDIA_COOL_SKIP } else { 0 }
}

/// The failure to raise for one reading, if it is due.
fn observe(state: &mut Sustained, sensor: Sensor, celsius: Option<f32>, now: Instant) -> Option<Failure> {
    let hot = celsius.is_some_and(|c| c > LIMIT_C);
    if !state.observe(hot, now) {
        return None;
    }
    Some(Failure::Overheating { sensor, celsius: celsius?.round() as u16 })
}

impl ThermalMonitor {
    /// The hottest NVIDIA GPU, without waking a suspended one.
    async fn nvidia_temperature(&mut self) -> Option<f32> {
        if self.nvidia_skip > 0 {
            self.nvidia_skip -= 1;
            return None;
        }
        let (smi, devices) = self.nvidia.get_or_insert_with(|| {
            (which("nvidia-smi").is_some(), nvidia_display_devices(Path::new(PCI_DEVICES)))
        });
        if !*smi || devices.is_empty() || all_suspended(devices) {
            return None;
        }
        let celsius = match nvidia::query(NVIDIA_TIMEOUT).await {
            Ok(gpus) => gpus.iter().filter_map(|g| g.temperature_c).reduce(f32::max),
            Err(err) => {
                debug!("no NVIDIA temperature: {err}");
                None
            }
        };
        self.nvidia_skip = skip_after(celsius);
        celsius
    }

    pub async fn check(&mut self) -> Vec<(Failure, String)> {
        let hwmon = Path::new(sensors::HWMON);
        let cpu = sensors::cpu_temperature(hwmon);
        let gpu = [sensors::gpu_temperature(hwmon), self.nvidia_temperature().await]
            .into_iter()
            .flatten()
            .reduce(f32::max);
        let now = Instant::now();
        [observe(&mut self.cpu, Sensor::Cpu, cpu, now), observe(&mut self.gpu, Sensor::Gpu, gpu, now)]
            .into_iter()
            .flatten()
            .map(|failure| (failure, String::new()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cool_gpu_is_asked_less_often() {
        assert_eq!(skip_after(Some(45.0)), 3);
        assert_eq!(skip_after(Some(70.0)), 0);
        assert_eq!(skip_after(Some(94.0)), 0);
        assert_eq!(skip_after(None), 0);
    }

    #[test]
    fn only_above_the_limit_and_sustained() {
        let mut state = Sustained::default();
        let now = Instant::now();
        for _ in 0..5 {
            assert_eq!(observe(&mut state, Sensor::Cpu, Some(90.0), now), None);
            assert_eq!(observe(&mut state, Sensor::Cpu, None, now), None);
        }
        assert_eq!(observe(&mut state, Sensor::Cpu, Some(93.0), now), None);
        assert_eq!(observe(&mut state, Sensor::Cpu, Some(95.0), now), None);
        assert_eq!(
            observe(&mut state, Sensor::Cpu, Some(94.6), now),
            Some(Failure::Overheating { sensor: Sensor::Cpu, celsius: 95 })
        );
    }
}
