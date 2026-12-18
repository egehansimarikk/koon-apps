//! The hub driven through its window, on Slint's testing backend.

use koon_m3::App as _;
pub use koon_m3::testing::Ui;
use koon_sys::supervise::{Phase, Progress};
use slint::ComponentHandle;

use super::view::graphics_needs_attention;
use super::*;
use crate::Hub;
use crate::bootc::Image;
use crate::launchers::Status;

/// A hub on a simulated bootc system with no job running.
fn hub(lang: Lang) -> Ui<App> {
    let (mut app, _) = App::new(Shared::plain(lang), Tab::Updates);
    app.tools = Tools { bootc: true, rpm_ostree: true, flatpak: true, ..Tools::default() };
    app.checking = false;
    app.background = false;
    app.image = Some(Ok(SystemImage {
        booted: image("45.20261202"),
        rollback: Some(image("45.20261128")),
        ..SystemImage::default()
    }));
    Ui::new(app, window)
}

fn image(version: &str) -> Image {
    Image { version: Some(version.into()), reference: "ghcr.io/koon/koon-os-kde:latest".into() }
}

fn running(ui: &Ui<App>) -> Option<JobKind> {
    ui.app.job.as_ref().map(|j| j.kind.clone())
}

fn event(ui: &mut Ui<App>, event: JobEvent) {
    let id = ui.app.job.as_ref().expect("a job runs").id;
    ui.send(Message::Job(id, Update::Event(event)));
}

fn exit(ui: &mut Ui<App>, code: i32) {
    event(ui, JobEvent::Exited(code));
}

#[test]
fn stage_update_runs_os_then_flatpak() {
    let mut ui = hub(Lang::En);
    ui.click("Check & Stage Update");
    assert_eq!(running(&ui), Some(JobKind::UpgradeOs));
    assert!(ui.app.job.as_ref().unwrap().spec.display().ends_with("bootc upgrade"));
    exit(&mut ui, 0);
    assert_eq!(running(&ui), Some(JobKind::UpdateFlatpak));
    assert_eq!(ui.app.job.as_ref().unwrap().spec.display(), "flatpak update -y");
    exit(&mut ui, 0);
    assert_eq!(running(&ui), None);
    assert_eq!(ui.app.stage, Some(Stage { os: Some(0), flatpak: Some(0), finished: true }));
}

#[test]
fn dismissing_the_password_prompt_cancels_the_queue() {
    let mut ui = hub(Lang::En);
    ui.send(Message::StageUpdate);
    ui.assert_shows("Waiting for the administrator password…");
    assert!(!ui.can_click("Pause"), "nothing to pause before the password");
    exit(&mut ui, PKEXEC_DISMISSED);
    assert_eq!(running(&ui), None);
    assert!(ui.app.queue.is_empty());
    assert!(matches!(ui.app.notice, Some((Kind::Idle, _))));
}

