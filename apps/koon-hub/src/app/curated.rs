//! The "Kōon Seçkisi" tab: Kōon's own apps. Version and Linux package come
//! straight from each repository's latest GitHub release; one click installs.

use iced::widget::{column, container, row, space};
use iced::{Alignment, Element, Length};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption};
use koon_ui::{BadgeKind, accent_button, ghost_button, glass_card_with, status_badge};

use super::{App, Message};
use crate::github;

impl App {
    pub(super) fn curated_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let idle = !self.archive_busy;
        let badge = if self.curated_loading {
            status_badge(BadgeKind::Idle, "…")
        } else {
            status_badge(
                BadgeKind::Ok,
                lang.tf("hub.curated.badge_count", &[("count", &github::CURATED.len().to_string())]),
            )
        };

        let mut content = column![caption(lang.t("hub.curated.hint"))].spacing(spacing::SM);
        for (index, &(name, repo)) in github::CURATED.iter().enumerate() {
            let installed = self
                .archive_apps
                .iter()
                .flatten()
                .find(|a| a.manifest.as_ref().is_some_and(|m| m.repo == repo));
            let release = self.curated.as_ref().and_then(|c| c.get(index));
            let (status, action): (Element<'_, Message>, Element<'_, Message>) = match (installed, release) {
                (Some(app), _) => {
                    let version = app.manifest.as_ref().map_or("", |m| m.version.as_str());
                    let action = match self.updates.get(&app.slug) {
                        Some(update) => row![
                            status_badge(BadgeKind::Warn, update.version.as_str()),
                            accent_button(
                                lang.t("hub.archive.update"),
                                idle.then(|| Message::UpdateApp(app.slug.clone()))
                            ),
                        ]
                        .spacing(spacing::SM)
                        .align_y(Alignment::Center)
                        .into(),
                        None => status_badge(BadgeKind::Ok, lang.t("hub.curated.installed")),
                    };
                    (
                        caption(lang.tf("hub.curated.installed_version", &[("version", version)])).into(),
                        action,
                    )
                }
                (None, Some(Ok(release))) => {
                    let ready = github::pick_for_host(release, "").is_some();
                    let status = if ready {
                        caption(release.tag.as_str())
                    } else {
                        caption(lang.t("hub.archive.no_asset")).color(theme::DANGER)
                    };
                    let action = accent_button(
                        lang.t("hub.archive.install"),
                        (idle && ready).then_some(Message::InstallCurated(index)),
                    );
                    (status.into(), action.into())
                }
                (None, Some(Err(_))) => (
                    caption(lang.t("hub.curated.unavailable")).color(theme::DANGER).into(),
                    ghost_button(lang.t("hub.curated.retry"), Some(Message::RefreshCurated), None).into(),
                ),
                (None, None) => (caption("…").into(), space::horizontal().into()),
            };
            content = content.push(
                container(
                    row![
                        column![body(name), caption(format!("github.com/{repo}")), status].spacing(2),
                        space::horizontal(),
                        action
                    ]
                    .spacing(spacing::MD)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([10, 14])
                .style(theme::panel),
            );
        }
        if self.archive_busy {
            content = content.push(ghost_button(lang.t("hub.main.working"), None, Some(self.spin)));
        } else {
            content = content.push(ghost_button(
                lang.t("hub.curated.refresh"),
                (!self.curated_loading).then_some(Message::RefreshCurated),
                None,
            ));
        }
        if let Some(err) = &self.archive_error {
            content = content.push(caption(err.as_str()).color(theme::DANGER));
        }
        glass_card_with(lang.t("hub.curated.title"), Some(badge), content)
    }
}

#[cfg(test)]
mod tests {
    use iced::Size;

    use super::*;
    use crate::test_support::{assert_shows, click};

    const SIZE: Size = Size::new(900.0, 1200.0);

    fn release() -> Result<github::Release, String> {
        Ok(github::Release {
            tag: "v0.2.0".into(),
            assets: vec![github::Asset {
                name: "Tool-0.2.0-x86_64.AppImage".into(),
                url: "https://github.com/o/r/releases/download/v0.2.0/Tool-0.2.0-x86_64.AppImage".into(),
                size: 1,
            }],
        })
    }

    fn app() -> App {
        let (mut app, _) = App::new();
        app.tab = super::super::Tab::Curated;
        app
    }

    #[test]
    fn lists_the_curated_apps_with_their_release() {
        let mut app = app();
        let _ = app.update(Message::CuratedLoaded(vec![release(), Err("no_release".into())]));
        assert_shows(app.view(), SIZE, "Nocturne");
        assert_shows(app.view(), SIZE, "Neiro");
        let messages = click(app.view(), SIZE, app.lang.t("hub.archive.install"));
        // Only the app with a release can be installed (and only on x86_64 hosts).
        if std::env::consts::ARCH == "x86_64" {
            assert!(matches!(messages.as_slice(), [Message::InstallCurated(0)]));
        }
        assert_shows(app.view(), SIZE, app.lang.t("hub.curated.retry"));
    }

    #[test]
    fn installed_app_with_a_newer_release_gets_an_update_button() {
        let mut app = app();
        let manifest = crate::archive::Manifest {
            slug: "nocturne".into(),
            name: "Nocturne".into(),
            version: "v0.1.0".into(),
            source_type: "github".into(),
            repo: "egehansimarikk/Nocturne".into(),
            asset_pattern: String::new(),
            installed_at: 0,
        };
        app.archive_apps = Some(vec![crate::archive::Installed {
            slug: "nocturne".into(),
            name: "Nocturne".into(),
            manifest: Some(manifest),
        }]);
        let _ = app.update(Message::CuratedLoaded(vec![release(), release()]));
        if std::env::consts::ARCH == "x86_64" {
            assert!(app.updates.contains_key("nocturne"));
            let messages = click(app.view(), SIZE, app.lang.t("hub.archive.update"));
            assert!(matches!(messages.as_slice(), [Message::UpdateApp(s)] if s == "nocturne"));
        }
    }
}
