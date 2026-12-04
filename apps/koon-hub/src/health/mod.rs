//! Periodic checks for problems no failed unit reports: a filling system disk
//! and an NVIDIA driver that did not load.

pub mod disk;
pub mod gpu;

use std::time::Instant;

use crate::alert::Failure;

/// What the watcher remembers between checks, so each problem alerts once.
#[derive(Debug, Default)]
pub struct Health {
    disk: disk::DiskMonitor,
    gpu: gpu::GpuMonitor,
}

impl Health {
    /// The problems that need a new alert.
    pub async fn check(&mut self) -> Vec<Failure> {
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
        failures
    }
}