/// The live card: amount, speed, percentage, pause and resume, cancel.
#[test]
fn transfer_card_shows_amount_speed_and_pause() {
    let mut ui = hub(Lang::Tr);
    ui.send(Message::StageUpdate);
    event(&mut ui, JobEvent::Started);
    let id = ui.app.job.as_ref().unwrap().id;
    let mut rx = 1_000_000_000;
    let mut tick = |ui: &mut Ui<App>, bytes: u64| {
        rx += 7_300_000;
        let progress = Progress {
            phase: Phase::Downloading,
            bytes: Some(bytes),
            total: Some(1_420_000_000),
            steps: Some((12, 40)),
            percent: None,
        };
        ui.send(Message::Job(id, Update::Event(JobEvent::Progress(progress))));
        // The meter measures its own time; a test cannot wait half a second.
        let meter = ui.app.job.as_mut().unwrap().meter.as_mut().unwrap();
        let later = meter_clock(meter) + transfer::TICK;
        meter.tick(Some(rx), later);
        ui.app.sync(&ui.window);
    };
    for n in 1..=6 {
        tick(&mut ui, 418_000_000 + n * 7_300_000);
    }
    let card = ui.window.global::<Hub>().get_transfer();
    assert!(card.active);
    assert_eq!(card.title, "Sistem imajı indiriliyor");
    assert_eq!(card.amount, "462 MB / 1.42 GB");
    assert_eq!(card.speed, "14.6 MB/s");
    assert_eq!(card.percent, "32%");
    assert!(card.detail.starts_with("Katman 12/40 · Süre "), "{}", card.detail);
    ui.assert_shows("İndirilen veri: 462 MB / 1.42 GB");
    ui.assert_shows("İndirme hızı: 14.6 MB/s");

    ui.click("Duraklat");
    event(&mut ui, JobEvent::Paused);
    let card = ui.window.global::<Hub>().get_transfer();
    assert_eq!(card.speed, "0.0 MB/s — Duraklatıldı");
    assert_eq!(card.state, "Duraklatıldı");
    assert!(ui.can_click("Devam Et") && !ui.shows("Duraklat"));

    ui.click("Devam Et");
    event(&mut ui, JobEvent::Resumed);
    assert!(ui.can_click("Duraklat"));

    ui.click("İptal");
    assert!(ui.app.queue.is_empty(), "the apps are not updated after a cancel");
    ui.assert_shows("Durduruluyor…");
    event(&mut ui, JobEvent::Cancelled);
    assert_eq!(running(&ui), None);
    assert!(!ui.window.global::<Hub>().get_transfer().active);
    assert_eq!(ui.app.notice.as_ref().map(|n| n.1.as_str()), Some(Lang::Tr.t("hub.transfer.cancelled")));
    assert_eq!(ui.window.global::<Hub>().get_update_summary(), "");
}

/// The time of the meter's last measurement.
fn meter_clock(meter: &Meter) -> Instant {
    meter.last_tick().expect("the meter runs")
}

#[test]
fn rollback_needs_confirmation_and_blocks_further_updates() {
    let mut ui = hub(Lang::Tr);
    ui.send(Message::SelectTab(Tab::Tools));
    ui.click("Önceki Sürüme Geri Dön");
    assert_eq!(ui.app.confirm, Some(Confirm::Rollback));
    ui.click("Vazgeç");
    assert_eq!(running(&ui), None, "nothing runs after cancelling");

    ui.click("Önceki Sürüme Geri Dön");
    ui.click("Geri Al");
    assert_eq!(running(&ui), Some(JobKind::Rollback));
    exit(&mut ui, 0);
    assert!(ui.app.rollback_pending());
    ui.app.checking = false;
    ui.send(Message::StageUpdate);
    assert_eq!(running(&ui), None, "an update would cancel the rollback");
}

#[test]
fn layered_systems_use_rpm_ostree() {
    let mut ui = hub(Lang::En);
    ui.app.image = Some(Ok(SystemImage {
        booted: image("45.20261202"),
        layered: true,
        layered_packages: vec!["htop".into(), "vim-enhanced".into()],
        ..SystemImage::default()
    }));
    ui.app.sync(&ui.window);
    ui.assert_shows("Update with rpm-ostree");
    let upgrade = ui.app.command_for(&JobKind::UpgradeOs).unwrap();
    assert!(upgrade.display().ends_with("rpm-ostree upgrade"), "{}", upgrade.display());
}

#[test]
fn without_bootc_or_rpm_ostree_only_apps_update() {
    let mut ui = hub(Lang::En);
    ui.app.tools = Tools { flatpak: true, ..Tools::default() };
    ui.app.image = None;
    ui.app.sync(&ui.window);
    ui.assert_shows(Lang::En.t("hub.maintenance.this_is_not_atomic_system"));
    ui.send(Message::SelectTab(Tab::Tools));
    assert!(!ui.can_click("Rollback to Previous Version"));
    ui.send(Message::StageUpdate);
    assert_eq!(running(&ui), Some(JobKind::UpdateFlatpak));
}

