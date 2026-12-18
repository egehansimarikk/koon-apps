//! Brings the window up to date with the [`App`]'s state. Buttons carry an
//! id; the message each id stands for is kept until the next sync.

use std::cell::RefMut;
use std::rc::Rc;

use koon_i18n::Lang;
use koon_m3::{Dispatch, Kind, LogBuffer, LogModel, sync_model};
use koon_sys::supervise::Phase;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{App, CANCELLED, Confirm, JobKind, LogTarget, Message, RunState, reconnecting};
use crate::alert::app::PKEXEC_DISMISSED;
use crate::backend::{self, Component, Install};
use crate::bootc::{Image, SystemImage};
use crate::cli::Tab;
use crate::github;
use crate::graphics::{self, Profile, Vendor};
use crate::launchers::{Launcher, format_size};
use crate::media;
use crate::recipes::{self, RECIPES, SecureBootOutcome};
use crate::transfer::{self, Meter, Transfer};
use crate::{
    Act, ButtonStyle, Hub, HubWindow, Item, LogRow, LogView, Section, Steps, TransferView, bind_shared,
    sync_shared,
};

/// The window's list models, kept so rows change in place.
#[derive(Default)]
pub(super) struct Models {
    update_rows: Rc<VecModel<Item>>,
    image_rows: Rc<VecModel<Item>>,
    pick_rows: Rc<VecModel<Item>>,
    launcher_tiles: Rc<VecModel<Item>>,
    archive_rows: Rc<VecModel<Item>>,
    recipe_tiles: Rc<VecModel<Item>>,
    rollback_rows: Rc<VecModel<Item>>,
    gaming_rows: Rc<VecModel<Item>>,
    media_rows: Rc<VecModel<Item>>,
    graphics_rows: Rc<VecModel<Item>>,
    cert_rows: Rc<VecModel<Item>>,
    steps: Rc<VecModel<SharedString>>,
    logs: [LogModel<LogRow>; 3],
}

/// Creates the window and connects its callbacks.
pub fn window(app: &App, dispatch: Dispatch<Message>) -> Result<HubWindow, slint::PlatformError> {
    let ui = HubWindow::new()?;
    let m = &app.models;
    let hub = ui.global::<Hub>();
    hub.set_update_rows(m.update_rows.clone().into());
    hub.set_image_rows(m.image_rows.clone().into());
    hub.set_pick_rows(m.pick_rows.clone().into());
    hub.set_launcher_tiles(m.launcher_tiles.clone().into());
    hub.set_archive_rows(m.archive_rows.clone().into());
    hub.set_recipe_tiles(m.recipe_tiles.clone().into());
    hub.set_rollback_rows(m.rollback_rows.clone().into());
    hub.set_gaming_rows(m.gaming_rows.clone().into());
    hub.set_media_rows(m.media_rows.clone().into());
    hub.set_graphics_rows(m.graphics_rows.clone().into());
    hub.set_cert_rows(m.cert_rows.clone().into());
    hub.set_update_lines(m.logs[0].model());
    hub.set_apps_lines(m.logs[1].model());
    hub.set_tools_lines(m.logs[2].model());

    let (acts, send) = (app.acts.clone(), dispatch.clone());
    hub.on_act(move |id| {
        let message = usize::try_from(id).ok().and_then(|i| acts.borrow().get(i).cloned());
        if let Some(message) = message {
            send.send(message);
        }
    });
    let send = dispatch.clone();
    hub.on_select_tab(move |tab| {
        let tab = usize::try_from(tab).ok().and_then(|t| Tab::ALL.get(t).copied());
        send.send(Message::SelectTab(tab.unwrap_or_default()));
    });
    let send = dispatch.clone();
    hub.on_archive_name_edited(move |name| send.send(Message::ArchiveNameChanged(name.into())));
    let (language, appearance) = (dispatch.clone(), dispatch);
    bind_shared(
        &ui,
        &app.shared,
        move |lang| language.send(Message::SetLang(lang)),
        move || appearance.send(Message::NextAppearance),
    );
    Ok(ui)
}

/// Builds buttons and remembers what they do.
struct Ctx<'a> {
    lang: Lang,
    acts: RefMut<'a, Vec<Message>>,
}

impl Ctx<'_> {
    fn t(&self, key: &str) -> SharedString {
        self.lang.t(key).into()
    }

    fn id(&mut self, message: Message) -> i32 {
        self.acts.push(message);
        i32::try_from(self.acts.len() - 1).unwrap_or(-1)
    }

    /// A button; disabled without a message.
    fn act(&mut self, label: &str, style: ButtonStyle, message: Option<Message>) -> Act {
        let enabled = message.is_some();
        let id = message.map_or(-1, |m| self.id(m));
        Act { label: label.into(), id, style, enabled, busy: false }
    }

    fn busy(&mut self, label: &str, style: ButtonStyle) -> Act {
        Act { label: label.into(), id: -1, style, enabled: false, busy: true }
    }
}

fn section(badge: (Kind, &str), note: &str, error: Option<&str>) -> Section {
    Section {
        badge: badge.1.into(),
        badge_kind: badge.0.into(),
        badge_busy: false,
        note: note.into(),
        error: error.unwrap_or_default().into(),
    }
}

fn describe(image: &Image, lang: Lang) -> String {
    let version = image.version.as_deref().unwrap_or(lang.t("hub.maintenance.unknown_version"));
    if image.reference.is_empty() { version.to_owned() } else { format!("{version} · {}", image.reference) }
}

/// The user switched the NVIDIA GPU off with `supergfxctl`, or handed every
/// NVIDIA card to `vfio-pci` (a virtual machine): its missing driver is
/// intended. The profile inferred from the hardware does not count, because
/// a card whose driver failed looks the same.
fn nvidia_set_aside(status: &graphics::Status) -> bool {
    let cards = || status.gpus.iter().filter(|g| g.vendor == Vendor::Nvidia);
    cards().all(|g| g.driver.as_deref() == Some("vfio-pci"))
        || matches!(status.supergfx.as_deref().map(str::trim), Some("Integrated" | "Vfio"))
}

pub(super) fn graphics_needs_attention(status: &graphics::Status) -> bool {
    status.nvidia_driver_missing() && !nvidia_set_aside(status)
}

