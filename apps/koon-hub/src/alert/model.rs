//! What failed, how to explain it, and what the user can do about it.

use std::time::Duration;

use koon_ipc::udisks::DriveFault;
use koon_sys::{CommandSpec, run};
use serde::{Deserialize, Serialize};

use crate::bootc::{self, Engine};
use crate::health::disk::{self, GIB};
use crate::health::gpu::GpuCause;
use crate::health::thermal::Sensor;
use crate::recipes;
use koon_i18n::Lang;

const OS_UPDATE_UNIT: &str = "bootc-fetch-apply-updates.service";
const JOURNAL_LINES: &str = "100";
const JOURNAL_TIMEOUT: Duration = Duration::from_secs(20);
/// Removes unused Flatpak runtimes as the user, then runs the (privileged)
/// command passed as arguments, even if the first step failed.
const CLEAN_SCRIPT: &str = "status=0\n\
    if command -v flatpak >/dev/null 2>&1; then flatpak uninstall --unused -y --noninteractive || status=$?; fi\n\
    \"$@\" || exit $?\n\
    exit $status";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    #[default]
    System,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
// The names are the payload's `kind` values, which read best with the suffix.
#[allow(clippy::enum_variant_names)]
pub enum Failure {
    UnitFailed {
        unit: String,
        #[serde(default)]
        scope: Scope,
    },
    OsUpdateFailed,
    FlatpakUpdateFailed,
    RollbackFailed,
    LayerResetFailed,
    RecipeFailed {
        recipe: String,
    },
    InstallFailed {
        component: String,
    },
    UninstallFailed {
        component: String,
    },
    LowDiskSpace {
        mount: String,
        free_bytes: u64,
        #[serde(default)]
        critical: bool,
    },
    GpuDriver {
        cause: GpuCause,
    },
    Overheating {
        sensor: Sensor,
        celsius: u16,
    },
    MemoryPressure {
        ram_percent: u8,
        #[serde(default)]
        swap_percent: Option<u8>,
        /// The program using the most memory.
        #[serde(default)]
        largest: Option<String>,
    },
    DriveHealth {
        model: String,
        fault: DriveFault,
    },
}

/// The JSON accepted by `koon-hub --alert --payload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payload {
    #[serde(flatten)]
    pub failure: Failure,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Journal or command output. For units it is read from the journal when
    /// empty.
    #[serde(default)]
    pub log: String,
}

/// Unit names end up on privileged command lines, so only plain service names
/// that cannot be mistaken for an option are accepted.
pub fn valid_unit_name(name: &str) -> bool {
    name.len() <= 255
        && name.strip_suffix(".service").is_some_and(|stem| !stem.is_empty())
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "@._:-\\".contains(c))
}

impl Payload {
    pub fn new(failure: Failure) -> Self {
        Self { failure, exit_code: None, log: String::new() }
    }

    pub fn parse(json: &str) -> Result<Self, String> {
        let payload: Self = serde_json::from_str(json).map_err(|e| format!("invalid payload: {e}"))?;
        payload.validate()?;
        Ok(payload)
    }