#[test]
fn updates_card_lists_the_rollback_slot() {
    let mut ui = hub(Lang::En);
    ui.assert_shows("Previous version (rollback)");
    ui.assert_shows("45.20261128 · ghcr.io/koon/koon-os-kde:latest");
    ui.assert_shows("Available");
    // The button asks first; nothing runs until it is confirmed.
    ui.click("Rollback to Previous Version");
    assert_eq!(ui.app.confirm, Some(Confirm::Rollback));
    ui.click("Cancel");
    assert_eq!(running(&ui), None);

    // Already queued: shown as such, and it cannot be queued again.
    ui.app.image = Some(Ok(SystemImage {
        booted: image("45.20261128"),
        rollback: Some(image("45.20261202")),
        rollback_queued: true,
        ..SystemImage::default()
    }));
    ui.app.sync(&ui.window);
    ui.assert_shows("Starts next boot");
    assert!(!ui.can_click("Rollback to Previous Version"));

    // Nothing to go back to.
    ui.app.image = Some(Ok(SystemImage { booted: image("45.20261202"), ..SystemImage::default() }));
    ui.app.sync(&ui.window);
    ui.assert_shows("Empty");
    assert!(!ui.can_click("Rollback to Previous Version"));
}

#[test]
fn show_maintenance_switches_to_updates() {
    let mut ui = hub(Lang::En);
    ui.click("Apps");
    assert_eq!(ui.app.tab, Tab::Apps);
    assert_eq!(ui.send(Message::ShowMaintenance), [WindowCommand::Attention]);
    assert_eq!(ui.app.tab, Tab::Updates);
}

#[test]
fn quick_actions_and_nouveau() {
    let mut ui = hub(Lang::En);
    ui.app.tools.ujust = true;
    ui.app.nouveau = Nouveau::Possible;
    let names = ["setup-gaming", "koon-audio", "setup-gpu", recipes::SECURE_BOOT, "koon-gaming"];
    let parsed = names.iter().map(|n| JustRecipe { name: (*n).into(), doc: None }).collect();
    ui.send(Message::RecipesLoaded(Some(parsed)));
    ui.send(Message::SelectTab(Tab::Tools));
    ui.assert_shows("Quick Actions");
    ui.assert_shows("Hi-Res Audio Buffer");
    assert!(!ui.shows("Nocturne"), "Kōon Picks installs it now");
    ui.assert_shows("`koon-kargs` is not in /usr/share/ublue-os/just/60-koon.just");

    // The first runnable "Run" is the gaming setup.
    ui.click("Run");
    assert_eq!(running(&ui), Some(JobKind::Recipe(0)));
    exit(&mut ui, 0);

    let nouveau = RECIPES.iter().position(|r| r.name == recipes::NOUVEAU).unwrap();
    ui.send(Message::Ask(Confirm::Recipe(nouveau)));
    ui.assert_shows("Older NVIDIA GPU (nouveau)");
    ui.click("Continue");
    assert!(ui.app.job.as_ref().unwrap().spec.display().contains("rpm-ostree kargs --delete-if-present"));
    exit(&mut ui, 0);
    assert_eq!(ui.app.notice.as_ref().map(|n| n.1.as_str()), Some(Lang::En.t("hub.recipes.nouveau_done")));

    ui.app.nouveau = Nouveau::NotNeeded;
    ui.send(Message::RecipesLoaded(Some(Vec::new())));
    ui.assert_shows(Lang::En.t("hub.recipes.nouveau_not_needed"));
}

#[test]
fn built_in_gaming_tools_offer_no_install() {
    let mut ui = hub(Lang::En);
    ui.app.tools.systemctl = true;
    ui.send(Message::SelectTab(Tab::Tools));
    let status = |install| backend::ComponentStatus { install, enabled: false, running: false };
    ui.send(Message::GamingLoaded(GamingStatus {
        gamemode: status(backend::Install::System),
        mangohud: status(backend::Install::Missing),
        steam: status(backend::Install::Flatpak),
    }));
    ui.assert_shows("Built-in");
    ui.assert_shows("Not in system image");
    assert!(!ui.shows("Install"));
    ui.send(Message::Start(JobKind::Install(Component::MangoHud)));
    assert_eq!(running(&ui), None);
    let messages = ui.press("GameMode");
    assert!(matches!(messages.as_slice(), [Message::ToggleComponent(Component::GameMode, true)]));
}

