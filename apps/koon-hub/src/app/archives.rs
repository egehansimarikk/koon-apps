//! The "Install from File" card of the Apps & Gaming tab: pick a tarball or AppImage,
//! confirm the display name, and list or remove what was installed this way.

use iced::widget::{column, container, row, space, text_input};
use iced::{Alignment, Element, Length};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption};
use koon_ui::{BadgeKind, accent_button, ghost_button, glass_card_with, status_badge};

use crate::archive;

use super::{App, Message};

impl App {
    pub(super) fn archive_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let idle = !self.archive_busy;
        let badge = match &self.archive_apps {
            None => status_badge(BadgeKind::Idle, "…"),
            Some(list) if list.is_empty() => status_badge(BadgeKind::Idle, lang.t("hub.archive.none_badge")),
            Some(list) => status_badge(
                BadgeKind::Ok,
                lang.tf("hub.archive.badge_count", &[("count", &list.len().to_string())]),
            ),
        };

        let mut content = column![caption(lang.t("hub.archive.hint"))].spacing(spacing::SM);
        if let Some((path, name)) = &self.archive_pending {
            let file = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let can_install = !name.trim().is_empty();
            let mut input = text_input(lang.t("hub.archive.name_placeholder"), name)
                .on_input(Message::ArchiveNameChanged)
                .style(theme::input)
                .padding([8, 12]);
            if can_install {
                input = input.on_submit(Message::InstallArchive);
            }
            content = content.push(
                column![
                    caption(file),
                    caption(lang.t("hub.archive.name_label")),
                    input,
                    row![
                        accent_button(
                            lang.t("hub.archive.install"),
                            can_install.then_some(Message::InstallArchive)
                        ),
                        ghost_button(lang.t("common.cancel"), Some(Message::CancelArchive), None),
                    ]
                    .spacing(spacing::SM),
                ]
                .spacing(spacing::SM),
            );
        } else if self.archive_busy {
            content = content.push(ghost_button(lang.t("hub.main.working"), None, Some(self.spin)));
        } else {
            content = content.push(accent_button(lang.t("hub.archive.choose"), Some(Message::PickArchive)));
        }

        let checkable = self
            .archive_apps
            .iter()
            .flatten()
            .any(|a| a.manifest.as_ref().is_some_and(archive::Manifest::checkable));
        if checkable {
            content = content.push(if self.updates_checking {
                ghost_button(lang.t("hub.archive.checking"), None, Some(self.spin))
            } else {
                ghost_button(
                    lang.t("hub.archive.check_updates"),
                    idle.then_some(Message::CheckAppUpdates),
                    None,
                )
            });
        }

        match &self.archive_apps {
            Some(list) if list.is_empty() => content = content.push(caption(lang.t("hub.archive.none"))),
            Some(list) => {
                for app in list {
                    let remove = ghost_button(
                        lang.t("hub.archive.remove"),
                        idle.then(|| Message::RemoveArchiveApp(app.slug.clone())),
                        None,
                    );
                    let version = app.manifest.as_ref().map(|m| m.version.as_str()).filter(|v| !v.is_empty());
                    let detail = match version {
                        Some(v) => format!("{v} · ~/.local/bin/{}", app.slug),
                        None => format!("~/.local/bin/{}", app.slug),
                    };
                    let mut actions = row![].spacing(spacing::SM).align_y(Alignment::Center);
                    if let Some(update) = self.updates.get(&app.slug) {
                        actions = actions.push(status_badge(BadgeKind::Warn, update.version.as_str())).push(
                            accent_button(
                                lang.t("hub.archive.update"),
                                idle.then(|| Message::UpdateApp(app.slug.clone())),
                            ),
                        );
                    }
                    content = content.push(
                        container(
                            row![
                                column![body(app.name.as_str()), caption(detail)].spacing(2),
                                space::horizontal(),
                                actions.push(remove)
                            ]
                            .spacing(spacing::MD)
                            .align_y(Alignment::Center),
                        )
                        .width(Length::Fill)
                        .padding([10, 14])
                        .style(theme::panel),
                    );
                }
            }
            None => {}
        }
        if let Some(err) = &self.archive_error {
            content = content.push(caption(err.as_str()).color(theme::DANGER));
        }
        glass_card_with(lang.t("hub.archive.title"), Some(badge), content)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use iced::Size;

    use super::*;
    use crate::test_support::{assert_shows, click};

    const SIZE: Size = Size::new(900.0, 3000.0);

    fn installed() -> archive::Installed {
        archive::Installed { slug: "cool-app".into(), name: "Cool App".into(), manifest: None }
    }

    fn app() -> App {
        let (mut app, _) = App::new();
        app.tab = super::super::Tab::Apps;
        app.archive_apps = Some(vec![installed()]);
        app
    }

    #[test]
    fn card_lists_apps_and_offers_the_picker() {
        let app = app();
        assert_shows(app.view(), SIZE, "Cool App");
        assert_shows(app.view(), SIZE, app.lang.t("hub.archive.remove"));
        let messages = click(app.view(), SIZE, app.lang.t("hub.archive.choose"));
        assert!(matches!(messages.as_slice(), [Message::PickArchive]));
        let messages = click(app.view(), SIZE, app.lang.t("hub.archive.remove"));
        assert!(matches!(messages.as_slice(), [Message::RemoveArchiveApp(s)] if s == "cool-app"));
    }

    #[test]
    fn picking_proposes_a_name_to_edit() {
        let mut app = app();
        let _ = app.update(Message::ArchivePicked(Some(PathBuf::from("/x/My-App-2.0.tar.zst"))));
        assert_eq!(app.archive_pending.as_ref().map(|(_, n)| n.as_str()), Some("My-App-2.0"));
        let _ = app.update(Message::ArchiveNameChanged("My App".into()));
        assert_eq!(app.archive_pending.as_ref().map(|(_, n)| n.as_str()), Some("My App"));
        assert_shows(app.view(), SIZE, app.lang.t("hub.archive.install"));
        let _ = app.update(Message::CancelArchive);
        assert!(app.archive_pending.is_none());
    }

    #[test]
    fn picking_an_appimage_proposes_a_clean_name() {
        let mut app = app();
        let path = PathBuf::from("/x/Cool-App-2.0-x86_64.AppImage");
        let _ = app.update(Message::ArchivePicked(Some(path)));
        assert_eq!(app.archive_pending.as_ref().map(|(_, n)| n.as_str()), Some("Cool-App"));
    }

    #[test]
    fn unsupported_file_is_rejected() {
        let mut app = app();
        let _ = app.update(Message::ArchivePicked(Some(PathBuf::from("/x/app.zip"))));
        assert!(app.archive_pending.is_none());
        assert_eq!(app.archive_error.as_deref(), Some(app.lang.t("hub.archive.bad_archive")));
    }

    #[test]
    fn install_marks_the_card_busy() {
        let mut app = app();
        let _ = app.update(Message::ArchivePicked(Some(PathBuf::from("/x/a.tar.gz"))));
        let _ = app.update(Message::InstallArchive);
        assert!(app.archive_busy && app.archive_pending.is_none());
        let _ = app.update(Message::ArchiveDone { removed: false, result: Ok(Some(installed())) });
        assert!(!app.archive_busy);
        assert!(app.notice.is_some());
    }
}
