//! What failed, how to explain it, and what the user can do about it.

use std::time::Duration;

use koon_sys::{CommandSpec, run};
use serde::{Deserialize, Serialize};

use crate::bootc::{self, Engine};
use crate::health::disk::{self, GIB};
use crate::health::gpu::GpuCause;
use crate::i18n::Lang;
use crate::recipes;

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
    LowDiskSpace {
        mount: String,
        free_bytes: u64,
        #[serde(default)]
        critical: bool,
    },
    GpuDriver {
        cause: GpuCause,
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
            Self::InstallFailed { component } => Some(component),
            Self::LowDiskSpace { mount, .. } => Some(mount),
            Self::GpuDriver { .. } => Some("NVIDIA"),
            _ => None,
        }
    }

    /// A line with the measured values, if the failure has any.
    pub fn detail(&self, lang: Lang) -> Option<String> {
        let Self::LowDiskSpace { mount, free_bytes, .. } = self else { return None };
        let free = format!("{:.1} GB", *free_bytes as f64 / GIB as f64);
        Some(match lang {
            Lang::En => format!("Free space on {mount}: {free}"),
            Lang::Tr => format!("{mount} üzerinde boş alan: {}", free.replace('.', ",")),
        })
    }

    pub fn title(&self, lang: Lang) -> &'static str {
        let (en, tr) = match self {
            Self::OsUpdateFailed => ("System update failed", "Sistem güncellemesi başarısız oldu"),
            Self::FlatpakUpdateFailed => ("App update failed", "Uygulama güncellemesi başarısız oldu"),
            Self::RollbackFailed => ("Rollback failed", "Geri alma başarısız oldu"),
            Self::LayerResetFailed => ("Removing layered packages failed", "Katmanlı paketler kaldırılamadı"),
            Self::RecipeFailed { .. } => ("Setup task failed", "Kurulum görevi başarısız oldu"),
            Self::InstallFailed { .. } => ("Installation failed", "Kurulum başarısız oldu"),
            Self::LowDiskSpace { critical: true, .. } => {
                ("Disk space is critically low", "Disk alanı kritik düzeyde az")
            }
            Self::LowDiskSpace { .. } => ("Disk space is running low", "Disk alanı azalıyor"),
            Self::GpuDriver { cause: GpuCause::SecureBoot } => {
                ("Secure Boot blocked the NVIDIA driver", "Secure Boot NVIDIA sürücüsünü engelledi")
            }
            Self::GpuDriver { cause: GpuCause::Driver } => {
                ("There is a problem with the NVIDIA driver", "NVIDIA sürücüsünde sorun var")
            }
            Self::UnitFailed { unit, .. } => match unit.as_str() {
                OS_UPDATE_UNIT => {
                    ("Background OS update failed", "Arka plan sistem güncellemesi başarısız oldu")
                }
                "bluetooth.service" => ("Bluetooth stopped working", "Bluetooth çalışmayı durdurdu"),
                "pipewire.service" | "pipewire-pulse.service" | "wireplumber.service" => {
                    ("The audio service stopped", "Ses hizmeti durdu")
                }
                "NetworkManager.service" => ("The network service failed", "Ağ hizmeti başarısız oldu"),
                "supergfxd.service" => {
                    ("Graphics switching service failed", "Ekran kartı geçiş hizmeti başarısız oldu")
                }
                "nvidia-powerd.service" => {
                    ("The NVIDIA power service failed", "NVIDIA güç hizmeti başarısız oldu")
                }
                _ => ("A system service failed", "Bir sistem hizmeti başarısız oldu"),
            },
        };
        match lang {
            Lang::En => en,
            Lang::Tr => tr,
        }
    }

    pub fn explanation(&self, lang: Lang) -> &'static str {
        let (en, tr) = match self {
            _ if self.is_os_update() => (
                "The system could not download or prepare the new version. You are still running the \
                 current one and nothing was lost. Check your internet connection and free disk space, \
                 then try again.",
                "Sistem yeni sürümü indiremedi veya hazırlayamadı. Mevcut sürümü kullanmaya devam \
                 ediyorsunuz, hiçbir şey kaybolmadı. İnternet bağlantınızı ve boş disk alanını \
                 denetleyip yeniden deneyin.",
            ),
            Self::OsUpdateFailed => unreachable!("handled above"),
            Self::FlatpakUpdateFailed => (
                "Some apps could not be updated. The installed versions keep working.",
                "Bazı uygulamalar güncellenemedi. Kurulu sürümler çalışmaya devam eder.",
            ),
            Self::RollbackFailed => (
                "The previous version could not be selected. The system will start as before.",
                "Önceki sürüm seçilemedi. Sistem eskisi gibi açılacak.",
            ),
            Self::LayerResetFailed => {
                ("The layered packages are still installed.", "Katmanlı paketler hâlâ kurulu.")
            }
            Self::RecipeFailed { .. } => (
                "The setup task stopped before finishing. It is safe to run it again.",
                "Kurulum görevi tamamlanmadan durdu. Yeniden çalıştırmak güvenlidir.",
            ),
            Self::InstallFailed { .. } => ("The component was not installed.", "Bileşen kurulamadı."),
            Self::LowDiskSpace { .. } => (
                "bootc image updates need free space on the root disk to download and stage a new \
                 deployment, so updates can fail until space is freed. Cleaning caches removes unused \
                 Flatpak runtimes and old system logs; your files are not touched.",
                "bootc imaj güncellemeleri yeni sürümü indirip hazırlamak için kök diskte boş alana \
                 ihtiyaç duyar; yer açılana kadar güncellemeler başarısız olabilir. Önbellek temizliği \
                 kullanılmayan Flatpak çalışma zamanlarını ve eski sistem günlüklerini siler; \
                 dosyalarınıza dokunulmaz.",
            ),
            Self::GpuDriver { cause: GpuCause::SecureBoot } => (
                "Secure Boot refused to load the NVIDIA driver because its signing key is not trusted \
                 on this computer. Enrol the Machine Owner Key (MOK), then reboot and confirm it on the \
                 blue screen.",
                "NVIDIA sürücüsünün imza anahtarı bu bilgisayarda güvenilir olmadığı için Secure Boot \
                 sürücüyü yüklemedi. Machine Owner Key (MOK) anahtarını kaydedin, ardından yeniden \
                 başlatıp mavi ekranda onaylayın.",
            ),
            Self::GpuDriver { cause: GpuCause::Driver } => (
                "The graphics driver did not load or could not be built, so games and external \
                 displays may be slow or not work. Rebuild the driver and reboot, or go back to the \
                 previous system version.",
                "Ekran kartı sürücüsü yüklenemedi veya derlenemedi; oyunlar ve harici ekranlar yavaş \
                 olabilir ya da çalışmayabilir. Sürücüyü yeniden derleyip bilgisayarı yeniden başlatın \
                 veya önceki sistem sürümüne dönün.",
            ),
            Self::UnitFailed { unit, .. } => match unit.as_str() {
                "bluetooth.service" => (
                    "Wireless mice, keyboards and headphones may not connect until it is restarted.",
                    "Hizmet yeniden başlatılana kadar kablosuz fare, klavye ve kulaklıklar \
                     bağlanmayabilir.",
                ),
                "pipewire.service" | "pipewire-pulse.service" | "wireplumber.service" => (
                    "Sound and microphone may not work until the service is restarted.",
                    "Hizmet yeniden başlatılana kadar ses ve mikrofon çalışmayabilir.",
                ),
                "NetworkManager.service" => (
                    "Wired and Wi-Fi connections may not work until it is restarted.",
                    "Hizmet yeniden başlatılana kadar kablolu ve Wi-Fi bağlantıları çalışmayabilir.",
                ),
                "supergfxd.service" => (
                    "Switching between graphics cards will not work until it is restarted.",
                    "Hizmet yeniden başlatılana kadar ekran kartları arasında geçiş yapılamaz.",
                ),
                "nvidia-powerd.service" => (
                    "Graphics still work, but the laptop cannot shift power between the processor and the \
                     NVIDIA GPU. Some computers do not support this service.",
                    "Ekran kartı çalışmaya devam eder, ancak güç işlemci ile NVIDIA kartı arasında \
                     paylaştırılamaz. Bazı bilgisayarlar bu hizmeti desteklemez.",
                ),
                _ => (
                    "Part of the system stopped unexpectedly. Restarting the service usually fixes it.",
                    "Sistemin bir parçası beklenmedik şekilde durdu. Hizmeti yeniden başlatmak \
                     genellikle sorunu çözer.",
                ),
            },
        };
        match lang {
            Lang::En => en,
            Lang::Tr => tr,
        }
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
            (Action::Retry, Self::FlatpakUpdateFailed) => Some(crate::backend::flatpak_update_command()),
            (Action::Retry, Self::RecipeFailed { recipe }) => recipes::find(recipe).map(|r| r.command()),
            (Action::RollbackOs, _) => engine.map(bootc::rollback_command).map(elevate),
            (Action::CleanCaches, Self::LowDiskSpace { .. }) => {
                let vacuum = elevate(CommandSpec::new("journalctl", &["--vacuum-size=200M"]));
                let mut args = vec!["-c".to_owned(), CLEAN_SCRIPT.to_owned(), "koon-clean".to_owned()];
                args.push(vacuum.program);
                args.extend(vacuum.args);
                Some(CommandSpec { program: "sh".into(), args })
            }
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