fn launcher_statuses() -> Statuses {
    let mut statuses = Statuses::default();
    statuses[Launcher::Steam.index()] =
        Status { installations: vec!["system".into()], app_bytes: 4_000_000, native: false };
    statuses[Launcher::Lutris.index()] = Status { native: true, ..Status::default() };
    statuses
}

fn apps(lang: Lang) -> Ui<App> {
    let mut ui = hub(lang);
    ui.app.tools = Tools { flatpak: true, ..Tools::default() };
    ui.app.launchers = Some(Ok(launcher_statuses()));
    ui.app.launcher_data =
        Some([Some(2_500_000_000), Some(7_000_000), Some(0), None, Some(0), Some(0), Some(0)]);
    ui.app.curated = Some(Vec::new());
    ui.send(Message::SelectTab(Tab::Apps));
    ui
}

#[test]
fn launchers_show_state_and_storage() {
    let mut ui = apps(Lang::En);
    for label in [
        "Games and Media (Flathub)",
        "Heroic Games Launcher",
        "OBS Studio",
        "Vesktop",
        "System package",
        "App: 4 MB · Data: 2.5 GB",
        "Data kept in ~/.var/app: 7 MB",
        "2.5 GB on disk",
    ] {
        ui.assert_shows(label);
    }
    // The first "Install" is Heroic's: Steam is installed.
    ui.click("Install");
    assert_eq!(running(&ui), Some(JobKind::InstallLauncher(Launcher::Heroic)));
    assert!(ui.app.job.as_ref().unwrap().spec.display().ends_with("flathub com.heroicgameslauncher.hgl"));
    exit(&mut ui, 0);

    ui.click("Uninstall");
    assert_eq!(ui.app.confirm, Some(Confirm::UninstallLauncher(Launcher::Steam)));
    ui.assert_shows("Uninstall Steam?");
    ui.send(Message::Confirmed);
    assert_eq!(
        ui.app.job.as_ref().unwrap().spec.display(),
        "flatpak uninstall -y --noninteractive --system com.valvesoftware.Steam"
    );
}

#[test]
fn apps_render_in_every_language() {
    for lang in Lang::ALL {
        let ui = apps(lang);
        ui.assert_shows("Lutris");
        ui.assert_shows("Kōon DSP");
    }
}

fn release(tag: &str) -> Result<github::Release, String> {
    Ok(github::Release {
        tag: tag.into(),
        assets: vec![github::Asset {
            name: format!("tool-{tag}-x86_64.AppImage"),
            url: format!("https://github.com/o/r/releases/download/{tag}/tool-{tag}-x86_64.AppImage"),
            size: 1,
        }],
    })
}

#[test]
fn koon_picks_install_update_and_remove() {
    let mut ui = apps(Lang::En);
    let manifest = archive::Manifest {
        slug: "nocturne".into(),
        name: "Nocturne".into(),
        version: "v0.1.0".into(),
        source_type: "github".into(),
        repo: "egehansimarikk/Nocturne".into(),
        asset_pattern: String::new(),
        installed_at: 0,
    };
    ui.app.archive_apps = Some(vec![archive::Installed {
        slug: "nocturne".into(),
        name: "Nocturne".into(),
        manifest: Some(manifest),
    }]);
    ui.send(Message::CuratedLoaded(vec![release("v0.2.0"), Err("no_release".into()), release("v0.2.0")]));
    ui.assert_shows("System-wide equalizer and automatic headphone correction");
    ui.assert_shows("Could not read the latest release.");
    if std::env::consts::ARCH == "x86_64" {
        assert!(matches!(ui.press("Install").as_slice(), [Message::InstallCurated(0)]));
        assert!(matches!(ui.press("Update").as_slice(), [Message::UpdateApp(s)] if s == "nocturne"));
    }
    assert!(matches!(ui.press("Remove").as_slice(), [Message::RemoveArchiveApp(s)] if s == "nocturne"));
}

