//! The welcome window driven through its window, on Slint's testing backend.

use koon_m3::testing::Ui;

use super::*;
use crate::checks::{Checks, SecureBoot, WebHid};
use crate::system::GpuState;

fn paths(name: &str) -> Paths {
    let root = std::env::temp_dir().join(format!("koon-welcome-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    Paths {
        settings: root.join("config/koon-os/welcome.conf"),
        done_marker: root.join("state/koon/welcome-done"),
        user_autostart: root.join("config/autostart/koon-welcome.desktop"),
    }
}

fn facts(gpu: GpuState) -> Facts {
    Facts {
        os: Some("Kōon OS 45.20261202".into()),
        kernel: Some("6.18.4-200.fc45.x86_64".into()),
        cpu: Some("AMD Ryzen 7 5800X ×16".into()),
        gpus: vec!["NVIDIA GP106 [GeForce GTX 1060 6GB]".into()],
        memory: Some("31.3 GiB".into()),
        gpu,
    }
}

fn welcome(lang: Lang, name: &str) -> Ui<App> {
    let (mut app, _) = App::new(Shared::plain(lang), paths(name));
    app.tools = Tools { koon_hub: true, ujust: true, dsp: None, prism: None };
    app.facts = Some(facts(GpuState::Legacy));
    app.checks = Some(Checks { secure_boot: SecureBoot::Missing, webhid: WebHid::None });
    Ui::new(app, window)
}

fn exit(ui: &mut Ui<App>, code: i32) {
    let (id, _) = ui.app.job.expect("a job runs");
    ui.send(Message::Job(id, CmdEvent::Exited(code)));
}

#[test]
fn overview_in_turkish() {
    let ui = welcome(Lang::Tr, "overview");
    ui.assert_shows("Kōon OS'a Hoş Geldiniz");
    ui.assert_shows("Sistem: Kōon OS 45.20261202");
    ui.assert_shows("Çekirdek: 6.18.4-200.fc45.x86_64");
    ui.assert_shows("İşlemci: AMD Ryzen 7 5800X ×16");
    ui.assert_shows("Ekran kartı: NVIDIA GP106 [GeForce GTX 1060 6GB]");
    ui.assert_shows("Bellek: 31.3 GiB");
    ui.assert_shows("Hızlı Kurulum");
    ui.assert_shows("Kōon DSP ile Ses Ayarı");
    ui.assert_shows(Lang::Tr.t("welcome.gpu_legacy"));
    assert!(ui.can_click("Başlangıçta Göster"));
}

#[test]
fn unread_facts_wait_then_unknown() {
    let mut ui = welcome(Lang::En, "unknown");
    ui.app.facts = None;
    ui.sync();
    ui.assert_shows("Kernel: …");
    ui.send(Message::FactsLoaded(Facts::default()));
    ui.assert_shows("Kernel: unknown");
    ui.assert_shows("No graphics card was found.");
}

#[test]
fn installs_koon_dsp_then_opens_it() {
    let mut ui = welcome(Lang::En, "dsp");
    let messages = ui.press("Install");
    assert!(matches!(messages.as_slice(), [Message::Run(Card::Dsp)]));
    ui.send(Message::Run(Card::Dsp));
    assert_eq!(ui.app.job.map(|(_, c)| c), Some(Card::Dsp));
    assert!(ui.app.log.lines().any(|l| l.text == "$ koon-hub --install-pick koondsp"));
    assert!(!ui.can_click("Set Up"), "one job at a time");
    let (id, _) = ui.app.job.unwrap();
    ui.send(Message::Job(id, CmdEvent::Line(OutputStream::Stdout, "Kōon DSP v1.0 installed".into())));
    exit(&mut ui, 0);
    ui.assert_shows("Completed.");
    ui.assert_shows("Kōon DSP v1.0 installed");

    ui.send(Message::ToolsLoaded(Tools {
        dsp: Some("/home/u/.local/bin/koon-dsp".into()),
        ..ui.app.tools.clone()
    }));
    assert!(matches!(ui.press("Open").as_slice(), [Message::Open(Card::Dsp)]));
}

#[test]
fn prism_card_opens_prism_for_the_import() {
    let mut ui = welcome(Lang::En, "prism");
    ui.assert_shows("Import Browser Data");
    ui.assert_shows("`prism` is not installed.");
    assert!(!ui.can_click("Open Prism"));

    ui.send(Message::ToolsLoaded(Tools { prism: Some("/usr/bin/prism".into()), ..ui.app.tools.clone() }));
    assert!(matches!(ui.press("Open Prism").as_slice(), [Message::Open(Card::Prism)]));
}

#[test]
fn gaming_setup_reports_failure_and_cancel() {
    let mut ui = welcome(Lang::En, "gaming");
    ui.click("Set Up");
    assert!(ui.app.log.lines().any(|l| l.text == "$ ujust setup-gaming"));
    exit(&mut ui, 3);
    ui.assert_shows("Failed (exit code 3). See the output below.");
    ui.click("Set Up");
    exit(&mut ui, PKEXEC_DISMISSED);
    ui.assert_shows("Cancelled.");
    assert!(!ui.shows("Failed (exit code 3). See the output below."));
}

#[test]
fn missing_tools_disable_their_cards() {
    let mut ui = welcome(Lang::En, "missing");
    ui.send(Message::ToolsLoaded(Tools::default()));
    ui.assert_shows("`ujust` is not installed.");
    ui.assert_shows("`koon-hub` is not installed.");
    assert!(!ui.can_click("Set Up") && !ui.can_click("Install") && !ui.can_click("Check in Detail"));
}

#[test]
fn graphics_card_states() {
    let mut ui = welcome(Lang::En, "gpu");
    for (state, text) in [
        (GpuState::Nvidia, "The NVIDIA driver is loaded."),
        (GpuState::Nouveau, "An older NVIDIA card runs with nouveau."),
        (GpuState::Mesa, "No NVIDIA driver is needed here: Mesa drives this card."),
    ] {
        ui.send(Message::FactsLoaded(facts(state)));
        ui.assert_shows(text);
    }
    assert!(matches!(ui.press("Check in Detail").as_slice(), [Message::Open(Card::Gpu)]));
}

#[test]
fn show_on_startup_is_saved() {
    let mut ui = welcome(Lang::En, "startup");
    assert!(ui.app.show_on_startup);
    let messages = ui.press("Show on startup");
    assert!(matches!(messages.as_slice(), [Message::ToggleStartup]));
    let paths = ui.app.startup.clone();
    ui.send(Message::StartupSaved(false, paths.set_show_on_startup(false)));
    assert!(!ui.app.show_on_startup && !paths.show_on_startup());
    ui.send(Message::StartupSaved(true, Err("read-only file system".into())));
    ui.assert_shows("Could not save the setting: read-only file system");
    assert!(!ui.app.show_on_startup);
    ui.click("Close");
    assert!(ui.app.notice.is_none());
    let _ = std::fs::remove_dir_all(paths.settings.parent().unwrap().parent().unwrap().parent().unwrap());
}

#[test]
fn a_second_start_brings_the_window_forward() {
    let mut ui = welcome(Lang::En, "activate");
    assert_eq!(ui.send(Message::Activated), [WindowCommand::Attention]);
}

#[test]
fn every_language() {
    for lang in Lang::ALL {
        let ui = welcome(lang, "languages");
        ui.assert_shows(lang.t("welcome.window_title"));
        ui.assert_shows(lang.t("welcome.dsp_title"));
        ui.assert_shows(lang.t("welcome.show_on_startup"));
    }
}

#[test]
fn secure_boot_key_is_enrolled_from_its_card() {
    let mut ui = welcome(Lang::En, "secureboot");
    ui.assert_shows("Secure Boot Key (MOK)");
    ui.assert_shows(Lang::En.t("welcome.sb_missing"));
    ui.click("Enroll Key");
    assert_eq!(ui.app.job.map(|(_, c)| c), Some(Card::SecureBoot));
    assert!(ui.app.log.lines().any(|l| l.text == "$ ujust koon-secureboot"));
    exit(&mut ui, 0);
    ui.assert_shows("Completed.");

    ui.send(Message::ChecksLoaded(Checks { secure_boot: SecureBoot::Queued, webhid: WebHid::None }));
    ui.assert_shows(Lang::En.t("welcome.sb_queued"));
    assert!(!ui.shows("Enroll Key"), "nothing left to do but reboot");
    ui.send(Message::ChecksLoaded(Checks { secure_boot: SecureBoot::Enrolled, webhid: WebHid::None }));
    ui.assert_shows(Lang::En.t("welcome.sb_ok"));
}

#[test]
fn webhid_rules_are_reported_and_checked_again() {
    let mut ui = welcome(Lang::Tr, "webhid");
    ui.assert_shows("WebHID ve Kontrolcü Kuralları");
    ui.assert_shows("Kurallar yerinde. Listedeki bir aygıt bağlı değil.");
    let webhid = WebHid::Devices(vec!["Wooting 60HE".into(), "Xbox Wireless Controller".into()]);
    ui.send(Message::ChecksLoaded(Checks { secure_boot: SecureBoot::Off, webhid }));
    ui.assert_shows("Kurallar yerinde. Tarayıcının erişebildiği: Wooting 60HE, Xbox Wireless Controller");
    assert!(matches!(ui.press("Yeniden Denetle").as_slice(), [Message::Recheck]));
    ui.send(Message::ChecksLoaded(Checks { secure_boot: SecureBoot::Off, webhid: WebHid::Open }));
    ui.assert_shows(Lang::Tr.t("welcome.webhid_open"));
}

#[test]
fn developer_tools_run_koon_dev() {
    let mut ui = welcome(Lang::En, "dev");
    ui.assert_shows("Developer Tools");
    ui.click("Create Container");
    assert!(ui.app.log.lines().any(|l| l.text == "$ ujust koon-dev"));
}

#[test]
fn footer_links() {
    let mut ui = welcome(Lang::En, "links");
    ui.assert_shows("Kōon OS on the web:");
    for (index, (name, _)) in LINKS.iter().enumerate() {
        assert!(matches!(ui.press(name).as_slice(), [Message::OpenLink(i)] if *i == index), "{name}");
    }
    assert_eq!(
        LINKS.map(|(_, url)| url),
        [
            "https://github.com/egehansimarikk/koon-os",
            "https://kreosus.com/egehansimarikk",
            "https://ko-fi.com/egehansimarikk",
        ]
    );
}