/// The rows of the Graphics card: each card, the profile and the NVIDIA driver.
fn graphics_rows(status: &graphics::Status, lang: Lang) -> Vec<Item> {
    let profile = status.profile();
    let hybrid = profile == Profile::Hybrid;
    let mut rows: Vec<Item> = status
        .gpus
        .iter()
        .map(|gpu| {
            let driver = match (&gpu.driver, &status.nvidia) {
                (Some(d), Some(v)) if d == "nvidia" && !v.is_empty() => format!("{d} {v}"),
                (Some(d), _) => d.clone(),
                (None, _) => lang.t("hub.graphics.no_driver").to_owned(),
            };
            let power = if gpu.suspended() {
                Some(lang.t("hub.graphics.power_suspended"))
            } else if gpu.power.as_deref() == Some("active") {
                Some(lang.t("hub.graphics.power_active"))
            } else {
                None
            };
            let detail = power.map_or(driver.clone(), |p| format!("{driver} · {p}"));
            let badge = if gpu.primary {
                (Kind::Info, lang.t("hub.graphics.primary"))
            } else if hybrid && gpu.in_use() {
                (Kind::Idle, lang.t("hub.graphics.on_demand"))
            } else {
                (Kind::Idle, "")
            };
            let mut row = item(&gpu.name, &detail, badge);
            row.icon = "chip".into();
            row
        })
        .collect();
    if status.gpus.is_empty() {
        return rows;
    }

    let (name, detail_key) = match &profile {
        Profile::Single => (lang.t("hub.graphics.profile_single").to_owned(), "hub.graphics.detail_single"),
        Profile::Integrated => {
            (lang.t("hub.graphics.profile_integrated").to_owned(), "hub.graphics.detail_integrated")
        }
        Profile::Hybrid => (lang.t("hub.graphics.profile_hybrid").to_owned(), "hub.graphics.detail_hybrid"),
        Profile::Dedicated => {
            (lang.t("hub.graphics.profile_dedicated").to_owned(), "hub.graphics.detail_dedicated")
        }
        Profile::Named(mode) => (mode.clone(), "hub.graphics.detail_named"),
    };
    let mut detail = lang.t(detail_key).to_owned();
    if let (true, Some(command)) = (hybrid && status.nvidia.is_some(), status.offload) {
        detail = format!("{detail} {}", lang.tf("hub.graphics.offload_hint", &[("command", command)]));
    }
    let mut row = item(lang.t("hub.graphics.profile"), &detail, (Kind::Info, &name));
    row.icon = "tune".into();
    rows.push(row);

    if status.has_nvidia() {
        let (badge, detail) = match &status.nvidia {
            Some(version) => ((Kind::Ok, lang.t("hub.graphics.loaded")), version.clone()),
            None if nvidia_set_aside(status) => {
                ((Kind::Idle, lang.t("hub.graphics.reserved")), lang.t("hub.graphics.reserved_detail").into())
            }
            None if status.nouveau => {
                ((Kind::Info, "nouveau"), lang.t("hub.graphics.nouveau_detail").to_owned())
            }
            None if status.legacy_nvidia => (
                (Kind::Warn, lang.t("hub.graphics.unsupported")),
                lang.t("hub.graphics.unsupported_detail").to_owned(),
            ),
            None => (
                (Kind::Warn, lang.t("hub.graphics.not_loaded")),
                lang.t("hub.graphics.not_loaded_detail").to_owned(),
            ),
        };
        let mut row = item(lang.t("hub.graphics.nvidia_driver"), &detail, badge);
        row.icon = "video".into();
        rows.push(row);
    }
    rows
}

/// The rows of the Media & Codec Status card.
fn media_rows(status: &media::Status, lang: Lang) -> Vec<Item> {
    let codecs = |c: Option<media::Codecs>| match c {
        None => lang.t("hub.media.tool_missing"),
        Some(media::Codecs { h264: true, aac: true }) => lang.t("hub.media.h264_aac"),
        Some(media::Codecs { h264: true, aac: false }) => lang.t("hub.media.h264_only"),
        Some(media::Codecs { h264: false, aac: true }) => lang.t("hub.media.aac_only"),
        Some(_) => lang.t("hub.media.neither"),
    };
    let mut prism = match &status.prism {
        Some(path) => item("Prism", &path.display().to_string(), (Kind::Ok, lang.t("hub.main.installed"))),
        None => {
            item("Prism", lang.t("hub.media.prism_missing"), (Kind::Idle, lang.t("hub.main.not_installed")))
        }
    };
    prism.icon = "video".into();

    let mut runtime = match status.runtimes.last() {
        Some(name) => item(lang.t("hub.media.runtime"), name, (Kind::Ok, lang.t("hub.main.installed"))),
        None => {
            let detail = lang.t(if status.packaged_cef {
                "hub.media.runtime_packaged"
            } else {
                "hub.media.runtime_optional"
            });
            item(lang.t("hub.media.runtime"), detail, (Kind::Idle, lang.t("hub.main.not_installed")))
        }
    };
    runtime.icon = "tune".into();

    let mut drm = match status.cdms.first() {
        Some(cdm) => {
            let version = cdm.version.as_deref().map(|v| format!("{} {v} · ", lang.t("hub.main.version")));
            let detail = format!("{}{}", version.unwrap_or_default(), cdm.dir.display());
            item("Widevine", &detail, (Kind::Ok, lang.t("hub.media.found")))
        }
        None => item("Widevine", lang.t("hub.media.drm_none"), (Kind::Idle, lang.t("hub.media.not_found"))),
    };
    drm.icon = "key".into();

    let (gstreamer, ffmpeg) = (codecs(status.gstreamer), codecs(status.ffmpeg));
    let detail = lang.tf("hub.media.system_detail", &[("gstreamer", gstreamer), ("ffmpeg", ffmpeg)]);
    let any = [status.gstreamer, status.ffmpeg].into_iter().flatten().collect::<Vec<_>>();
    let badge = if any.iter().any(|c| c.h264 && c.aac) {
        (Kind::Ok, lang.t("hub.media.h264_aac"))
    } else if any.iter().any(|c| c.h264 || c.aac) {
        (Kind::Warn, lang.t("hub.media.partial"))
    } else {
        (Kind::Idle, lang.t("hub.media.not_found"))
    };
    let mut system = item(lang.t("hub.media.system"), &detail, badge);
    system.icon = "headphones".into();

    vec![prism, runtime, drm, system]
}

fn item(name: &str, detail: &str, badge: (Kind, &str)) -> Item {
    Item {
        name: name.into(),
        detail: detail.into(),
        badge: badge.1.into(),
        badge_kind: badge.0.into(),
        ..Item::default()
    }
}

impl App {
    pub(super) fn sync_window(&self, ui: &HubWindow) {
        sync_shared(ui, &self.shared);
        let mut acts = self.acts.borrow_mut();
        acts.clear();
        let mut cx = Ctx { lang: self.lang(), acts };
        let hub = ui.global::<Hub>();
        hub.set_tab(match self.tab {
            Tab::Updates => 0,
            Tab::Apps => 1,
            Tab::Tools => 2,
        });
        self.sync_frame(&hub, &mut cx);
        // Only the shown tab is brought up to date; switching tabs syncs.
        self.sync_logs(&hub, &mut cx);
        match self.tab {
            Tab::Updates => self.sync_updates(&hub, &mut cx),
            Tab::Apps => self.sync_apps(&hub, &mut cx),
            Tab::Tools => self.sync_tools(&hub, &mut cx),
        }
    }

