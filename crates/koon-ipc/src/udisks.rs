//! S.M.A.R.T. health of drives, as UDisks2 reports it. Reading it needs no
//! privileges and does not wake the drive: UDisks refreshes it itself.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use zbus::Connection;
use zbus::fdo::ObjectManagerProxy;
use zbus::zvariant::OwnedValue;

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";
const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";

/// Something a drive reports about itself, mildest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveFault {
    /// Hotter than its limit.
    Temperature,
    /// The capacitor or battery protecting its cache failed.
    BackupMemory,
    /// Little spare capacity is left.
    SpareLow,
    /// The drive predicts its own failure, or its reliability is degraded.
    Failing,
    /// It stopped accepting writes.
    ReadOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    /// Stable across calls: the drive's object path.
    pub path: String,
    pub model: String,
    /// Sorted, worst last.
    pub faults: Vec<DriveFault>,
}

/// The NVMe critical warning names UDisks uses.
fn nvme_fault(warning: &str) -> Option<DriveFault> {
    match warning {
        "temperature" => Some(DriveFault::Temperature),
        "volatile_mem" | "pmr_readonly" => Some(DriveFault::BackupMemory),
        "spare" => Some(DriveFault::SpareLow),
        "degraded" => Some(DriveFault::Failing),
        "readonly" => Some(DriveFault::ReadOnly),
        _ => None,
    }
}

type Properties = HashMap<String, OwnedValue>;

fn get<T: TryFrom<OwnedValue>>(properties: &Properties, name: &str) -> Option<T> {
    T::try_from(properties.get(name)?.try_clone().ok()?).ok()
}

/// The faults in one drive object's interfaces. Data UDisks never read
/// (`SmartUpdated` 0) is ignored.
fn faults(ata: Option<&Properties>, nvme: Option<&Properties>) -> Vec<DriveFault> {
    let read = |p: &&Properties| get::<u64>(p, "SmartUpdated").is_some_and(|t| t > 0);
    let mut found = Vec::new();
    if let Some(ata) = ata.filter(read) {
        let failing = get::<bool>(ata, "SmartFailing") == Some(true)
            || get::<i32>(ata, "SmartNumAttributesFailing").is_some_and(|n| n > 0);
        if failing {
            found.push(DriveFault::Failing);
        }
    }
    if let Some(nvme) = nvme.filter(read) {
        let warnings = get::<Vec<String>>(nvme, "SmartCriticalWarning").unwrap_or_default();
        found.extend(warnings.iter().filter_map(|w| nvme_fault(w)));
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// Every drive that reports a problem. `system` is the system bus.
pub async fn failing_drives(system: &Connection) -> zbus::Result<Vec<Drive>> {
    let proxy = ObjectManagerProxy::builder(system).destination(SERVICE)?.path(ROOT)?.build().await?;
    let mut drives = Vec::new();
    for (path, interfaces) in proxy.get_managed_objects().await? {
        let interface = |name: &str| interfaces.iter().find(|(i, _)| i.as_str() == name).map(|(_, p)| p);
        let Some(drive) = interface(DRIVE) else { continue };
        let faults = faults(interface(ATA), interface(NVME));
        if faults.is_empty() {
            continue;
        }
        let model = get::<String>(drive, "Model").unwrap_or_default();
        drives.push(Drive { path: path.as_str().to_owned(), model, faults });
    }
    drives.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(drives)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{Array, Value};

    fn properties(entries: Vec<(&str, Value<'static>)>) -> Properties {
        entries.into_iter().map(|(k, v)| (k.to_owned(), OwnedValue::try_from(v).unwrap())).collect()
    }

    fn warnings(names: &[&str]) -> Value<'static> {
        let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        Value::Array(Array::from(names))
    }

    #[test]
    fn healthy_and_unread_drives_report_nothing() {
        let healthy = properties(vec![
            ("SmartUpdated", Value::U64(1_700_000_000)),
            ("SmartCriticalWarning", warnings(&[])),
        ]);
        assert!(faults(None, Some(&healthy)).is_empty());
        let unread = properties(vec![("SmartUpdated", Value::U64(0)), ("SmartFailing", Value::Bool(true))]);
        assert!(faults(Some(&unread), None).is_empty());
        assert!(faults(None, None).is_empty());
    }

    #[test]
    fn nvme_warnings_and_ata_failures_are_reported() {
        let nvme = properties(vec![
            ("SmartUpdated", Value::U64(1)),
            ("SmartCriticalWarning", warnings(&["degraded", "temperature", "spare", "new_one"])),
        ]);
        assert_eq!(
            faults(None, Some(&nvme)),
            [DriveFault::Temperature, DriveFault::SpareLow, DriveFault::Failing]
        );
        for (failing, attributes) in [(true, 0), (false, 2)] {
            let ata = properties(vec![
                ("SmartUpdated", Value::U64(1)),
                ("SmartFailing", Value::Bool(failing)),
                ("SmartNumAttributesFailing", Value::I32(attributes)),
            ]);
            assert_eq!(faults(Some(&ata), None), [DriveFault::Failing]);
        }
    }
}
