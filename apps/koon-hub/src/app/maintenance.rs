//! The "System & Maintenance" tab: image status, updates, rollback and the
//! setup recipes.

use iced::widget::{Column, column, container, row, space};
use iced::{Alignment, Element, Length};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption, heading};
use koon_ui::{
    BadgeKind, accent_button, banner, ghost_button, glass_card_with, spinner, status_badge, toggle_row,
};

use super::{App, Confirm, Job, JobKind, LogTarget, Message, RunState};
use crate::alert::app::PKEXEC_DISMISSED;
use crate::bootc::{Image, SystemImage};
use crate::recipes::{self, RECIPES, SecureBootOutcome};
use koon_i18n::Lang;

/// Recipe cards per row.
const COLUMNS: usize = 2;

fn describe(image: &Image, lang: Lang) -> String {
    let version = image.version.as_deref().unwrap_or(lang.t("hub.maintenance.unknown_version"));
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
        page.push(self.update_card()).push(self.background_card()).push(self.setup_card())
    }

    fn image_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let status = self.system_status();

        let badge = if self.checking {
            let text = lang.t("hub.maintenance.checking");
            status_badge(BadgeKind::Info, format!("{} {text}", spinner(self.spin)))
        } else if status.reboot_required || self.rolled_back {
            status_badge(BadgeKind::Warn, lang.t("hub.maintenance.reboot_pending"))
        } else if status.pending_os_updates > 0 {
            status_badge(BadgeKind::Info, lang.t("hub.maintenance.update_available"))
        } else if self.system_image().is_some() {
            status_badge(BadgeKind::Ok, lang.t("common.ready"))
        } else {
            status_badge(BadgeKind::Idle, lang.t("hub.maintenance.unavailable"))
        };

        let content: Element<'_, Message> = match &self.image {
            Some(Ok(image)) => self.image_slots(image),
            Some(Err(err)) => item(
                lang.t("hub.maintenance.system_status_could_not_be"),
                err.clone(),
                status_badge(BadgeKind::Err, lang.t("hub.maintenance.error")),
            ),
            None => {
                let detail = if !self.tools.bootc && !self.tools.rpm_ostree {
                    lang.t("hub.maintenance.this_is_not_atomic_system")
                } else {
                    lang.t("hub.maintenance.reading_system_status")
                };
                caption(detail).into()
            }
        };

        glass_card_with(lang.t("hub.maintenance.operating_system"), Some(badge), content)
    }

    fn image_slots<'a>(&'a self, image: &'a SystemImage) -> Element<'a, Message> {
        let lang = self.lang;
        let none = || lang.t("hub.maintenance.none").to_owned();

        let staged_badge = if image.staged.is_some() {
            status_badge(BadgeKind::Warn, lang.t("hub.maintenance.reboot_to_apply"))
        } else {
            status_badge(BadgeKind::Idle, lang.t("hub.maintenance.nothing_staged"))
        };
        let rollback_badge = if image.rollback_queued || self.rolled_back {
            status_badge(BadgeKind::Warn, lang.t("hub.maintenance.starts_next_boot"))
        } else if image.rollback.is_some() {
            status_badge(BadgeKind::Ok, lang.t("hub.maintenance.available"))
        } else {
            status_badge(BadgeKind::Idle, lang.t("hub.maintenance.empty"))
        };

        column![
            item(
                lang.t("hub.maintenance.running_now"),
                describe(&image.booted, lang),
                status_badge(BadgeKind::Ok, lang.t("hub.maintenance.booted")),
            ),
            item(
                lang.t("hub.maintenance.staged_update"),
                image.staged.as_ref().map_or_else(none, |i| describe(i, lang)),
                staged_badge,
            ),
            item(
                lang.t("hub.maintenance.previous_version_rollback"),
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
        let mut content =
            column![body(lang.t("hub.maintenance.packages_were_added_on_top"))].spacing(spacing::SM);
        if !image.layered_packages.is_empty() {
            content = content.push(caption(image.layered_packages.join(", ")));
        }
        content = content.push(
            row![
                space::horizontal(),
                ghost_button(
                    lang.t("hub.maintenance.remove_layered_packages"),
                    (idle && self.tools.rpm_ostree).then_some(Message::Ask(Confirm::ResetLayers)),
                    None,
                ),
                accent_button(
                    lang.t("hub.maintenance.update_with_rpm_ostree"),
                    (idle && self.tools.rpm_ostree && !self.rollback_pending())
                        .then_some(Message::StageUpdate),
                ),
            ]
            .spacing(spacing::SM),
        );

        glass_card_with(
            lang.t("hub.maintenance.layered_packages"),
            Some(status_badge(BadgeKind::Warn, lang.t("hub.maintenance.bootc_paused"))),
            content,
        )
    }

    /// What the last update or rollback achieved.
    fn update_summary(&self) -> Option<(BadgeKind, &'static str)> {
        let lang = self.lang;
        if self.rollback_pending() {
            return Some((BadgeKind::Warn, lang.t("common.previous_version_will_start_at")));
        }
        let stage = self.stage?;
        if !stage.finished {
            return Some((
                BadgeKind::Info,
                match self.job.as_ref().map(|j| &j.kind) {
                    Some(JobKind::UpdateFlatpak) => lang.t("hub.maintenance.updating_apps"),
                    _ => lang.t("hub.maintenance.updating_system_image"),
                },
            ));
        }
        let failed = |code: Option<i32>| code.is_some_and(|c| c != 0 && c != PKEXEC_DISMISSED);
        let cancelled = [stage.os, stage.flatpak].contains(&Some(PKEXEC_DISMISSED));
        let (kind, key) = match (failed(stage.os), failed(stage.flatpak)) {
            (true, true) => (BadgeKind::Err, "hub.maintenance.system_and_app_updates_failed"),
            (true, false) => (BadgeKind::Err, "hub.maintenance.system_image_update_failed"),
            (false, true) => (BadgeKind::Err, "hub.maintenance.app_update_failed"),
            (false, false) if cancelled => return None,
            (false, false) if self.checking => (BadgeKind::Info, "hub.maintenance.reading_result"),
            (false, false) if self.system_image().is_some_and(|i| i.staged.is_some()) => {
                (BadgeKind::Warn, "hub.maintenance.update_ready_reboot_to_start")
            }
            (false, false) if stage.os.is_some() && self.system_image().is_none() => {
                (BadgeKind::Ok, "common.update_finished_new_system_image")
            }
            (false, false) if stage.os.is_some() => (BadgeKind::Ok, "hub.maintenance.system_and_apps_are_up"),
            (false, false) if stage.flatpak.is_some() => {
                (BadgeKind::Ok, "hub.maintenance.apps_are_up_to_date")
            }
            (false, false) => return None,
        };
        Some((kind, lang.t(key)))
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

        let stage_label = lang.t("hub.maintenance.check_stage_update");
        let rollback_label = lang.t("hub.maintenance.rollback_to_previous_version");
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
                lang.t("common.reboot_now"),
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
                lang.t("hub.maintenance.refresh_status"),
                idle.then_some(Message::CheckUpdates),
                self.busy_frame(self.checking),
            ));

        let explanation = if self.engine().is_some() {
            lang.t("hub.maintenance.downloads_new_system_image_and")
        } else {
            lang.t("hub.maintenance.updates_all_apps_there_is")
        };
        let mut content = column![caption(explanation)].spacing(spacing::SM);
        if let Some((kind, text)) = self.update_summary() {
            content = content.push(banner(kind, text, None::<Message>));
        }
        content = content.push(actions.wrap()).push(self.updates_log_view());

        glass_card_with(lang.t("hub.maintenance.updates_rollback"), None::<Element<'_, Message>>, content)
    }

    fn background_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let toggle = toggle_row(
            lang.t("hub.background.autostart_title"),
            lang.t("hub.background.autostart_description"),
            Vec::<Element<'_, Message>>::new(),
            self.background,
            Some(Message::SetBackground),
        );
        glass_card_with(
            lang.t("hub.background.autostart_title"),
            None::<Element<'_, Message>>,
            container(toggle).padding([10, 14]).style(theme::panel),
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
        glass_card_with(self.lang.t("hub.maintenance.hardware_setup"), None::<Element<'_, Message>>, grid)
    }

    fn recipe_card(&self, i: usize) -> Element<'_, Message> {
        let lang = self.lang;
        let (def, card) = (&RECIPES[i], &self.recipes[i]);
        let running = matches!(&self.job, Some(Job { kind: JobKind::Recipe(j), .. }) if *j == i);
        let (kind, label) = match &card.available {
            Err(_) => (BadgeKind::Idle, lang.t("hub.maintenance.unavailable").to_owned()),
            Ok(()) if running => {
                (BadgeKind::Info, format!("{} {}", spinner(self.spin), lang.t("common.running")))
            }
            // A program that is there shows as installed until a run says more.
            Ok(()) if card.installed == Some(true) && card.state == RunState::Idle => {
                (BadgeKind::Ok, lang.t("hub.main.installed").to_owned())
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
            ghost_button(lang.t("common.running"), None, Some(self.spin))
        } else {
            let label = if card.installed == Some(true) {
                lang.t("hub.maintenance.reinstall_update")
            } else if card.installed == Some(false) {
                lang.t("hub.main.install")
            } else if card.state == RunState::Succeeded {
                lang.t("hub.maintenance.run_again")
            } else {
                lang.t("hub.maintenance.run")
            };
            let message = if def.confirm.is_some() {
                Message::Ask(Confirm::Recipe(i))
            } else {
                Message::Start(JobKind::Recipe(i))
            };
            accent_button(label, (self.job.is_none() && card.available.is_ok()).then_some(message))
        };
        col = col.push(row![space::horizontal(), button]).push(self.log_view(
            &card.log,
            card.log_open,
            LogTarget::Recipe(i),
        ));

        container(col).padding(spacing::MD).width(Length::Fill).style(theme::panel).into()
    }

    fn secure_boot_result(&self, outcome: SecureBootOutcome) -> Element<'_, Message> {
        let lang = self.lang;
        match outcome {
            SecureBootOutcome::Off => {
                banner(BadgeKind::Ok, lang.t("hub.maintenance.secure_boot_is_off_so"), None::<Message>)
            }
            SecureBootOutcome::AlreadyEnrolled => {
                banner(BadgeKind::Ok, lang.t("hub.maintenance.key_is_already_enrolled"), None::<Message>)
            }
            SecureBootOutcome::Queued => {
                let steps = recipes::mok_steps(lang)
                    .into_iter()
                    .enumerate()
                    .map(|(n, step)| body(format!("{}. {step}", n + 1)).into());
                column![
                    banner(BadgeKind::Warn, lang.t("common.key_queued_finish_on_next"), None::<Message>,),
                    column(steps).spacing(spacing::XS),
                    row![
                        space::horizontal(),
                        accent_button(
                            lang.t("common.reboot_now"),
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