    fn sync_frame(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        let (kind, link) = if self.ipc.is_active() {
            (Kind::Ok, lang.t("hub.main.panel_link"))
        } else {
            (Kind::Idle, lang.t("hub.main.ipc_offline"))
        };
        hub.set_panel_link(link.into());
        hub.set_panel_kind(kind.into());
        let (kind, text) = self.notice.clone().unwrap_or((Kind::Idle, String::new()));
        hub.set_notice(text.into());
        hub.set_notice_kind(kind.into());
        hub.set_notice_close(cx.id(Message::DismissNotice));

        hub.set_confirm_open(self.confirm.is_some());
        if let Some(confirm) = self.confirm {
            let (title, message, accept, dangerous) = match confirm {
                Confirm::Rollback => (
                    lang.t("common.go_back_to_previous_version"),
                    super::rollback_explanation(lang),
                    lang.t("common.roll_back"),
                    true,
                ),
                Confirm::ResetLayers => (
                    lang.t("hub.main.remove_layered_packages"),
                    lang.t("hub.main.every_package_added_with_rpm"),
                    lang.t("hub.main.remove"),
                    true,
                ),
                Confirm::Recipe(i) => (
                    RECIPES[i].title.get(lang),
                    RECIPES[i].confirm.map_or("", |c| c.get(lang)),
                    lang.t("hub.main.continue"),
                    false,
                ),
                Confirm::UninstallLauncher(_) => (
                    self.uninstall_title.as_str(),
                    lang.t("hub.launchers.uninstall_message"),
                    lang.t("hub.launchers.uninstall"),
                    true,
                ),
            };
            hub.set_confirm_title(title.into());
            hub.set_confirm_message(message.into());
            hub.set_confirm_accept(accept.into());
            hub.set_confirm_dangerous(dangerous);
            hub.set_confirm_yes(cx.id(Message::Confirmed));
            hub.set_confirm_no(cx.id(Message::ConfirmDismissed));
        }
    }

    fn sync_logs(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        for (index, target) in [LogTarget::Updates, LogTarget::Apps, LogTarget::Tools].into_iter().enumerate()
        {
            let (log, open) = (&self.logs[index], self.logs_open[index]);
            let view = log_view(
                log,
                open,
                lang,
                cx.id(Message::ToggleLog(target)),
                cx.id(Message::ClearLog(target)),
            );
            match target {
                LogTarget::Updates => hub.set_update_log(view),
                LogTarget::Apps => hub.set_apps_log(view),
                LogTarget::Tools => hub.set_tools_log(view),
            }
            self.models.logs[index]
                .sync(log, open, |text, kind| LogRow { text: text.into(), kind: kind.into() });
        }
    }

    // --- Updates -------------------------------------------------------------

    fn sync_updates(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        let idle = self.job.is_none() && !self.checking;
        let status = self.system_status();
        let note = if self.engine().is_some() {
            lang.t("hub.maintenance.downloads_new_system_image_and")
        } else {
            lang.t("hub.maintenance.updates_all_apps_there_is")
        };
        let mut updates = section((Kind::Idle, ""), note, None);
        if self.checking {
            (updates.badge, updates.badge_kind, updates.badge_busy) =
                (cx.t("hub.maintenance.checking"), Kind::Info.into(), true);
        }
        hub.set_updates(updates);

        // The system image and the apps, each with its state.
        let image_badge = if status.reboot_required || self.rolled_back {
            (Kind::Warn, lang.t("hub.maintenance.reboot_pending"))
        } else if status.pending_os_updates > 0 {
            (Kind::Info, lang.t("hub.maintenance.update_available"))
        } else if self.checking {
            (Kind::Idle, "…")
        } else if self.system_image().is_some() {
            (Kind::Ok, lang.t("hub.main.up_to_date"))
        } else {
            (Kind::Idle, lang.t("hub.maintenance.unavailable"))
        };
        let image_detail = match &self.image {
            Some(Ok(image)) => describe(&image.booted, lang),
            Some(Err(err)) => err.clone(),
            None if !self.tools.bootc && !self.tools.rpm_ostree => {
                lang.t("hub.maintenance.this_is_not_atomic_system").to_owned()
            }
            None => lang.t("hub.maintenance.reading_system_status").to_owned(),
        };
        let mut os = item(lang.t("hub.maintenance.operating_system"), &image_detail, image_badge);
        os.icon = "system".into();
        let mut apps = self.flatpak_item(cx);
        apps.icon = "flatpak".into();
        sync_model(&self.models.update_rows, vec![os, apps]);

        let (kind, summary) = self.update_summary().unwrap_or((Kind::Idle, ""));
        hub.set_update_summary(summary.into());
        hub.set_update_summary_kind(kind.into());
        hub.set_transfer(match self.meter() {
            Some(meter) => transfer_view(meter, cx),
            None => TransferView::default(),
        });

        let can_update = (self.engine().is_some() || self.tools.flatpak) && !self.rollback_pending();
        let stage_label = lang.t("hub.maintenance.check_stage_update");
        let stage = if self.stage.is_some_and(|s| !s.finished) {
            cx.busy(stage_label, ButtonStyle::Filled)
        } else {
            cx.act(stage_label, ButtonStyle::Filled, (idle && can_update).then_some(Message::StageUpdate))
        };
        hub.set_stage(stage);
        let reboot = if self.rolled_back || status.reboot_required {
            let label = lang.t("hub.transfer.restart_and_apply");
            cx.act(label, ButtonStyle::Tonal, self.job.is_none().then_some(Message::Reboot))
        } else {
            Act::default()
        };
        hub.set_reboot(reboot);
        let refresh = if self.checking {
            cx.busy(lang.t("hub.maintenance.refresh_status"), ButtonStyle::Plain)
        } else {
            cx.act(
                lang.t("hub.maintenance.refresh_status"),
                ButtonStyle::Plain,
                idle.then_some(Message::CheckUpdates),
            )
        };
        hub.set_refresh(refresh);

        // The slots of the image.
        let mut image = section((Kind::Idle, ""), "", None);
        let rows = match &self.image {
            Some(Ok(image)) => self.image_slots(image, cx),
            Some(Err(err)) => {
                image.error =
                    format!("{}: {err}", lang.t("hub.maintenance.system_status_could_not_be")).into();
                Vec::new()
            }
            None => {
                image.note = image_detail.into();
                Vec::new()
            }
        };
        hub.set_image(image);
        sync_model(&self.models.image_rows, rows);

        let layered = self.system_image().filter(|i| i.layered);
        hub.set_layered(layered.is_some());
        if let Some(image) = layered {
            let mut note = lang.t("hub.maintenance.packages_were_added_on_top").to_owned();
            if !image.layered_packages.is_empty() {
                note = format!("{note}\n\n{}", image.layered_packages.join(", "));
            }
            hub.set_layers(section((Kind::Warn, lang.t("hub.maintenance.bootc_paused")), &note, None));
            let ostree = idle && self.tools.rpm_ostree;
            hub.set_reset_layers(cx.act(
                lang.t("hub.maintenance.remove_layered_packages"),
                ButtonStyle::Outlined,
                ostree.then_some(Message::Ask(Confirm::ResetLayers)),
            ));
            hub.set_layered_update(cx.act(
                lang.t("hub.maintenance.update_with_rpm_ostree"),
                ButtonStyle::Filled,
                (ostree && !self.rollback_pending()).then_some(Message::StageUpdate),
            ));
        }

        let title = lang.t("hub.background.autostart_title");
        let mut background = item(title, lang.t("hub.background.autostart_description"), (Kind::Idle, ""));
        background.toggle =
            cx.act(title, ButtonStyle::Filled, Some(Message::SetBackground(!self.background)));
        background.checked = self.background;
        hub.set_background(background);
    }

