//! Drives that report S.M.A.R.T. trouble.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use koon_ipc::udisks::{self, Drive, DriveFault};
use koon_ipc::zbus::Connection;
use tracing::debug;

use crate::alert::Failure;

/// A drive that stays unhealthy is mentioned once a day.
const REPEAT_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Default)]
pub struct SmartMonitor(HashMap<(String, DriveFault), Instant>);

impl SmartMonitor {
    /// One alert per drive with something new, about its worst new fault.
    fn observe(&mut self, drives: &[Drive], now: Instant) -> Vec<Failure> {
        drives
            .iter()
            .filter_map(|drive| {
                let mut worst = None;
                for &fault in &drive.faults {
                    let key = (drive.path.clone(), fault);
                    if self.0.get(&key).is_none_or(|last| now.duration_since(*last) >= REPEAT_AFTER) {
                        self.0.insert(key, now);
                        worst = worst.max(Some(fault));
                    }
                }
                Some(Failure::DriveHealth { model: drive.model.clone(), fault: worst? })
            })
            .collect()
    }

    pub async fn check(&mut self, system: &Connection) -> Vec<Failure> {
        match udisks::failing_drives(system).await {
            Ok(drives) => self.observe(&drives, Instant::now()),
            Err(err) => {
                debug!("no drive health from UDisks2: {err}");
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(faults: &[DriveFault]) -> Drive {
        Drive { path: "/drives/a".into(), model: "SSD".into(), faults: faults.to_vec() }
    }

    fn failure(fault: DriveFault) -> Failure {
        Failure::DriveHealth { model: "SSD".into(), fault }
    }

    #[test]
    fn each_fault_alerts_once_a_day() {
        let mut monitor = SmartMonitor::default();
        let start = Instant::now();
        let hot = drive(&[DriveFault::Temperature]);
        assert_eq!(monitor.observe(std::slice::from_ref(&hot), start), [failure(DriveFault::Temperature)]);
        assert!(monitor.observe(std::slice::from_ref(&hot), start).is_empty());
        // A new, worse fault is news.
        let worse = drive(&[DriveFault::Temperature, DriveFault::Failing]);
        assert_eq!(monitor.observe(std::slice::from_ref(&worse), start), [failure(DriveFault::Failing)]);
        assert!(monitor.observe(std::slice::from_ref(&worse), start).is_empty());
        assert_eq!(monitor.observe(&[worse], start + REPEAT_AFTER), [failure(DriveFault::Failing)]);
    }
}
