//! Severe RAM and swap pressure.

use std::path::Path;
use std::time::Instant;

use koon_sys::sensors::{self, Memory};

use super::Sustained;
use crate::alert::Failure;
use crate::health::disk::GIB;

/// Almost out of RAM: less than this share is available …
const AVAILABLE_PERCENT: u64 = 5;
/// … and swap cannot absorb more.
const SWAP_FREE_PERCENT: u64 = 10;
/// Or: every task waited for memory for this share of the last minute.
const STALLED_PERCENT: f32 = 15.0;
/// How many programs the dialog lists.
const LISTED: usize = 5;

/// `full` is the PSI figure, if the kernel provides it.
fn severe(memory: &Memory, full: Option<f32>) -> bool {
    let short = |part: u64, whole: u64, percent: u64| part < whole / 100 * percent;
    let exhausted = short(memory.available, memory.total, AVAILABLE_PERCENT)
        && (memory.swap_total == 0 || short(memory.swap_free, memory.swap_total, SWAP_FREE_PERCENT));
    exhausted || full.is_some_and(|f| f >= STALLED_PERCENT)
}

fn used_percent(free: u64, total: u64) -> u8 {
    (total.saturating_sub(free) * 100).checked_div(total).unwrap_or(0).min(100) as u8
}

fn failure(memory: &Memory, programs: &[(String, u64)]) -> (Failure, String) {
    let swap_percent = (memory.swap_total > 0).then(|| used_percent(memory.swap_free, memory.swap_total));
    let list = programs
        .iter()
        .map(|(name, bytes)| format!("{:>6.1} GB  {name}", *bytes as f64 / GIB as f64))
        .collect::<Vec<_>>()
        .join("\n");
    let failure = Failure::MemoryPressure {
        ram_percent: used_percent(memory.available, memory.total),
        swap_percent,
        largest: programs.first().map(|(name, _)| name.clone()),
    };
    (failure, list)
}

#[derive(Debug, Default)]
pub struct MemoryMonitor(Sustained);

impl MemoryMonitor {
    pub fn check(&mut self) -> Option<(Failure, String)> {
        let proc = Path::new(sensors::PROC);
        let memory = sensors::parse_meminfo(&std::fs::read_to_string(proc.join("meminfo")).ok()?)?;
        let full = std::fs::read_to_string(proc.join("pressure/memory"))
            .ok()
            .and_then(|text| sensors::parse_full_pressure(&text));
        if !self.0.observe(severe(&memory, full), Instant::now()) {
            return None;
        }
        Some(failure(&memory, &sensors::largest_programs(proc, LISTED)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory(available: u64, swap_total: u64, swap_free: u64) -> Memory {
        Memory { total: 1000, available, swap_total, swap_free }
    }

    #[test]
    fn needs_both_ram_and_swap_to_run_out_or_heavy_stalls() {
        assert!(severe(&memory(30, 1000, 50), None));
        assert!(severe(&memory(30, 0, 0), None));
        // Swap still has room, or RAM does.
        assert!(!severe(&memory(30, 1000, 500), Some(2.0)));
        assert!(!severe(&memory(500, 1000, 0), None));
        assert!(severe(&memory(500, 1000, 900), Some(20.0)));
    }

    #[test]
    fn reports_usage_and_the_largest_program() {
        let programs = [("game".to_owned(), 8 * GIB), ("browser".to_owned(), GIB / 2)];
        let (failure_with_swap, list) = failure(&memory(30, 1000, 80), &programs);
        assert_eq!(
            failure_with_swap,
            Failure::MemoryPressure { ram_percent: 97, swap_percent: Some(92), largest: Some("game".into()) }
        );
        assert_eq!(list, "   8.0 GB  game\n   0.5 GB  browser");
        assert_eq!(
            failure(&memory(40, 0, 0), &[]).0,
            Failure::MemoryPressure { ram_percent: 96, swap_percent: None, largest: None }
        );
    }
}