    fn flatpak_item(&self, cx: &mut Ctx<'_>) -> Item {
        let lang = cx.lang;
        let pending = self.system_status().pending_flatpak_updates;
        let (detail, badge) = match &self.flatpak {
            _ if !self.tools.flatpak => (
                lang.t("hub.main.flatpak_not_found").to_owned(),
                (Kind::Idle, lang.t("hub.maintenance.unavailable").to_owned()),
            ),
            None => (lang.t("hub.main.checking_remotes").to_owned(), (Kind::Idle, "…".to_owned())),
            Some(Err(err)) => (err.clone(), (Kind::Err, lang.t("hub.maintenance.error").to_owned())),
            Some(Ok(ids)) if ids.is_empty() => (
                lang.t("hub.main.all_apps_current").to_owned(),
                (Kind::Ok, lang.t("hub.main.up_to_date").to_owned()),
            ),
            Some(Ok(ids)) => {
                let mut preview = ids.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ");
                if ids.len() > 3 {
                    let more = (ids.len() - 3).to_string();
                    preview.push_str(&lang.tf("hub.main.and_more", &[("more", &more)]));
                }
                if let Some(bytes) = self.flatpak_bytes {
                    preview = format!("{preview} · {}", transfer::format_bytes(bytes));
                }
                let count = u64::try_from(ids.len()).unwrap_or(u64::MAX);
                (preview, (Kind::Info, lang.plural("hub.main.updates_pending", count, &[])))
            }
        };
        let mut row = item(lang.t("hub.main.flatpak_apps"), &detail, (badge.0, &badge.1));
        if let RunState::Failed(code) = self.flatpak_state {
            row.extra = lang.tf("hub.main.flatpak_update_failed", &[("code", &code.to_string())]).into();
            row.extra_kind = Kind::Err.into();
        }
        let updating = matches!(&self.job, Some(j) if j.kind == JobKind::UpdateFlatpak);
        let wanted = pending > 0 || matches!(self.flatpak, None | Some(Err(_)));
        row.a = if updating {
            cx.busy(lang.t("hub.maintenance.updating_apps"), ButtonStyle::Tonal)
        } else if self.tools.flatpak && wanted {
            let idle = self.job.is_none() && !self.checking;
            let start = idle.then_some(Message::Start(JobKind::UpdateFlatpak));
            cx.act(lang.t("hub.main.update_flatpaks"), ButtonStyle::Tonal, start)
        } else {
            Act::default()
        };
        row
    }

    /// The three slots of the system image: running, staged and the previous
    /// one. Rolling back asks for confirmation and a password, like the
    /// button on the Tools tab.
    fn image_slots(&self, image: &SystemImage, cx: &mut Ctx<'_>) -> Vec<Item> {
        let lang = cx.lang;
        let none = || lang.t("hub.maintenance.none").to_owned();
        let staged_badge = if image.staged.is_some() {
            (Kind::Warn, lang.t("hub.maintenance.reboot_to_apply"))
        } else {
            (Kind::Idle, lang.t("hub.maintenance.nothing_staged"))
        };
        let rollback_badge = if image.rollback_queued || self.rolled_back {
            (Kind::Warn, lang.t("hub.maintenance.starts_next_boot"))
        } else if image.rollback.is_some() {
            (Kind::Ok, lang.t("hub.maintenance.available"))
        } else {
            (Kind::Idle, lang.t("hub.maintenance.empty"))
        };
        let mut rollback = item(
            lang.t("hub.maintenance.previous_version_rollback"),
            &image.rollback.as_ref().map_or_else(none, |i| describe(i, lang)),
            rollback_badge,
        );
        let can_rollback = self.engine().is_some()
            && !self.rolled_back
            && image.can_rollback()
            && self.job.is_none()
            && !self.checking;
        rollback.a = cx.act(
            lang.t("hub.maintenance.rollback_to_previous_version"),
            ButtonStyle::Outlined,
            can_rollback.then_some(Message::Ask(Confirm::Rollback)),
        );
        vec![
            item(
                lang.t("hub.maintenance.running_now"),
                &describe(&image.booted, lang),
                (Kind::Ok, lang.t("hub.maintenance.booted")),
            ),
            item(
                lang.t("hub.maintenance.staged_update"),
                &image.staged.as_ref().map_or_else(none, |i| describe(i, lang)),
                staged_badge,
            ),
            rollback,
        ]
    }

    /// What the last update or rollback achieved.
    fn update_summary(&self) -> Option<(Kind, &'static str)> {
        let lang = self.lang();
        if self.rollback_pending() {
            return Some((Kind::Warn, lang.t("common.previous_version_will_start_at")));
        }
        let stage = self.stage?;
        if !stage.finished {
            return None;
        }
        let failed = |code: Option<i32>| code.is_some_and(|c| ![0, PKEXEC_DISMISSED, CANCELLED].contains(&c));
        let stopped =
            [stage.os, stage.flatpak].iter().any(|c| matches!(c, Some(PKEXEC_DISMISSED | CANCELLED)));
        let (kind, key) = match (failed(stage.os), failed(stage.flatpak)) {
            (true, true) => (Kind::Err, "hub.maintenance.system_and_app_updates_failed"),
            (true, false) => (Kind::Err, "hub.maintenance.system_image_update_failed"),
            (false, true) => (Kind::Err, "hub.maintenance.app_update_failed"),
            (false, false) if stopped => return None,
            (false, false) if self.checking => (Kind::Info, "hub.maintenance.reading_result"),
            (false, false) if self.system_image().is_some_and(|i| i.staged.is_some()) => {
                (Kind::Warn, "hub.maintenance.update_ready_reboot_to_start")
            }
            (false, false) if stage.os.is_some() && self.system_image().is_none() => {
                (Kind::Ok, "common.update_finished_new_system_image")
            }
            (false, false) if stage.os.is_some() => (Kind::Ok, "hub.maintenance.system_and_apps_are_up"),
            (false, false) if stage.flatpak.is_some() => (Kind::Ok, "hub.maintenance.apps_are_up_to_date"),
            (false, false) => return None,
        };
        Some((kind, lang.t(key)))
    }

    // --- Apps ----------------------------------------------------------------

    fn sync_apps(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        self.sync_picks(hub, cx);
        self.sync_launchers(hub, cx);
        self.sync_archive(hub, cx);
        self.sync_media(hub, cx);
    }

