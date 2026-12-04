//! Periodic checks for problems no failed unit reports: a filling system disk,
//! an NVIDIA driver that did not load, a drive reporting S.M.A.R.T. trouble,
//! overheating and exhausted memory.

pub mod disk;
pub mod gpu;
pub mod memory;
pub mod smart;
pub mod thermal;

use std::time::{Duration, Instant};

use koon_ipc::zbus::Connection;

use crate::alert::Failure;

/// How often [`Health::sample`] should run.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(15);
/// Samples in a row before a heat or memory problem counts, so a short spike
/// (a compile, a loading screen) stays quiet.
const SUSTAINED_SAMPLES: u32 = 3;
/// How long before the same heat or memory problem alerts again.
const REPEAT_AFTER: Duration = Duration::from_secs(30 * 60);

/// Turns a condition sampled over time into one alert per cooldown.
#[derive(Debug, Default)]
pub struct Sustained {
    samples: u32,
    alerted: Option<Instant>,
}

impl Sustained {
    /// `true` if an alert is due.
    pub fn observe(&mut self, present: bool, now: Instant) -> bool {
        if !present {
            self.samples = 0;
            return false;
        }
        self.samples = self.samples.saturating_add(1);
        let due = self.samples >= SUSTAINED_SAMPLES
            && self.alerted.is_none_or(|last| now.duration_since(last) >= REPEAT_AFTER);
        if due {
            self.alerted = Some(now);
        }
        due
    }
}

/// What the watcher remembers between checks, so each problem alerts once.
#[derive(Debug, Default)]
pub struct Health {
    disk: disk::DiskMonitor,
    gpu: gpu::GpuMonitor,
    smart: smart::SmartMonitor,
    thermal: thermal::ThermalMonitor,
    memory: memory::MemoryMonitor,
}

impl Health {
    /// The slow checks: the problems that need a new alert and a dialog.
    /// `system` is the system bus, if there is one.
    pub async fn check(&mut self, system: Option<&Connection>) -> Vec<Failure> {
        let mut failures = Vec::new();
        for fs in disk::read_filesystems().await {
            if let Some(severity) = self.disk.observe(&fs, Instant::now()) {
                failures.push(Failure::LowDiskSpace {
                    mount: fs.path,
                    free_bytes: fs.avail,
                    critical: severity == disk::Severity::Critical,
                });
            }
        }
        if let Some(cause) = self.gpu.check().await {
            failures.push(Failure::GpuDriver { cause });
        }
        if let Some(system) = system {
            failures.extend(self.smart.check(system).await);
        }
        failures
    }

    /// The fast checks, run every [`SAMPLE_INTERVAL`]. These happen while the
    /// computer is busy (a game, a build), so they only notify. Each comes with
    /// the text for the dialog's technical details.
    pub async fn sample(&mut self) -> Vec<(Failure, String)> {
        let mut failures = self.thermal.check().await;
        failures.extend(self.memory.check());
        failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spikes_are_ignored_and_alerts_repeat_slowly() {
        let mut state = Sustained::default();
        let start = Instant::now();
        let later = |seconds: u64| start + Duration::from_secs(seconds);

        assert!(!state.observe(true, later(0)));
        assert!(!state.observe(true, later(15)));
        assert!(!state.observe(false, later(30)), "the spike ended");
        assert!(!state.observe(true, later(45)));
        assert!(!state.observe(true, later(60)));
        assert!(state.observe(true, later(75)));
        assert!(!state.observe(true, later(90)));
        // Cooling down and heating up again within the cooldown stays quiet.
        assert!(!state.observe(false, later(105)));
        for second in [120, 135, 150] {
            assert!(!state.observe(true, later(second)));
        }
        assert!(state.observe(true, later(75 + 30 * 60)));
    }
}