#[test]
fn archive_install_from_a_file() {
    let mut ui = apps(Lang::En);
    ui.app.archive_apps =
        Some(vec![archive::Installed { slug: "cool-app".into(), name: "Cool App".into(), manifest: None }]);
    ui.app.sync(&ui.window);
    ui.assert_shows("Cool App");
    assert!(matches!(ui.press("Choose file…").as_slice(), [Message::PickArchive]));

    ui.send(Message::ArchivePicked(Some("/x/Cool-App-2.0-x86_64.AppImage".into())));
    assert_eq!(ui.window.global::<Hub>().get_archive_name(), "Cool-App");
    ui.window.global::<Hub>().invoke_archive_name_edited("My App".into());
    ui.apply_sent();
    assert_eq!(ui.app.archive_pending.as_ref().map(|(_, n)| n.as_str()), Some("My App"));
    // Kōon DSP's "Install" comes first; the name field's Enter installs too.
    let hub = ui.window.global::<Hub>();
    hub.invoke_act(hub.get_archive_install().id);
    ui.apply_sent();
    assert!(ui.app.archive_busy && ui.app.archive_pending.is_none());

    ui.send(Message::ArchiveDone { removed: false, result: Ok(None) });
    ui.send(Message::ArchivePicked(Some("/x/app.zip".into())));
    assert_eq!(ui.app.archive_error.as_deref(), Some(Lang::En.t("hub.archive.bad_archive")));
}

#[test]
fn media_card_reports_without_changing_anything() {
    let mut ui = apps(Lang::En);
    ui.app.media = None;
    ui.send(Message::RefreshMedia);
    ui.assert_shows("Media & Codec Status");
    assert!(ui.app.media.is_none());

    // Nothing installed: every row says so, and no button but Refresh exists.
    ui.send(Message::MediaLoaded(Box::default()));
    ui.assert_shows("Prism");
    ui.assert_shows("Widevine");
    ui.assert_shows("Not found");
    ui.assert_shows("0/3 installed");

    let status = media::Status {
        prism: Some("/usr/bin/prism".into()),
        runtimes: vec!["v1.2.0-abcd1234".into()],
        cdms: vec![media::Cdm {
            dir: "/opt/google/chrome/WidevineCdm".into(),
            version: Some("4.10.2891.0".into()),
        }],
        gstreamer: Some(media::Codecs { h264: true, aac: true }),
        ffmpeg: None,
        ..media::Status::default()
    };
    ui.send(Message::MediaLoaded(Box::new(status)));
    ui.assert_shows("/usr/bin/prism");
    ui.assert_shows("v1.2.0-abcd1234");
    ui.assert_shows("Version 4.10.2891.0 · /opt/google/chrome/WidevineCdm");
    ui.assert_shows("GStreamer: H.264 + AAC · FFmpeg: not installed");
    ui.assert_shows("Ready");
}

fn gpu(
    name: &str,
    vendor: graphics::Vendor,
    driver: Option<&str>,
    primary: bool,
    power: &str,
) -> graphics::Gpu {
    graphics::Gpu {
        name: name.into(),
        vendor,
        driver: driver.map(str::to_owned),
        primary,
        power: Some(power.into()),
    }
}

#[test]
fn graphics_card_describes_a_hybrid_laptop() {
    use graphics::Vendor::{Intel, Nvidia};
    let mut ui = hub(Lang::En);
    ui.send(Message::SelectTab(Tab::Tools));
    ui.send(Message::GraphicsLoaded(Box::default()));
    ui.assert_shows("Graphics & GPU Drivers");
    ui.assert_shows("No graphics card");

    let status = graphics::Status {
        gpus: vec![
            gpu("Intel Raptor Lake-P [UHD Graphics]", Intel, Some("i915"), true, "active"),
            gpu("NVIDIA AD107M [GeForce RTX 4060 Max-Q]", Nvidia, Some("nvidia"), false, "suspended"),
        ],
        nvidia: Some("595.58.03".into()),
        offload: Some("prime-run"),
        ..graphics::Status::default()
    };
    ui.send(Message::GraphicsLoaded(Box::new(status)));
    ui.assert_shows("Intel Raptor Lake-P [UHD Graphics]");
    ui.assert_shows("i915 · active");
    ui.assert_shows("nvidia 595.58.03 · idle, powered down");
    ui.assert_shows("Hybrid");
    ui.assert_shows("595.58.03");
    ui.assert_shows(
        "The integrated GPU draws the desktop; the discrete GPU works on demand. \
         Run a program on the discrete GPU with “prime-run <program>”.",
    );
    ui.assert_shows("Ready");
}