    fn sync_picks(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        let idle = !self.archive_busy;
        let count = github::CURATED.len().to_string();
        let badge = if self.curated_loading {
            (Kind::Idle, "…".to_owned())
        } else {
            (Kind::Ok, lang.tf("hub.curated.badge_count", &[("count", &count)]))
        };
        let error = self.archive_error.as_deref();
        hub.set_picks(section((badge.0, &badge.1), lang.t("hub.curated.hint"), error));
        let apps = self.archive_apps.clone().unwrap_or_default();
        let rows = github::CURATED
            .iter()
            .enumerate()
            .map(|(index, pick)| {
                let mut row = item(pick.name, lang.t(pick.description), (Kind::Idle, ""));
                row.icon = pick.icon.into();
                let release = self.curated.as_ref().and_then(|c| c.get(index));
                match (github::installed_pick(&apps, pick), release) {
                    (Some(app), _) => {
                        let version = app.manifest.as_ref().map_or("", |m| m.version.as_str());
                        row.extra = lang.tf("hub.curated.installed_version", &[("version", version)]).into();
                        match self.updates.get(&app.slug) {
                            Some(update) => {
                                (row.badge, row.badge_kind) =
                                    (update.version.as_str().into(), Kind::Warn.into());
                                let message = idle.then(|| Message::UpdateApp(app.slug.clone()));
                                row.a = cx.act(lang.t("hub.archive.update"), ButtonStyle::Filled, message);
                            }
                            None => {
                                (row.badge, row.badge_kind) =
                                    (cx.t("hub.curated.installed"), Kind::Ok.into());
                            }
                        }
                        let remove = idle.then(|| Message::RemoveArchiveApp(app.slug.clone()));
                        row.b = cx.act(lang.t("hub.archive.remove"), ButtonStyle::Outlined, remove);
                    }
                    (None, Some(Ok(release))) => {
                        let ready = github::pick_for_host(release, "").is_some();
                        if ready {
                            row.extra = release.tag.as_str().into();
                        } else {
                            (row.extra, row.extra_kind) = (cx.t("hub.archive.no_asset"), Kind::Err.into());
                        }
                        let install = (idle && ready).then_some(Message::InstallCurated(index));
                        row.a = cx.act(lang.t("hub.archive.install"), ButtonStyle::Filled, install);
                    }
                    (None, Some(Err(_))) => {
                        (row.extra, row.extra_kind) = (cx.t("hub.curated.unavailable"), Kind::Err.into());
                        row.a = cx.act(
                            lang.t("hub.curated.retry"),
                            ButtonStyle::Outlined,
                            Some(Message::RefreshCurated),
                        );
                    }
                    (None, None) => {
                        (row.badge, row.badge_busy) = ("…".into(), true);
                    }
                }
                row
            })
            .collect();
        sync_model(&self.models.pick_rows, rows);
        let refresh = if self.archive_busy {
            cx.busy(lang.t("hub.main.working"), ButtonStyle::Plain)
        } else {
            let message = (!self.curated_loading).then_some(Message::RefreshCurated);
            cx.act(lang.t("hub.curated.refresh"), ButtonStyle::Plain, message)
        };
        hub.set_picks_refresh(refresh);
    }

    fn sync_launchers(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        let refresh = self.job.is_none().then_some(Message::RefreshLaunchers);
        hub.set_launchers_refresh(cx.act(lang.t("hub.main.refresh"), ButtonStyle::Plain, refresh));
        let statuses = match &self.launchers {
            None => {
                let badge = (Kind::Idle, lang.t("hub.main.detecting"));
                hub.set_launchers(section(badge, lang.t("hub.main.detecting_components"), None));
                sync_model(&self.models.launcher_tiles, Vec::new());
                return;
            }
            Some(Err(err)) => {
                let badge = (Kind::Err, lang.t("hub.maintenance.error"));
                hub.set_launchers(section(badge, "", Some(err)));
                sync_model(&self.models.launcher_tiles, Vec::new());
                return;
            }
            Some(Ok(statuses)) => statuses,
        };
        let used: u64 = statuses
            .iter()
            .map(|s| s.app_bytes)
            .chain(self.launcher_data.iter().flatten().flatten().copied())
            .fold(0, u64::saturating_add);
        let badge = if self.tools.flatpak {
            (Kind::Info, lang.tf("hub.launchers.total", &[("size", &format_size(used, lang))]))
        } else {
            (Kind::Idle, lang.t("hub.main.flatpak_not_found").to_owned())
        };
        hub.set_launchers(section((badge.0, &badge.1), lang.t("hub.launchers.intro"), None));
        let tiles =
            Launcher::ALL.into_iter().map(|l| self.launcher_tile(l, &statuses[l.index()], cx)).collect();
        sync_model(&self.models.launcher_tiles, tiles);
    }

    fn launcher_tile(&self, launcher: Launcher, status: &crate::launchers::Status, cx: &mut Ctx<'_>) -> Item {
        let lang = cx.lang;
        let flatpak = !status.installations.is_empty();
        let badge = if flatpak {
            (Kind::Ok, lang.t("hub.main.installed"))
        } else if status.native {
            (Kind::Ok, lang.t("hub.launchers.system_package"))
        } else {
            (Kind::Idle, lang.t("hub.main.not_installed"))
        };
        // `None` while measuring, or if it could not be measured.
        let data = self.launcher_data.and_then(|sizes| sizes[launcher.index()]);
        let data_line =
            |bytes: u64| lang.tf("hub.launchers.data_size", &[("size", &format_size(bytes, lang))]);
        let storage = if flatpak {
            let app = lang.tf("hub.launchers.app_size", &[("size", &format_size(status.app_bytes, lang))]);
            let data = match data {
                Some(bytes) => data_line(bytes),
                None if self.launcher_data.is_none() => lang.t("hub.launchers.measuring").to_owned(),
                None => lang.t("hub.launchers.unknown_size").to_owned(),
            };
            format!("{app} · {data}")
        } else {
            match data {
                Some(bytes) if bytes > 0 => {
                    lang.tf("hub.launchers.leftover", &[("size", &format_size(bytes, lang))])
                }
                _ => String::new(),
            }
        };
        let mut tile = item(launcher.label(), lang.t(launcher.description()), badge);
        tile.extra = storage.into();
        tile.icon = launcher.icon().into();
        let idle = self.job.is_none();
        tile.a = match &self.job {
            Some(j) if j.kind == JobKind::InstallLauncher(launcher) => {
                cx.busy(lang.t("hub.main.installing"), ButtonStyle::Tonal)
            }
            Some(j) if j.kind == JobKind::UninstallLauncher(launcher) => {
                cx.busy(lang.t("hub.launchers.uninstalling"), ButtonStyle::Outlined)
            }
            _ if !self.tools.flatpak => Act::default(),
            _ if flatpak => cx.act(
                lang.t("hub.launchers.uninstall"),
                ButtonStyle::Outlined,
                idle.then_some(Message::Ask(Confirm::UninstallLauncher(launcher))),
            ),
            _ if status.native => Act::default(),
            _ => cx.act(
                lang.t("hub.main.install"),
                ButtonStyle::Filled,
                idle.then_some(Message::Start(JobKind::InstallLauncher(launcher))),
            ),
        };
        tile
    }

