//! Pure parsers for command output used by `koon-perf`.

use koon_ipc::{GpuMode, PowerProfile};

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

/// Parses `supergfxctl -g` (current mode).
pub fn parse_supergfx_mode(output: &str) -> Option<GpuMode> {
    output.lines().rev().map(str::trim).filter(|l| !l.is_empty()).find_map(|l| l.parse().ok())
}

/// Parses `supergfxctl -s` (supported modes), accepting either the
/// bracketed list form `[Integrated, Hybrid]` or one mode per line.
pub fn parse_supergfx_supported(output: &str) -> Vec<GpuMode> {
    let mut modes = Vec::new();
    for token in output.split([',', '\n', '[', ']']) {
        if let Ok(mode) = token.trim().parse::<GpuMode>()
            && mode != GpuMode::Unknown
            && !modes.contains(&mode)
        {
            modes.push(mode);
        }
    }
    modes
}

/// What the user must do before a GPU mode change takes effect.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PendingAction {
    #[default]
    None,
    Logout,
    Reboot,
    /// supergfxd requires switching to Integrated before the requested mode.
    SwitchToIntegratedFirst,
    /// The ASUS GPU MUX must be disabled first.
    DisableMux,
    Other(String),
}

impl PendingAction {
    pub fn is_required(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// User-facing explanation for the banner.
    pub fn message(&self, mode: GpuMode) -> String {
        let mode = mode.label();
        match self {
            Self::None => format!("{mode} mode is active."),
            Self::Logout => format!("Log out to finish switching to {mode} mode."),
            Self::Reboot => format!("Reboot to finish switching to {mode} mode."),
            Self::SwitchToIntegratedFirst => {
                "Switch to Integrated mode first, then select the new mode.".to_owned()
            }
            Self::DisableMux => "Disable the GPU MUX (dGPU-only mode) first.".to_owned(),
            Self::Other(text) => text.clone(),
        }
    }
}

/// Parses `supergfxctl -p` (pending user action).
pub fn parse_supergfx_pending(output: &str) -> PendingAction {
    let text = output.trim();
    let lower = text.to_ascii_lowercase();
    if lower.is_empty() || lower.contains("no action") || lower == "nothing" || lower == "none" {
        PendingAction::None
    } else if lower.contains("logout") || lower.contains("log out") {
        PendingAction::Logout
    } else if lower.contains("reboot") || lower.contains("restart") {
        PendingAction::Reboot
    } else if lower.contains("mux") {
        PendingAction::DisableMux
    } else if lower.contains("integrated") {
        PendingAction::SwitchToIntegratedFirst
    } else {
        PendingAction::Other(text.to_owned())
    }
}

/// Parses `powerprofilesctl get`.
pub fn parse_powerprofilesctl_get(output: &str) -> Option<PowerProfile> {
    output.lines().map(str::trim).find_map(|l| l.parse().ok())
}

/// Parses `powerprofilesctl list`, returning `(available, active)`.
///
/// ```text
///   performance:
///     CpuDriver:  amd_pstate
/// * balanced:
///     CpuDriver:  amd_pstate
/// ```
pub fn parse_powerprofilesctl_list(output: &str) -> (Vec<PowerProfile>, Option<PowerProfile>) {
    let mut available = Vec::new();
    let mut active = None;
    for line in output.lines() {
        let Some(name) = line.trim_end().strip_suffix(':') else { continue };
        // Profile headers are indented by at most "* "; detail lines are deeper.
        let (is_active, name) = match name.strip_prefix('*') {
            Some(rest) => (true, rest),
            None if name.starts_with("    ") || name.starts_with('\t') => continue,
            None => (false, name),
        };
        if let Ok(profile) = name.trim().parse::<PowerProfile>() {
            if !available.contains(&profile) {
                available.push(profile);
            }
            if is_active {
                active = Some(profile);
            }
        }
    }
    (available, active)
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

    #[test]
    fn supergfx_mode() {
        assert_eq!(parse_supergfx_mode("Hybrid\n"), Some(GpuMode::Hybrid));
        assert_eq!(parse_supergfx_mode("  Integrated  "), Some(GpuMode::Integrated));
        assert_eq!(parse_supergfx_mode("AsusMuxDgpu"), Some(GpuMode::Dedicated));
        assert_eq!(parse_supergfx_mode("some warning\nVfio\n"), Some(GpuMode::Vfio));
        assert_eq!(parse_supergfx_mode("Error: daemon not running"), None);
    }

    #[test]
    fn supergfx_supported() {
        assert_eq!(
            parse_supergfx_supported("[Integrated, Hybrid]\n"),
            [GpuMode::Integrated, GpuMode::Hybrid]
        );
        assert_eq!(
            parse_supergfx_supported("[Integrated, Hybrid, AsusMuxDgpu, Vfio]"),
            [GpuMode::Integrated, GpuMode::Hybrid, GpuMode::Dedicated, GpuMode::Vfio]
        );
        assert_eq!(
            parse_supergfx_supported("Integrated\nHybrid\nHybrid\n"),
            [GpuMode::Integrated, GpuMode::Hybrid]
        );
        assert!(parse_supergfx_supported("").is_empty());
    }

    #[test]
    fn supergfx_pending() {
        assert_eq!(parse_supergfx_pending("No action required\n"), PendingAction::None);
        assert_eq!(parse_supergfx_pending("Nothing"), PendingAction::None);
        assert_eq!(parse_supergfx_pending("Logout required to complete mode change"), PendingAction::Logout);
        assert_eq!(parse_supergfx_pending("Reboot required"), PendingAction::Reboot);
        assert_eq!(
            parse_supergfx_pending("You must switch to Integrated first"),
            PendingAction::SwitchToIntegratedFirst
        );
        assert_eq!(parse_supergfx_pending("The GPU MUX must be disabled"), PendingAction::DisableMux);
        assert_eq!(parse_supergfx_pending("Something new"), PendingAction::Other("Something new".into()));
        assert!(PendingAction::Logout.is_required());
        assert!(!PendingAction::None.is_required());
        assert!(PendingAction::Reboot.message(GpuMode::Hybrid).contains("Reboot"));
    }

    #[test]
    fn powerprofilesctl_get() {
        assert_eq!(parse_powerprofilesctl_get("balanced\n"), Some(PowerProfile::Balanced));
        assert_eq!(parse_powerprofilesctl_get("power-saver"), Some(PowerProfile::PowerSaver));
        assert_eq!(parse_powerprofilesctl_get(""), None);
    }

    #[test]
    fn powerprofilesctl_list() {
        let out = "\
  performance:
    CpuDriver:\tamd_pstate
    PlatformDriver:\tplatform_profile
    Degraded:   no

* balanced:
    CpuDriver:\tamd_pstate
    PlatformDriver:\tplatform_profile

  power-saver:
    CpuDriver:\tamd_pstate
    PlatformDriver:\tplatform_profile
";
        let (available, active) = parse_powerprofilesctl_list(out);
        assert_eq!(available, [PowerProfile::Performance, PowerProfile::Balanced, PowerProfile::PowerSaver]);
        assert_eq!(active, Some(PowerProfile::Balanced));

        let (available, active) = parse_powerprofilesctl_list("* balanced:\n  power-saver:\n");
        assert_eq!(available, [PowerProfile::Balanced, PowerProfile::PowerSaver]);
        assert_eq!(active, Some(PowerProfile::Balanced));
    }
}
