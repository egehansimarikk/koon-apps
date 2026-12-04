//! NVIDIA telemetry through `nvidia-smi`, shared by `koon-perf` and the
//! `koon-hub` error watcher. Callers skip it while the GPU is
//! runtime-suspended ([`crate::pci::all_suspended`]): querying would wake it.

use std::time::Duration;

use crate::cmd::{SysError, run_ok};

/// One row of `nvidia-smi --query-gpu=name,utilization.gpu,temperature.gpu,memory.used,memory.total`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NvidiaGpu {
    pub name: String,
    /// GPU utilisation in percent.
    pub utilization: Option<f32>,
    /// Core temperature in °C.
    pub temperature_c: Option<f32>,
    /// VRAM in MiB.
    pub memory_used_mib: Option<f32>,
    pub memory_total_mib: Option<f32>,
}

impl NvidiaGpu {
    /// VRAM usage in percent, if both values are known.
    pub fn memory_percent(&self) -> Option<f32> {
        match (self.memory_used_mib, self.memory_total_mib) {
            (Some(used), Some(total)) if total > 0.0 => Some(used / total * 100.0),
            _ => None,
        }
    }
}

/// The `--query-gpu` field list matching [`parse_nvidia_smi_csv`].
pub const NVIDIA_QUERY: &str = "name,utilization.gpu,temperature.gpu,memory.used,memory.total";

fn nvidia_number(field: &str) -> Option<f32> {
    let field = field.trim();
    // `[N/A]`, `[Not Supported]`, `N/A`, plus units when `nounits` was omitted.
    let numeric = field.trim_end_matches(|c: char| c.is_alphabetic() || c == '%' || c == ' ');
    numeric.trim().parse().ok().filter(|v: &f32| v.is_finite())
}

/// Parses `nvidia-smi --format=csv,noheader,nounits` output (one GPU per line).
///
/// Malformed lines are skipped; unavailable values become `None`.
pub fn parse_nvidia_smi_csv(output: &str) -> Vec<NvidiaGpu> {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            // The GPU name is the only field that could contain a comma, so
            // split the four numeric fields from the right.
            let mut fields = line.rsplitn(5, ',');
            let total = fields.next()?;
            let used = fields.next()?;
            let temp = fields.next()?;
            let util = fields.next()?;
            let name = fields.next()?.trim();
            if name.is_empty() {
                return None;
            }
            Some(NvidiaGpu {
                name: name.to_owned(),
                utilization: nvidia_number(util),
                temperature_c: nvidia_number(temp),
                memory_used_mib: nvidia_number(used),
                memory_total_mib: nvidia_number(total),
            })
        })
        .collect()
}

/// Queries all NVIDIA GPUs. Empty if `nvidia-smi` reported none it could parse.
pub async fn query(timeout: Duration) -> Result<Vec<NvidiaGpu>, SysError> {
    let query = format!("--query-gpu={NVIDIA_QUERY}");
    let out = run_ok("nvidia-smi", &[&query, "--format=csv,noheader,nounits"], timeout).await?;
    Ok(parse_nvidia_smi_csv(&out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_single_gpu() {
        let out = "NVIDIA GeForce RTX 5060 Laptop GPU, 0, 43.09, 43, 8151\n";
        let gpus = parse_nvidia_smi_csv(out);
        assert_eq!(
            gpus,
            [NvidiaGpu {
                name: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
                utilization: Some(0.0),
                temperature_c: Some(43.09),
                memory_used_mib: Some(43.0),
                memory_total_mib: Some(8151.0),
            }]
        );
        assert!((gpus[0].memory_percent().unwrap() - 0.5275).abs() < 0.01);
    }

    #[test]
    fn nvidia_multi_gpu_and_unavailable_fields() {
        let out = "\
NVIDIA RTX A6000, 87, 71, 40213, 49140
Tesla K80, [N/A], [Not Supported], 0, 11441

garbage line
NVIDIA, Weird, Name, 5 %, 50 C, 100 MiB, 200 MiB
";
        let gpus = parse_nvidia_smi_csv(out);
        assert_eq!(gpus.len(), 3);
        assert_eq!(gpus[0].utilization, Some(87.0));
        assert_eq!(gpus[1].name, "Tesla K80");
        assert_eq!(gpus[1].utilization, None);
        assert_eq!(gpus[1].temperature_c, None);
        assert_eq!(gpus[1].memory_total_mib, Some(11441.0));
        assert_eq!(gpus[2].name, "NVIDIA, Weird, Name");
        assert_eq!(gpus[2].utilization, Some(5.0));
        assert_eq!(gpus[2].memory_used_mib, Some(100.0));
        assert!(NvidiaGpu::default().memory_percent().is_none());
    }

    #[test]
    fn nvidia_empty_or_error_output() {
        assert!(parse_nvidia_smi_csv("").is_empty());
        assert!(
            parse_nvidia_smi_csv(
                "NVIDIA-SMI has failed because it couldn't communicate with the NVIDIA driver."
            )
            .is_empty()
        );
    }
}