    fn sync_archive(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        let idle = !self.archive_busy;
        let badge = match &self.archive_apps {
            None => (Kind::Idle, "…".to_owned()),
            Some(list) if list.is_empty() => (Kind::Idle, lang.t("hub.archive.none_badge").to_owned()),
            Some(list) => {
                (Kind::Ok, lang.tf("hub.archive.badge_count", &[("count", &list.len().to_string())]))
            }
        };
        let error = self.archive_error.as_deref();
        let mut card = section((badge.0, &badge.1), lang.t("hub.archive.hint"), error);
        if self.archive_apps.as_ref().is_some_and(Vec::is_empty) {
            card.note = format!("{}\n\n{}", card.note, lang.t("hub.archive.none")).into();
        }
        hub.set_archive(card);

        hub.set_archive_pending(self.archive_pending.is_some());
        let (mut install, mut cancel, mut choose) = (Act::default(), Act::default(), Act::default());
        if let Some((path, name)) = &self.archive_pending {
            let file = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            hub.set_archive_file(file.into());
            if hub.get_archive_name() != name.as_str() {
                hub.set_archive_name(name.into());
            }
            let ready = !name.trim().is_empty();
            install = cx.act(
                lang.t("hub.archive.install"),
                ButtonStyle::Filled,
                ready.then_some(Message::InstallArchive),
            );
            cancel = cx.act(lang.t("common.cancel"), ButtonStyle::Plain, Some(Message::CancelArchive));
        } else if self.archive_busy {
            choose = cx.busy(lang.t("hub.main.working"), ButtonStyle::Tonal);
        } else {
            choose = cx.act(lang.t("hub.archive.choose"), ButtonStyle::Tonal, Some(Message::PickArchive));
        }
        hub.set_archive_install(install);
        hub.set_archive_cancel(cancel);
        hub.set_archive_choose(choose);

        let apps = self.archive_apps.clone().unwrap_or_default();
        let checkable =
            apps.iter().any(|a| a.manifest.as_ref().is_some_and(crate::archive::Manifest::checkable));
        hub.set_archive_check(if !checkable {
            Act::default()
        } else if self.updates_checking {
            cx.busy(lang.t("hub.archive.checking"), ButtonStyle::Plain)
        } else {
            cx.act(
                lang.t("hub.archive.check_updates"),
                ButtonStyle::Plain,
                idle.then_some(Message::CheckAppUpdates),
            )
        });
        let rows = apps
            .iter()
            .map(|app| {
                let version = app.manifest.as_ref().map(|m| m.version.as_str()).filter(|v| !v.is_empty());
                let detail = match version {
                    Some(v) => format!("{v} · ~/.local/bin/{}", app.slug),
                    None => format!("~/.local/bin/{}", app.slug),
                };
                let mut row = item(&app.name, &detail, (Kind::Idle, ""));
                if let Some(update) = self.updates.get(&app.slug) {
                    (row.badge, row.badge_kind) = (update.version.as_str().into(), Kind::Warn.into());
                    let message = idle.then(|| Message::UpdateApp(app.slug.clone()));
                    row.a = cx.act(lang.t("hub.archive.update"), ButtonStyle::Filled, message);
                }
                let remove = idle.then(|| Message::RemoveArchiveApp(app.slug.clone()));
                row.b = cx.act(lang.t("hub.archive.remove"), ButtonStyle::Outlined, remove);
                row
            })
            .collect();
        sync_model(&self.models.archive_rows, rows);
    }

    fn sync_graphics(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        let refresh = self.graphics.is_some().then_some(Message::RefreshGraphics);
        hub.set_graphics_refresh(cx.act(lang.t("hub.main.refresh"), ButtonStyle::Plain, refresh));
        let note = lang.t("hub.graphics.note");
        let Some(status) = &self.graphics else {
            hub.set_graphics(section((Kind::Idle, lang.t("hub.main.detecting")), note, None));
            sync_model(&self.models.graphics_rows, Vec::new());
            return;
        };
        let badge = if status.gpus.is_empty() {
            (Kind::Idle, lang.t("hub.graphics.none_found"))
        } else if graphics_needs_attention(status) {
            (Kind::Warn, lang.t("hub.graphics.attention"))
        } else {
            (Kind::Ok, lang.t("common.ready"))
        };
        hub.set_graphics(section(badge, note, None));
        sync_model(&self.models.graphics_rows, graphics_rows(status, lang));
    }

    fn sync_media(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        let refresh = self.media.is_some().then_some(Message::RefreshMedia);
        hub.set_media_refresh(cx.act(lang.t("hub.main.refresh"), ButtonStyle::Plain, refresh));
        let note = lang.t("hub.media.note");
        let Some(status) = &self.media else {
            hub.set_media(section((Kind::Idle, lang.t("hub.main.detecting")), note, None));
            sync_model(&self.models.media_rows, Vec::new());
            return;
        };
        let ready = status.ready();
        let badge = if ready == 3 {
            (Kind::Ok, lang.t("common.ready").to_owned())
        } else {
            let (ready, all) = (ready.to_string(), "3".to_owned());
            (Kind::Idle, lang.tf("hub.main.n_of_m_installed", &[("installed", &ready), ("all", &all)]))
        };
        hub.set_media(section((badge.0, &badge.1), note, None));
        sync_model(&self.models.media_rows, media_rows(status, lang));
    }

    // --- Tools ---------------------------------------------------------------

