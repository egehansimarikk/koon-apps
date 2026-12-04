//! The "System & Maintenance" tab: image status, updates, rollback and the
//! setup recipes.

use iced::widget::{Column, column, container, row, space};
use iced::{Alignment, Element, Length};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption, heading};
use koon_ui::{
    BadgeKind, accent_button, banner, ghost_button, glass_card_with, log_viewer, spinner, status_badge,
};

use super::{App, Confirm, Job, JobKind, LogTarget, Message, RunState};
use crate::alert::app::PKEXEC_DISMISSED;
use crate::bootc::{Image, SystemImage};
use crate::i18n::Lang;
use crate::recipes::{self, RECIPES, SecureBootOutcome};

/// Recipe cards per row.
const COLUMNS: usize = 2;

fn describe(image: &Image, lang: Lang) -> String {
    let version = image.version.as_deref().unwrap_or(lang.pick("unknown version", "bilinmeyen sürüm"));
    if image.reference.is_empty() { version.to_owned() } else { format!("{version} · {}", image.reference) }
}

fn item<'a>(name: &'a str, detail: String, badge: Element<'a, Message>) -> Element<'a, Message> {
    container(
        row![column![body(name), caption(detail)].spacing(2).width(Length::Fill), badge]
            .spacing(spacing::MD)
            .align_y(Alignment::Center),
    )
    .padding([10, 14])
    .style(theme::panel)
    .into()
}

impl App {
    pub(super) fn maintenance_tab<'a>(&'a self, page: Column<'a, Message>) -> Column<'a, Message> {
        let mut page = page.push(self.image_card());
        if let Some(image) = self.system_image().filter(|i| i.layered) {
            page = page.push(self.layered_card(image));
        }
        page.push(self.update_card()).push(self.setup_card())
    }

    fn image_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let status = self.system_status();

        let badge = if self.checking {
            let text = lang.pick("Checking", "Denetleniyor");
            status_badge(BadgeKind::Info, format!("{} {text}", spinner(self.spin)))
        } else if status.reboot_required || self.rolled_back {
            status_badge(BadgeKind::Warn, lang.pick("Reboot pending", "Yeniden başlatma bekliyor"))
        } else if status.pending_os_updates > 0 {
            status_badge(BadgeKind::Info, lang.pick("Update available", "Güncelleme var"))
        } else if self.system_image().is_some() {
            status_badge(BadgeKind::Ok, lang.pick("Ready", "Hazır"))
        } else {
            status_badge(BadgeKind::Idle, lang.pick("Unavailable", "Kullanılamıyor"))
        };