    /// Rejects anything that must not reach a command line.
    pub fn validate(&self) -> Result<(), String> {
        match &self.failure {
            Failure::UnitFailed { unit, .. } if !valid_unit_name(unit) => {
                Err(format!("invalid unit name: {unit:?}"))
            }
            Failure::RecipeFailed { recipe } if recipes::find(recipe).is_none() => {
                Err(format!("unknown recipe: {recipe:?}"))
            }
            Failure::LowDiskSpace { mount, .. } if !disk::CHECKED_PATHS.contains(&mount.as_str()) => {
                Err(format!("unknown mount: {mount:?}"))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Retry,
    RestartService,
    RollbackOs,
    CleanCaches,
    OpenMaintenance,
    PowerSaver,
    OpenPerformance,
    EnrollKey,
    RebuildDriver,
    Dismiss,
}

impl Failure {
    pub fn is_os_update(&self) -> bool {
        match self {
            Self::OsUpdateFailed => true,
            Self::UnitFailed { unit, scope: Scope::System } => unit == OS_UPDATE_UNIT,
            _ => false,
        }
    }

    /// The unit or recipe concerned.
    pub fn subject(&self) -> Option<&str> {
        match self {
            Self::UnitFailed { unit, .. } => Some(unit),
            Self::RecipeFailed { recipe } => Some(recipe),
            Self::InstallFailed { component } | Self::UninstallFailed { component } => Some(component),
            Self::Overheating { sensor, .. } => Some(sensor.label()),
            Self::DriveHealth { model, .. } => (!model.is_empty()).then_some(model.as_str()),
            Self::LowDiskSpace { mount, .. } => Some(mount),
            Self::GpuDriver { .. } => Some("NVIDIA"),
            _ => None,
        }
    }

    /// A line with the measured values, if the failure has any.
    pub fn detail(&self, lang: Lang) -> Option<String> {
        match self {
            Self::LowDiskSpace { mount, free_bytes, .. } => {
                let free = format!("{:.1} GB", *free_bytes as f64 / GIB as f64);
                let args = [("mount", mount.as_str()), ("free", &lang.decimal(&free))];
                Some(lang.tf("hub.alert.free_space_on", &args))
            }
            Self::Overheating { sensor, celsius } => {
                let args = [("sensor", sensor.label()), ("celsius", &celsius.to_string())];
                Some(lang.tf("hub.alert.temperature_now", &args))
            }
            Self::MemoryPressure { ram_percent, swap_percent, largest } => {
                let ram = ram_percent.to_string();
                let mut detail = match swap_percent {
                    Some(swap) => {
                        lang.tf("hub.alert.memory_usage", &[("ram", &ram), ("swap", &swap.to_string())])
                    }
                    None => lang.tf("hub.alert.memory_usage_no_swap", &[("ram", &ram)]),
                };
                if let Some(name) = largest {
                    detail.push_str(" · ");
                    detail.push_str(&lang.tf("hub.alert.largest_program", &[("name", name)]));
                }
                Some(detail)
            }
            Self::DriveHealth { model, .. } if !model.is_empty() => Some(model.clone()),
            _ => None,
        }
    }

    pub fn title(&self, lang: Lang) -> &'static str {
        let key = match self {
            Self::OsUpdateFailed => "hub.alert.system_update_failed",
            Self::FlatpakUpdateFailed => "hub.alert.app_update_failed",
            Self::RollbackFailed => "hub.alert.rollback_failed",
            Self::LayerResetFailed => "hub.alert.removing_layered_packages_failed",
            Self::RecipeFailed { .. } => "hub.alert.setup_task_failed",
            Self::InstallFailed { .. } => "hub.alert.installation_failed",
            Self::UninstallFailed { .. } => "hub.alert.uninstall_failed",
            Self::Overheating { sensor: Sensor::Cpu, .. } => "hub.alert.cpu_is_overheating",
            Self::Overheating { sensor: Sensor::Gpu, .. } => "hub.alert.gpu_is_overheating",
            Self::MemoryPressure { .. } => "hub.alert.memory_is_almost_full",
            Self::DriveHealth { fault: DriveFault::Temperature, .. } => "hub.alert.drive_is_overheating",
            Self::DriveHealth { .. } => "hub.alert.drive_health_warning",
            Self::LowDiskSpace { critical: true, .. } => "hub.alert.disk_space_is_critically_low",
            Self::LowDiskSpace { .. } => "hub.alert.disk_space_is_running_low",
            Self::GpuDriver { cause: GpuCause::SecureBoot } => "hub.alert.secure_boot_blocked_nvidia_driver",
            Self::GpuDriver { cause: GpuCause::Driver } => "hub.alert.there_is_problem_with_nvidia",
            Self::UnitFailed { unit, .. } => match unit.as_str() {
                OS_UPDATE_UNIT => "hub.alert.background_os_update_failed",
                "bluetooth.service" => "hub.alert.bluetooth_stopped_working",
                "pipewire.service" | "pipewire-pulse.service" | "wireplumber.service" => {
                    "hub.alert.audio_service_stopped"
                }
                "NetworkManager.service" => "hub.alert.network_service_failed",
                "supergfxd.service" => "hub.alert.graphics_switching_service_failed",
                "nvidia-powerd.service" => "hub.alert.nvidia_power_service_failed",
                _ => "hub.alert.system_service_failed",
            },
        };
        lang.t(key)
    }

    pub fn explanation(&self, lang: Lang) -> &'static str {
        let key = match self {
            _ if self.is_os_update() => "hub.alert.system_could_not_download_or",
            Self::OsUpdateFailed => unreachable!("handled above"),
            Self::FlatpakUpdateFailed => "hub.alert.some_apps_could_not_be",
            Self::RollbackFailed => "hub.alert.previous_version_could_not_be",
            Self::LayerResetFailed => "hub.alert.layered_packages_are_still_installed",
            Self::RecipeFailed { .. } => "hub.alert.setup_task_stopped_before_finishing",
            Self::InstallFailed { .. } => "hub.alert.component_was_not_installed",
            Self::UninstallFailed { .. } => "hub.alert.component_was_not_removed",
            Self::Overheating { .. } => "hub.alert.overheating_advice",
            Self::MemoryPressure { .. } => "hub.alert.memory_advice",
            Self::DriveHealth { fault, .. } => match fault {
                DriveFault::Temperature => "hub.alert.drive_temperature_advice",
                DriveFault::BackupMemory => "hub.alert.drive_backup_memory_advice",
                DriveFault::SpareLow => "hub.alert.drive_spare_advice",
                DriveFault::Failing => "hub.alert.drive_failing_advice",
                DriveFault::ReadOnly => "hub.alert.drive_read_only_advice",
            },
            Self::LowDiskSpace { .. } => "hub.alert.bootc_image_updates_need_free",
            Self::GpuDriver { cause: GpuCause::SecureBoot } => "hub.alert.secure_boot_refused_to_load",
            Self::GpuDriver { cause: GpuCause::Driver } => "hub.alert.graphics_driver_did_not_load",
            Self::UnitFailed { unit, .. } => match unit.as_str() {
                "bluetooth.service" => "hub.alert.wireless_mice_keyboards_and_headphones",
                "pipewire.service" | "pipewire-pulse.service" | "wireplumber.service" => {
                    "hub.alert.sound_and_microphone_may_not"
                }
                "NetworkManager.service" => "hub.alert.wired_and_wi_fi_connections",
                "supergfxd.service" => "hub.alert.switching_between_graphics_cards_will",
                "nvidia-powerd.service" => "hub.alert.graphics_still_work_but_laptop",
                _ => "hub.alert.part_of_system_stopped_unexpectedly",
            },
        };
        lang.t(key)
    }

    /// The buttons to offer, in order; the last one is always `Dismiss`.
    pub fn actions(&self, can_rollback: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        if self.is_os_update() {
            actions.push(Action::Retry);
        } else {
            match self {
                Self::UnitFailed { .. } => actions.push(Action::RestartService),
                Self::FlatpakUpdateFailed | Self::RecipeFailed { .. } => actions.push(Action::Retry),
                Self::LowDiskSpace { .. } => {
                    actions.extend([Action::CleanCaches, Action::OpenMaintenance]);
                }
                Self::GpuDriver { cause: GpuCause::SecureBoot } => actions.push(Action::EnrollKey),
                Self::GpuDriver { cause: GpuCause::Driver } => actions.push(Action::RebuildDriver),
                Self::Overheating { .. } => {
                    actions.extend([Action::PowerSaver, Action::OpenPerformance]);
                }
                Self::MemoryPressure { .. } => actions.push(Action::OpenPerformance),
                _ => {}
            }
        }
        let rollback_helps = self.is_os_update()
            || matches!(self, Self::RollbackFailed | Self::GpuDriver { cause: GpuCause::Driver });
        if can_rollback && rollback_helps {
            actions.push(Action::RollbackOs);
        }
        actions.push(Action::Dismiss);
        actions
    }

    /// The command behind an action. `elevate` wraps the privileged ones.
    pub fn command(
        &self,
        action: Action,
        engine: Option<Engine>,
        elevate: impl Fn(CommandSpec) -> CommandSpec,
    ) -> Option<CommandSpec> {
        match (action, self) {
            (Action::Retry, _) if self.is_os_update() => engine.map(bootc::upgrade_command).map(elevate),
            (Action::Retry, Self::FlatpakUpdateFailed) => Some(crate::transfer::flatpak_update_command()),
            (Action::Retry, Self::RecipeFailed { recipe }) => recipes::find(recipe).map(|r| r.command()),
            (Action::RollbackOs, _) => engine.map(bootc::rollback_command).map(elevate),
            (Action::CleanCaches, Self::LowDiskSpace { .. }) => {
                let vacuum = elevate(CommandSpec::new("journalctl", &["--vacuum-size=200M"]));
                let mut args = vec!["-c".to_owned(), CLEAN_SCRIPT.to_owned(), "koon-clean".to_owned()];
                args.push(vacuum.program);
                args.extend(vacuum.args);
                Some(CommandSpec { program: "sh".into(), args })
            }
            (Action::PowerSaver, Self::Overheating { .. }) => Some(power_saver_command()),
            (Action::EnrollKey, Self::GpuDriver { cause: GpuCause::SecureBoot }) => {
                recipes::find(recipes::SECURE_BOOT).map(|r| r.command())
            }
            (Action::RebuildDriver, Self::GpuDriver { cause: GpuCause::Driver }) => {
                Some(elevate(CommandSpec::new("akmods", &["--force"])))
            }
            (Action::RestartService, Self::UnitFailed { unit, scope }) => Some(match scope {
                Scope::System => elevate(CommandSpec::new("systemctl", &["restart", unit])),
                // pkexec would talk to root's user manager instead of ours.
                Scope::User => CommandSpec::new("systemctl", &["--user", "restart", unit]),
            }),
            _ => None,
        }
    }
}

/// Needs no password: any local session may change the power profile.
pub fn power_saver_command() -> CommandSpec {
    CommandSpec::new("powerprofilesctl", &["set", "power-saver"])
}

fn scoped<'a>(scope: Scope, args: &[&'a str]) -> Vec<&'a str> {
    let mut full = if scope == Scope::User { vec!["--user"] } else { Vec::new() };
    full.extend_from_slice(args);
    full
}