    fn sync_tools(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        hub.set_tools(section((Kind::Idle, ""), "", None));
        let tiles = (0..RECIPES.len())
            // Kōon Picks installs Nocturne; the recipe stays for its own installs.
            .filter(|&i| RECIPES[i].name != recipes::NOCTURNE || self.recipes[i].installed == Some(true))
            .map(|i| self.recipe_tile(i, cx))
            .collect();
        sync_model(&self.models.recipe_tiles, tiles);

        let secure_boot = RECIPES.iter().position(|r| r.name == recipes::SECURE_BOOT);
        let outcome = self
            .secure_boot
            .filter(|_| secure_boot.is_some_and(|i| self.recipes[i].state == RunState::Succeeded));
        hub.set_steps_shown(outcome.is_some());
        if let Some(outcome) = outcome {
            let (kind, title, lines) = match outcome {
                SecureBootOutcome::Off => (Kind::Ok, "hub.maintenance.secure_boot_is_off_so", Vec::new()),
                SecureBootOutcome::AlreadyEnrolled => {
                    (Kind::Ok, "hub.maintenance.key_is_already_enrolled", Vec::new())
                }
                SecureBootOutcome::Queued => {
                    (Kind::Warn, "common.key_queued_finish_on_next", recipes::mok_steps(lang).to_vec())
                }
            };
            let reboot = if lines.is_empty() {
                Act::default()
            } else {
                cx.act(
                    lang.t("common.reboot_now"),
                    ButtonStyle::Filled,
                    self.job.is_none().then_some(Message::Reboot),
                )
            };
            sync_model(&self.models.steps, lines.into_iter().map(SharedString::from).collect());
            hub.set_steps(Steps {
                title: cx.t(title),
                kind: kind.into(),
                lines: ModelRc::from(self.models.steps.clone()),
                reboot,
            });
        }

        // Going back to the previous image.
        let image = self.system_image();
        let can_rollback =
            self.engine().is_some() && !self.rolled_back && image.is_some_and(SystemImage::can_rollback);
        let badge = if image.is_some_and(|i| i.rollback_queued) || self.rolled_back {
            (Kind::Warn, lang.t("hub.maintenance.starts_next_boot"))
        } else if image.is_some_and(|i| i.rollback.is_some()) {
            (Kind::Ok, lang.t("hub.maintenance.available"))
        } else {
            (Kind::Idle, lang.t("hub.maintenance.empty"))
        };
        hub.set_rollback(section(badge, lang.t("hub.tools.rollback_description"), None));
        let previous = image
            .and_then(|i| i.rollback.as_ref())
            .map_or_else(|| lang.t("hub.maintenance.none").to_owned(), |i| describe(i, lang));
        let mut row = item(lang.t("hub.maintenance.previous_version_rollback"), &previous, (Kind::Idle, ""));
        row.icon = "rollback".into();
        let rolling_back = matches!(&self.job, Some(j) if j.kind == JobKind::Rollback);
        let label = lang.t("hub.maintenance.rollback_to_previous_version");
        row.a = if rolling_back {
            cx.busy(label, ButtonStyle::Outlined)
        } else {
            let idle = self.job.is_none() && !self.checking;
            cx.act(
                label,
                ButtonStyle::Outlined,
                (idle && can_rollback).then_some(Message::Ask(Confirm::Rollback)),
            )
        };
        sync_model(&self.models.rollback_rows, vec![row]);

        self.sync_gaming(hub, cx);
        self.sync_graphics(hub, cx);
        self.sync_certs(hub, cx);
    }

    fn recipe_tile(&self, i: usize, cx: &mut Ctx<'_>) -> Item {
        let lang = cx.lang;
        let (def, card) = (&RECIPES[i], &self.recipes[i]);
        let running = matches!(&self.job, Some(j) if j.kind == JobKind::Recipe(i));
        let (kind, label) = match &card.available {
            Err(_) => (Kind::Idle, lang.t("hub.maintenance.unavailable").to_owned()),
            Ok(()) if running => (Kind::Info, lang.t("common.running").to_owned()),
            // A program that is there shows as installed until a run says more.
            Ok(()) if card.installed == Some(true) && card.state == RunState::Idle => {
                (Kind::Ok, lang.t("hub.main.installed").to_owned())
            }
            Ok(()) => match card.state {
                RunState::Idle => (Kind::Idle, String::new()),
                RunState::Running => (Kind::Info, lang.t("common.running").to_owned()),
                RunState::Succeeded => (Kind::Ok, lang.t("hub.main.done").to_owned()),
                RunState::Failed(code) => (Kind::Err, format!("{} ({code})", lang.t("hub.main.failed"))),
            },
        };
        // The justfile's own comment is English, so it only replaces that text.
        let description = match (lang, &card.doc) {
            (Lang::En, Some(doc)) => doc.as_str(),
            _ => def.description.get(lang),
        };
        let mut tile = item(def.title.get(lang), description, (kind, &label));
        tile.badge_busy = running;
        tile.icon = def.icon.into();
        if let Err(reason) = &card.available {
            tile.extra = reason.as_str().into();
        }
        let label = if card.installed == Some(true) {
            lang.t("hub.maintenance.reinstall_update")
        } else if card.installed == Some(false) {
            lang.t("hub.main.install")
        } else if card.state == RunState::Succeeded {
            lang.t("hub.maintenance.run_again")
        } else {
            lang.t("hub.maintenance.run")
        };
        tile.a = if running {
            cx.busy(lang.t("common.running"), ButtonStyle::Tonal)
        } else {
            let message = if def.confirm.is_some() {
                Message::Ask(Confirm::Recipe(i))
            } else {
                Message::Start(JobKind::Recipe(i))
            };
            let ready = self.job.is_none() && card.available.is_ok();
            cx.act(label, ButtonStyle::Tonal, ready.then_some(message))
        };
        tile
    }

    fn sync_gaming(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        let refresh = self.gaming_busy.is_none().then_some(Message::RefreshGaming);
        hub.set_gaming_refresh(cx.act(lang.t("hub.main.refresh"), ButtonStyle::Plain, refresh));
        let Some(status) = &self.gaming else {
            let badge = (Kind::Idle, lang.t("hub.main.detecting"));
            hub.set_gaming(section(badge, lang.t("hub.main.detecting_components"), None));
            sync_model(&self.models.gaming_rows, Vec::new());
            return;
        };
        let installed = Component::ALL.iter().filter(|c| status.get(**c).install != Install::Missing).count();
        let badge = if installed == Component::ALL.len() {
            (Kind::Ok, lang.t("common.ready").to_owned())
        } else {
            let (installed, all) = (installed.to_string(), Component::ALL.len().to_string());
            (Kind::Warn, lang.tf("hub.main.n_of_m_installed", &[("installed", &installed), ("all", &all)]))
        };
        hub.set_gaming(section((badge.0, &badge.1), "", None));
        let idle = self.job.is_none();
        let rows = Component::ALL
            .into_iter()
            .map(|c| {
                let s = status.get(c);
                let mut row = item(c.label(), lang.t(c.toggle_description()), (Kind::Idle, ""));
                let installing = matches!(&self.job, Some(j) if j.kind == JobKind::Install(c));
                match s.install {
                    // Steam is installed from its tile on the Apps tab.
                    Install::Missing if c == Component::Steam => {
                        (row.badge, row.badge_kind) = (cx.t("hub.main.not_installed"), Kind::Idle.into());
                    }
                    // Layering onto a bootc image would stop its updates.
                    Install::Missing if self.tools.bootc => {
                        (row.badge, row.badge_kind) =
                            (cx.t("hub.main.not_in_system_image"), Kind::Idle.into());
                    }
                    Install::Missing => {
                        (row.badge, row.badge_kind) = (cx.t("hub.main.not_installed"), Kind::Warn.into());
                        let can_install = backend::install_command(c, self.tools).is_some();
                        row.a = if installing {
                            cx.busy(lang.t("hub.main.installing"), ButtonStyle::Tonal)
                        } else {
                            let message =
                                (idle && can_install).then_some(Message::Start(JobKind::Install(c)));
                            cx.act(lang.t("hub.main.install"), ButtonStyle::Tonal, message)
                        };
                    }
                    install => {
                        let via = match install {
                            Install::Flatpak => "Flatpak",
                            Install::System if self.tools.bootc => lang.t("hub.main.built_in"),
                            _ => lang.t("hub.main.installed"),
                        };
                        (row.badge, row.badge_kind) = (via.into(), Kind::Ok.into());
                        let (kind, label) = match (c, s.running) {
                            (Component::Steam, true) => (Kind::Ok, "common.running"),
                            (Component::Steam, false) => (Kind::Idle, "hub.main.not_running"),
                            (Component::GameMode, true) => (Kind::Ok, "hub.main.active"),
                            (Component::GameMode, false) => (Kind::Idle, "hub.main.on_demand"),
                            (Component::MangoHud, true) => (Kind::Ok, "hub.main.global"),
                            (Component::MangoHud, false) => (Kind::Idle, "hub.main.per_game"),
                        };
                        (row.extra, row.extra_kind) = (cx.t(label), kind.into());
                    }
                }
                let busy = self.gaming_busy == Some(c);
                row.badge_busy = busy;
                let can_toggle = s.install != Install::Missing
                    && self.gaming_busy.is_none()
                    && (c != Component::GameMode || self.tools.systemctl);
                row.toggle = cx.act(
                    c.label(),
                    ButtonStyle::Filled,
                    can_toggle.then_some(Message::ToggleComponent(c, !s.enabled)),
                );
                row.checked = s.enabled;
                row
            })
            .collect();
        sync_model(&self.models.gaming_rows, rows);
    }