#[test]
fn graphics_card_flags_a_missing_nvidia_driver_unless_intended() {
    use graphics::Vendor::{Intel, Nvidia};
    let mut ui = hub(Lang::En);
    ui.send(Message::SelectTab(Tab::Tools));
    let intel = gpu("Intel", Intel, Some("i915"), true, "active");

    // No driver for the NVIDIA card: needs attention.
    let broken = graphics::Status {
        gpus: vec![intel.clone(), gpu("NVIDIA", Nvidia, None, false, "active")],
        ..graphics::Status::default()
    };
    assert!(graphics_needs_attention(&broken));
    ui.send(Message::GraphicsLoaded(Box::new(broken)));
    ui.assert_shows("Needs attention");
    ui.assert_shows("Not loaded");

    // Switched off with supergfxctl, or given to a virtual machine: intended.
    let off = graphics::Status {
        gpus: vec![intel.clone(), gpu("NVIDIA", Nvidia, None, false, "active")],
        supergfx: Some("Integrated".into()),
        ..graphics::Status::default()
    };
    assert!(!graphics_needs_attention(&off));
    let vfio = graphics::Status {
        gpus: vec![intel.clone(), gpu("NVIDIA", Nvidia, Some("vfio-pci"), false, "active")],
        ..graphics::Status::default()
    };
    assert!(!graphics_needs_attention(&vfio));
    ui.send(Message::GraphicsLoaded(Box::new(vfio)));
    ui.assert_shows("Reserved");

    // Without NVIDIA hardware there is nothing to be missing.
    let plain = graphics::Status { gpus: vec![intel], ..graphics::Status::default() };
    assert!(!graphics_needs_attention(&plain));
    ui.send(Message::GraphicsLoaded(Box::new(plain)));
    ui.assert_shows("Single GPU");
    ui.assert_shows("Ready");

    // Refreshing clears the card until the new answer arrives.
    ui.send(Message::RefreshGraphics);
    assert!(ui.app.graphics.is_none());
    ui.assert_shows("Detecting…");
}

#[test]
fn certificates_list_and_report() {
    let mut ui = hub(Lang::En);
    ui.send(Message::SelectTab(Tab::Tools));
    let anchor = |n: &str| Anchor { file: format!("{n}.pem"), nickname: n.into() };
    ui.send(Message::CertsLoaded(vec![anchor("corp")]));
    ui.assert_shows("corp.pem");
    ui.assert_shows("1 installed");
    assert!(matches!(ui.press("Remove").as_slice(), [Message::RemoveCertificate(a)] if a.file == "corp.pem"));

    ui.app.certs_busy = true;
    let report = |browsers| certs::Report { name: "corp".into(), browsers };
    ui.send(Message::CertsDone { removed: false, result: Ok(report(Browsers::Done { ok: 3, failed: 0 })) });
    assert_eq!(
        ui.app.notice.clone().unwrap(),
        (
            Kind::Ok,
            "Certificate corp is now trusted system-wide. Registered in 3 browser certificate stores.".into()
        )
    );
    ui.assert_shows(
        "Certificate corp is now trusted system-wide. Registered in 3 browser certificate stores.",
    );
    ui.click(Lang::En.t("common.close"));
    assert!(ui.app.notice.is_none());

    ui.send(Message::CertsDone { removed: false, result: Err("invalid".into()) });
    ui.assert_shows("That file is not a valid certificate.");
}

#[test]
fn language_and_theme_change_live() {
    let mut ui = hub(Lang::En);
    ui.assert_shows("Updates");
    ui.send(Message::SetLang(Lang::Tr));
    ui.assert_shows("Güncellemeler");
    assert!(!ui.shows("Check & Stage Update"));
    assert_eq!(ui.window.global::<crate::Tr>().get_revision(), 1);
}