        let content: Element<'_, Message> = match &self.image {
            Some(Ok(image)) => self.image_slots(image),
            Some(Err(err)) => item(
                lang.pick("System status could not be read", "Sistem durumu okunamadı"),
                err.clone(),
                status_badge(BadgeKind::Err, lang.pick("Error", "Hata")),
            ),
            None => {
                let detail = if !self.tools.bootc && !self.tools.rpm_ostree {
                    lang.pick(
                        "This is not an atomic system: neither bootc nor rpm-ostree is installed.",
                        "Bu atomik bir sistem değil: bootc da rpm-ostree de kurulu değil.",
                    )
                } else {
                    lang.pick("Reading system status…", "Sistem durumu okunuyor…")
                };
                caption(detail).into()
            }
        };

        glass_card_with(lang.pick("Operating System", "İşletim Sistemi"), Some(badge), content)
    }

    fn image_slots<'a>(&'a self, image: &'a SystemImage) -> Element<'a, Message> {
        let lang = self.lang;
        let none = || lang.pick("None", "Yok").to_owned();

        let staged_badge = if image.staged.is_some() {
            status_badge(BadgeKind::Warn, lang.pick("Reboot to apply", "Yeniden başlatınca uygulanır"))
        } else {
            status_badge(BadgeKind::Idle, lang.pick("Nothing staged", "Hazırlanan yok"))
        };
        let rollback_badge = if image.rollback_queued || self.rolled_back {
            status_badge(BadgeKind::Warn, lang.pick("Starts next boot", "Sonraki açılışta başlayacak"))
        } else if image.rollback.is_some() {
            status_badge(BadgeKind::Ok, lang.pick("Available", "Kullanılabilir"))
        } else {
            status_badge(BadgeKind::Idle, lang.pick("Empty", "Boş"))
        };

        column![
            item(
                lang.pick("Running now", "Şu an çalışan"),
                describe(&image.booted, lang),
                status_badge(BadgeKind::Ok, lang.pick("Booted", "Açık")),
            ),
            item(
                lang.pick("Staged update", "Hazırlanan güncelleme"),
                image.staged.as_ref().map_or_else(none, |i| describe(i, lang)),
                staged_badge,
            ),
            item(
                lang.pick("Previous version (rollback)", "Önceki sürüm (geri alma)"),
                image.rollback.as_ref().map_or_else(none, |i| describe(i, lang)),
                rollback_badge,
            ),
        ]
        .spacing(spacing::SM)
        .into()
    }

    fn layered_card<'a>(&'a self, image: &'a SystemImage) -> Element<'a, Message> {
        let lang = self.lang;
        let idle = self.job.is_none() && !self.checking;
        let mut content = column![body(lang.pick(
            "Packages were added on top of the system image with rpm-ostree, so bootc has paused: it \
             cannot update a modified system. Update with rpm-ostree to keep them, or remove them to \
             return to normal updates.",
            "Sistem imajının üzerine rpm-ostree ile paket eklendiği için bootc duraklatıldı: \
             değiştirilmiş bir sistemi güncelleyemez. Paketleri korumak için rpm-ostree ile \
             güncelleyin veya normal güncellemelere dönmek için kaldırın.",
        ))]
        .spacing(spacing::SM);
        if !image.layered_packages.is_empty() {
            content = content.push(caption(image.layered_packages.join(", ")));
        }
        content = content.push(
            row![
                space::horizontal(),
                ghost_button(
                    lang.pick("Remove Layered Packages", "Katmanlı Paketleri Kaldır"),
                    (idle && self.tools.rpm_ostree).then_some(Message::Ask(Confirm::ResetLayers)),
                    None,
                ),
                accent_button(
                    lang.pick("Update with rpm-ostree", "rpm-ostree ile Güncelle"),
                    (idle && self.tools.rpm_ostree && !self.rollback_pending())
                        .then_some(Message::StageUpdate),
                ),
            ]
            .spacing(spacing::SM),
        );

        glass_card_with(
            lang.pick("Layered Packages", "Katmanlı Paketler"),
            Some(status_badge(BadgeKind::Warn, lang.pick("bootc paused", "bootc duraklatıldı"))),
            content,
        )
    }

    /// What the last update or rollback achieved.
    fn update_summary(&self) -> Option<(BadgeKind, &'static str)> {
        let lang = self.lang;
        if self.rollback_pending() {
            return Some((
                BadgeKind::Warn,
                lang.pick(
                    "The previous version will start at the next reboot.",
                    "Bir sonraki açılışta önceki sürüm başlayacak.",
                ),
            ));
        }
        let stage = self.stage?;
        if !stage.finished {
            return Some((
                BadgeKind::Info,
                match self.job.as_ref().map(|j| &j.kind) {
                    Some(JobKind::UpdateFlatpak) => lang.pick("Updating apps…", "Uygulamalar güncelleniyor…"),
                    _ => lang.pick("Updating the system image…", "Sistem imajı güncelleniyor…"),
                },
            ));
        }
        let failed = |code: Option<i32>| code.is_some_and(|c| c != 0 && c != PKEXEC_DISMISSED);
        let cancelled = [stage.os, stage.flatpak].contains(&Some(PKEXEC_DISMISSED));
        let (kind, en, tr) = match (failed(stage.os), failed(stage.flatpak)) {
            (true, true) => (
                BadgeKind::Err,
                "The system and app updates failed.",
                "Sistem ve uygulama güncellemeleri başarısız oldu.",
            ),
            (true, false) => {
                (BadgeKind::Err, "The system image update failed.", "Sistem imajı güncellenemedi.")
            }
            (false, true) => (BadgeKind::Err, "The app update failed.", "Uygulamalar güncellenemedi."),
            (false, false) if cancelled => return None,
            (false, false) if self.checking => (BadgeKind::Info, "Reading the result…", "Sonuç okunuyor…"),
            (false, false) if self.system_image().is_some_and(|i| i.staged.is_some()) => (
                BadgeKind::Warn,
                "Update ready. Reboot to start using it.",
                "Güncelleme hazır. Kullanmaya başlamak için yeniden başlatın.",
            ),
            (false, false) if stage.os.is_some() && self.system_image().is_none() => (
                BadgeKind::Ok,
                "Update finished. A new system image takes effect after a reboot.",
                "Güncelleme tamamlandı. Yeni sistem imajı yeniden başlatınca etkin olur.",
            ),
            (false, false) if stage.os.is_some() => {
                (BadgeKind::Ok, "The system and apps are up to date.", "Sistem ve uygulamalar güncel.")
            }
            (false, false) if stage.flatpak.is_some() => {
                (BadgeKind::Ok, "Apps are up to date.", "Uygulamalar güncel.")
            }
            (false, false) => return None,
        };
        Some((kind, lang.pick(en, tr)))
    }

    fn update_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let idle = self.job.is_none() && !self.checking;
        let upgrading = self.stage.is_some_and(|s| !s.finished);
        let rolling_back = matches!(self.job, Some(Job { kind: JobKind::Rollback, .. }));
        let can_update = (self.engine().is_some() || self.tools.flatpak) && !self.rollback_pending();
        let can_rollback = self.engine().is_some()
            && !self.rolled_back
            && self.system_image().is_some_and(SystemImage::can_rollback);

        let stage_label = lang.pick("Check & Stage Update", "Güncellemeyi Denetle ve Hazırla");
        let rollback_label = lang.pick("Rollback to Previous Version", "Önceki Sürüme Geri Dön");
        // No spacer in here: a filling one would force the row to wrap early.
        let mut actions = row![if upgrading {
            ghost_button(stage_label, None, self.busy_frame(true))
        } else {
            accent_button(stage_label, (idle && can_update).then_some(Message::StageUpdate))
        }]
        .spacing(spacing::SM)
        .align_y(Alignment::Center);
        if self.rolled_back || self.system_status().reboot_required {
            actions = actions.push(accent_button(
                lang.pick("Reboot Now", "Şimdi Yeniden Başlat"),
                self.job.is_none().then_some(Message::Reboot),
            ));
        }
        actions = actions
            .push(ghost_button(
                rollback_label,
                (idle && can_rollback).then_some(Message::Ask(Confirm::Rollback)),
                self.busy_frame(rolling_back),
            ))
            .push(ghost_button(
                lang.pick("Refresh status", "Durumu Yenile"),
                idle.then_some(Message::CheckUpdates),
                self.busy_frame(self.checking),
            ));

        let explanation = if self.engine().is_some() {
            lang.pick(
                "Downloads the new system image and updates all apps. The system image changes only \
                 when you reboot.",
                "Yeni sistem imajını indirir ve tüm uygulamaları günceller. Sistem imajı ancak yeniden \
                 başlattığınızda değişir.",
            )
        } else {
            lang.pick(
                "Updates all apps. There is no system image to update here.",
                "Tüm uygulamaları günceller. Burada güncellenecek bir sistem imajı yok.",
            )
        };
        let mut content = column![caption(explanation)].spacing(spacing::SM);
        if let Some((kind, text)) = self.update_summary() {
            content = content.push(banner(kind, text, None::<Message>));
        }
        content = content.push(actions.wrap()).push(self.updates_log_view());

        glass_card_with(
            lang.pick("Updates & Rollback", "Güncelleme ve Geri Alma"),
            None::<Element<'_, Message>>,
            content,
        )
    }

    fn setup_card(&self) -> Element<'_, Message> {
        let mut grid = column![].spacing(spacing::MD);
        let indices: Vec<usize> = (0..self.recipes.len()).collect();
        for chunk in indices.chunks(COLUMNS) {
            grid = grid.push(
                row(chunk.iter().map(|&i| self.recipe_card(i))).spacing(spacing::MD).width(Length::Fill),
            );
        }
        glass_card_with(
            self.lang.pick("Hardware & Setup", "Donanım ve Kurulum"),
            None::<Element<'_, Message>>,
            grid,
        )
    }

    fn recipe_card(&self, i: usize) -> Element<'_, Message> {
        let lang = self.lang;
        let (def, card) = (&RECIPES[i], &self.recipes[i]);
        let running = matches!(&self.job, Some(Job { kind: JobKind::Recipe(j), .. }) if *j == i);
        let (kind, label) = match &card.available {
            Err(_) => (BadgeKind::Idle, lang.pick("Unavailable", "Kullanılamıyor").to_owned()),
            Ok(()) if running => {
                (BadgeKind::Info, format!("{} {}", spinner(self.spin), lang.pick("Running", "Çalışıyor")))
            }
            Ok(()) => card.state.badge(lang),
        };
        // The justfile's own comment is English, so it only replaces that text.
        let description = match (lang, &card.doc) {
            (Lang::En, Some(doc)) => doc.as_str(),
            _ => def.description.get(lang),
        };

        let mut col = column![
            row![heading(def.title.get(lang)), space::horizontal(), status_badge(kind, label)]
                .align_y(Alignment::Center),
            caption(description),
        ]
        .spacing(spacing::SM);
        if let Err(reason) = &card.available {
            col = col.push(caption(reason.as_str()));
        }
        if def.name == recipes::SECURE_BOOT
            && let Some(outcome) = self.secure_boot.filter(|_| card.state == RunState::Succeeded)
        {
            col = col.push(self.secure_boot_result(outcome));
        }

        let button = if running {
            ghost_button(lang.pick("Running", "Çalışıyor"), None, Some(self.spin))
        } else {
            let label = if card.state == RunState::Succeeded {
                lang.pick("Run again", "Yeniden Çalıştır")
            } else {
                lang.pick("Run", "Çalıştır")
            };
            let message = if def.confirm.is_some() {
                Message::Ask(Confirm::Recipe(i))
            } else {
                Message::Start(JobKind::Recipe(i))
            };
            accent_button(label, (self.job.is_none() && card.available.is_ok()).then_some(message))
        };
        col = col.push(row![space::horizontal(), button]).push(log_viewer(
            &card.log,
            card.log_open,
            Message::ToggleLog(LogTarget::Recipe(i)),
            Some(Message::ClearLog(LogTarget::Recipe(i))),
        ));

        container(col).padding(spacing::MD).width(Length::Fill).style(theme::panel).into()
    }

    fn secure_boot_result(&self, outcome: SecureBootOutcome) -> Element<'_, Message> {
        let lang = self.lang;
        match outcome {
            SecureBootOutcome::Off => banner(
                BadgeKind::Ok,
                lang.pick(
                    "Secure Boot is off, so no key is needed.",
                    "Secure Boot kapalı, anahtar gerekmiyor.",
                ),
                None::<Message>,
            ),
            SecureBootOutcome::AlreadyEnrolled => banner(
                BadgeKind::Ok,
                lang.pick("The key is already enrolled.", "Anahtar zaten kayıtlı."),
                None::<Message>,
            ),
            SecureBootOutcome::Queued => {
                let steps = recipes::mok_steps(lang)
                    .into_iter()
                    .enumerate()
                    .map(|(n, step)| body(format!("{}. {step}", n + 1)).into());
                column![
                    banner(
                        BadgeKind::Warn,
                        lang.pick(
                            "Key queued. Finish on the next boot:",
                            "Anahtar sırada. Sonraki açılışta tamamlayın:"
                        ),
                        None::<Message>,
                    ),
                    column(steps).spacing(spacing::XS),
                    row![
                        space::horizontal(),
                        accent_button(
                            lang.pick("Reboot Now", "Şimdi Yeniden Başlat"),
                            self.job.is_none().then_some(Message::Reboot),
                        ),
                    ],
                ]
                .spacing(spacing::SM)
                .into()
            }
        }
    }
}