    fn sync_certs(&self, hub: &Hub<'_>, cx: &mut Ctx<'_>) {
        let lang = cx.lang;
        let idle = !self.certs_busy;
        let badge = match &self.certs {
            None => (Kind::Idle, "…".to_owned()),
            Some(list) if list.is_empty() => (Kind::Idle, lang.t("hub.main.not_installed").to_owned()),
            Some(list) => (Kind::Ok, lang.tf("hub.certs.badge_count", &[("count", &list.len().to_string())])),
        };
        let mut card = section((badge.0, &badge.1), lang.t("hub.certs.hint"), self.certs_error.as_deref());
        if self.certs.as_ref().is_some_and(Vec::is_empty) {
            card.note = format!("{}\n\n{}", card.note, lang.t("hub.certs.none")).into();
        }
        hub.set_certs(card);
        hub.set_certs_choose(if self.certs_busy {
            cx.busy(lang.t("hub.main.working"), ButtonStyle::Tonal)
        } else {
            cx.act(lang.t("hub.certs.choose"), ButtonStyle::Tonal, Some(Message::PickCertificate))
        });
        let rows = self
            .certs
            .iter()
            .flatten()
            .map(|anchor| {
                let mut row = item(&anchor.file, "", (Kind::Idle, ""));
                let remove = idle.then(|| Message::RemoveCertificate(anchor.clone()));
                row.a = cx.act(lang.t("hub.certs.remove"), ButtonStyle::Outlined, remove);
                row
            })
            .collect();
        sync_model(&self.models.cert_rows, rows);
    }
}

/// The live download card.
fn transfer_view(m: &Meter, cx: &mut Ctx<'_>) -> TransferView {
    let lang = cx.lang;
    let title = match (m.transfer, m.phase) {
        (Transfer::System(_), Phase::Preparing) => "hub.transfer.os_preparing",
        (Transfer::System(_), Phase::Downloading) => "hub.transfer.os_downloading",
        (Transfer::System(_), Phase::Applying) => "hub.transfer.os_applying",
        (Transfer::Apps, Phase::Preparing) => "hub.transfer.apps_preparing",
        (Transfer::Apps, _) => "hub.transfer.apps_downloading",
    };
    let paused = lang.t("hub.transfer.paused");
    let (state, kind) = if m.cancelling {
        (lang.t("hub.transfer.cancelling").to_owned(), Kind::Warn)
    } else if !m.started {
        (lang.t("hub.transfer.waiting_for_password").to_owned(), Kind::Info)
    } else if m.paused {
        (paused.to_owned(), Kind::Warn)
    } else if let Some(attempt) = m.reconnecting {
        (reconnecting(lang, attempt), Kind::Info)
    } else {
        (String::new(), Kind::Idle)
    };
    let downloaded = transfer::format_bytes(m.downloaded());
    let amount = match m.total() {
        Some(total) => format!("{downloaded} / {}", transfer::format_bytes(total)),
        None => lang.tf("hub.transfer.downloaded", &[("size", &downloaded)]),
    };
    let speed = transfer::format_speed(m.speed());
    let speed = if m.paused { format!("{speed} — {paused}") } else { speed };
    let fraction = m.fraction();
    let mut detail = Vec::new();
    if let Some((done, total)) = m.steps.filter(|(_, total)| *total > 1) {
        detail.push(match m.transfer {
            Transfer::System(_) => {
                lang.tf("hub.transfer.layers", &[("done", &done.to_string()), ("total", &total.to_string())])
            }
            Transfer::Apps => {
                let current = (done + 1).min(total).to_string();
                lang.tf("hub.transfer.packages", &[("done", &current), ("total", &total.to_string())])
            }
        });
    }
    if m.started {
        let time = transfer::format_elapsed(m.elapsed());
        detail.push(lang.tf("hub.transfer.elapsed", &[("time", &time)]));
    }
    let pause = if m.paused {
        let message = (!m.cancelling).then_some(Message::Resume);
        cx.act(lang.t("hub.transfer.resume"), ButtonStyle::Filled, message)
    } else {
        let message = (m.started && !m.cancelling).then_some(Message::Pause);
        cx.act(lang.t("hub.transfer.pause"), ButtonStyle::Tonal, message)
    };
    let cancel = if m.cancelling {
        cx.busy(lang.t("hub.transfer.cancelling"), ButtonStyle::Outlined)
    } else {
        cx.act(lang.t("hub.transfer.cancel"), ButtonStyle::Outlined, Some(Message::Cancel))
    };
    TransferView {
        active: true,
        title: cx.t(title),
        state: state.into(),
        state_kind: kind.into(),
        amount: amount.into(),
        speed: speed.into(),
        percent: fraction.map(|f| format!("{}%", (f * 100.0).floor() as u32)).unwrap_or_default().into(),
        value: fraction.unwrap_or(0.0) as f32,
        indeterminate: fraction.is_none() && m.started && !m.paused,
        detail: detail.join(" · ").into(),
        pause,
        cancel,
    }
}

fn log_view(log: &LogBuffer, open: bool, lang: Lang, toggle: i32, clear: i32) -> LogView {
    let summary = match log.len() {
        0 => lang.t("hub.log.output").to_owned(),
        n => lang.plural("hub.log.output_lines", n as u64, &[]),
    };
    let hidden = if log.hidden() > 0 && open {
        lang.plural("hub.log.hidden_lines", log.hidden() as u64, &[])
    } else {
        String::new()
    };
    LogView {
        summary: summary.into(),
        hidden_note: hidden.into(),
        last_line: log.last().map(|l| l.text.as_str()).unwrap_or_default().into(),
        open,
        toggle,
        clear,
    }
}