/// `true` once the unit reports `active`.
pub async fn is_active(unit: &str, scope: Scope) -> bool {
    run("systemctl", &scoped(scope, &["is-active", unit]), JOURNAL_TIMEOUT)
        .await
        .is_ok_and(|o| o.stdout.trim() == "active")
}

/// This boot's journal for `unit`. Reading system units needs an
/// administrator account; journalctl's explanation is shown otherwise.
pub async fn journal(unit: &str, scope: Scope) -> String {
    let args =
        scoped(scope, &["--unit", unit, "--boot", "--lines", JOURNAL_LINES, "--no-pager", "-o", "short-iso"]);
    match run("journalctl", &args, JOURNAL_TIMEOUT).await {
        Ok(out) => [out.stdout.trim_end(), out.stderr.trim_end()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Err(err) => err.to_string(),
    }
}

/// This boot's journal lines about the NVIDIA driver and its build.
pub async fn gpu_journal() -> String {
    let args = [
        "--boot",
        "--lines",
        JOURNAL_LINES,
        "--no-pager",
        "-o",
        "short-iso",
        "--case-sensitive=no",
        "--grep=nvidia|nvrm|akmods|pkcs#7|key was rejected",
    ];
    match run("journalctl", &args, JOURNAL_TIMEOUT).await {
        Ok(out) => out.stdout.trim_end().to_owned(),
        Err(err) => err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(name: &str, scope: Scope) -> Failure {
        Failure::UnitFailed { unit: name.into(), scope }
    }

    fn pkexec(spec: CommandSpec) -> CommandSpec {
        koon_sys::elevate_with(spec, false, true)
    }

    fn command(failure: &Failure, action: Action, engine: Option<Engine>) -> Option<String> {
        failure.command(action, engine, pkexec).map(|c| c.display())
    }

    #[test]
    fn payload_parsing() {
        let p =
            Payload::parse(r#"{"kind":"unit_failed","unit":"bluetooth.service","exit_code":1,"log":"boom"}"#)
                .unwrap();
        assert_eq!(p.failure, unit("bluetooth.service", Scope::System));
        assert_eq!((p.exit_code, p.log.as_str()), (Some(1), "boom"));
        assert_eq!(Payload::parse(&serde_json::to_string(&p).unwrap()).unwrap(), p);
        assert_eq!(
            Payload::parse(r#"{"kind":"os_update_failed"}"#).unwrap().failure,
            Failure::OsUpdateFailed
        );

        assert!(Payload::parse(r#"{"kind":"nope"}"#).is_err());
        assert!(Payload::parse(r#"{"kind":"recipe_failed","recipe":"evil"}"#).is_err());
        assert!(Payload::parse(r#"{"kind":"unit_failed","unit":"--now.service"}"#).is_err());
    }

    #[test]
    fn unit_names() {
        for good in ["bluetooth.service", "getty@tty1.service", "app-a\\x2db.service"] {
            assert!(valid_unit_name(good), "{good}");
        }
        for bad in ["", ".service", "-a.service", "a.timer", "a b.service", "a;rm.service", "../a.service"] {
            assert!(!valid_unit_name(bad), "{bad}");
        }
    }

    #[test]
    fn localized_titles() {
        let f = unit(OS_UPDATE_UNIT, Scope::System);
        assert_eq!(f.title(Lang::En), "Background OS update failed");
        assert_eq!(f.title(Lang::Tr), "Arka plan sistem güncellemesi başarısız oldu");
        assert_eq!(Failure::OsUpdateFailed.explanation(Lang::En), f.explanation(Lang::En));
    }

    #[test]
    fn actions_match_the_failure() {
        use Action::*;
        let os = unit(OS_UPDATE_UNIT, Scope::System);
        assert_eq!(os.actions(true), [Retry, RollbackOs, Dismiss]);
        assert_eq!(os.actions(false), [Retry, Dismiss]);
        assert_eq!(unit("bluetooth.service", Scope::System).actions(true), [RestartService, Dismiss]);
        assert_eq!(Failure::FlatpakUpdateFailed.actions(true), [Retry, Dismiss]);
        assert_eq!(Failure::RollbackFailed.actions(true), [RollbackOs, Dismiss]);
        assert_eq!(Failure::LayerResetFailed.actions(true), [Dismiss]);
    }

    #[test]
    fn action_commands() {
        let bt = unit("bluetooth.service", Scope::System);
        assert_eq!(
            command(&bt, Action::RestartService, None).unwrap(),
            "pkexec systemctl restart bluetooth.service"
        );
        let audio = unit("pipewire.service", Scope::User);
        assert_eq!(
            command(&audio, Action::RestartService, None).unwrap(),
            "systemctl --user restart pipewire.service"
        );
        let os = Failure::OsUpdateFailed;
        assert_eq!(command(&os, Action::Retry, Some(Engine::Bootc)).unwrap(), "pkexec bootc upgrade");
        assert_eq!(
            command(&os, Action::Retry, Some(Engine::RpmOstree)).unwrap(),
            "pkexec rpm-ostree upgrade"
        );
        assert_eq!(command(&os, Action::Retry, None), None);
        assert!(command(&os, Action::RollbackOs, Some(Engine::Bootc)).unwrap().starts_with("pkexec sh -c"));
        let recipe = Failure::RecipeFailed { recipe: "setup-codecs".into() };
        assert_eq!(command(&recipe, Action::Retry, None).unwrap(), "ujust setup-codecs");
        assert_eq!(command(&bt, Action::Dismiss, None), None);
    }

    fn low_disk(free_bytes: u64) -> Failure {
        Failure::LowDiskSpace { mount: "/sysroot".into(), free_bytes, critical: true }
    }

    #[test]
    fn health_failures() {
        use Action::*;
        let disk = low_disk(GIB + GIB / 2);
        assert_eq!(disk.actions(true), [CleanCaches, OpenMaintenance, Dismiss]);
        assert_eq!(disk.detail(Lang::En).unwrap(), "Free space on /sysroot: 1.5 GB");
        assert_eq!(disk.detail(Lang::Tr).unwrap(), "/sysroot üzerinde boş alan: 1,5 GB");
        assert!(disk.explanation(Lang::En).contains("bootc"));

        let secure_boot = Failure::GpuDriver { cause: GpuCause::SecureBoot };
        assert_eq!(secure_boot.actions(true), [EnrollKey, Dismiss]);
        assert_eq!(command(&secure_boot, EnrollKey, None).unwrap(), "ujust koon-secureboot");
        let driver = Failure::GpuDriver { cause: GpuCause::Driver };
        assert_eq!(driver.actions(true), [RebuildDriver, RollbackOs, Dismiss]);
        assert_eq!(driver.actions(false), [RebuildDriver, Dismiss]);
        assert_eq!(command(&driver, RebuildDriver, None).unwrap(), "pkexec akmods --force");
        assert_eq!(command(&secure_boot, RebuildDriver, None), None);

        let payload = Payload::new(driver);
        assert_eq!(Payload::parse(&serde_json::to_string(&payload).unwrap()).unwrap(), payload);
        assert!(Payload::parse(r#"{"kind":"low_disk_space","mount":"/etc","free_bytes":1}"#).is_err());
    }

    #[test]
    fn hardware_warnings_explain_and_suggest() {
        use Action::*;
        let hot = Failure::Overheating { sensor: Sensor::Gpu, celsius: 94 };
        assert_eq!(hot.actions(true), [PowerSaver, OpenPerformance, Dismiss]);
        assert_eq!(command(&hot, PowerSaver, None).unwrap(), "powerprofilesctl set power-saver");
        assert_eq!(hot.title(Lang::En), "The graphics card is overheating");
        assert_eq!(hot.detail(Lang::En).unwrap(), "GPU temperature: 94 °C");

        let memory =
            Failure::MemoryPressure { ram_percent: 97, swap_percent: Some(92), largest: Some("game".into()) };
        assert_eq!(memory.actions(true), [OpenPerformance, Dismiss]);
        assert_eq!(command(&memory, PowerSaver, None), None);
        assert_eq!(
            memory.detail(Lang::En).unwrap(),
            "RAM 97% used, swap 92% used · Using the most memory: game"
        );

        let drive = Failure::DriveHealth { model: "SSD 1TB".into(), fault: DriveFault::Failing };
        assert_eq!(drive.actions(true), [Dismiss]);
        assert_eq!(drive.detail(Lang::En).unwrap(), "SSD 1TB");
        assert!(drive.explanation(Lang::En).contains("Back up"));
        let unnamed = Failure::DriveHealth { model: String::new(), fault: DriveFault::Failing };
        assert_eq!((unnamed.subject(), unnamed.detail(Lang::En)), (None, None));

        // Every variant survives the trip to the dialog process, in every language.
        let faults = [
            DriveFault::Temperature,
            DriveFault::BackupMemory,
            DriveFault::SpareLow,
            DriveFault::Failing,
            DriveFault::ReadOnly,
        ];
        let drives = faults.map(|fault| Failure::DriveHealth { model: "m".into(), fault });
        let removed = Failure::UninstallFailed { component: "Lutris".into() };
        for failure in [hot, memory, removed].into_iter().chain(drives) {
            for lang in Lang::ALL {
                for text in [failure.title(lang), failure.explanation(lang)] {
                    assert!(!text.starts_with("hub."), "{}: {text}", lang.code());
                }
            }
            let payload = Payload::new(failure);
            assert_eq!(Payload::parse(&serde_json::to_string(&payload).unwrap()).unwrap(), payload);
        }
    }

    /// Runs the real cleanup script with stubbed tools.
    #[test]
    fn clean_script_runs_both_steps_and_reports_failures() {
        let spec = low_disk(0).command(Action::CleanCaches, None, pkexec).unwrap();
        assert_eq!(spec.program, "sh");
        assert_eq!(&spec.args[2..], ["koon-clean", "pkexec", "journalctl", "--vacuum-size=200M"]);
        for (flatpak, pkexec, expected) in [(0, 0, 0), (1, 0, 1), (0, 126, 126), (1, 126, 126)] {
            let script = format!(
                "flatpak() {{ echo \"flatpak $*\"; return {flatpak}; }}\n\
                 pkexec() {{ echo \"pkexec $*\"; return {pkexec}; }}\n{}",
                spec.args[1]
            );
            let out = std::process::Command::new("sh")
                .args(["-c", &script])
                .args(&spec.args[2..])
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                "flatpak uninstall --unused -y --noninteractive\npkexec journalctl --vacuum-size=200M\n"
            );
            assert_eq!(out.status.code(), Some(expected));
        }
    }
}
