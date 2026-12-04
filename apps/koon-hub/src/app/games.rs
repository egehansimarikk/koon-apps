//! The "Game Launchers" card of the Apps & Gaming tab: one card per launcher,
//! with its disk usage and a one-click Flatpak install or uninstall.

use iced::widget::{column, container, row, space};
use iced::{Alignment, Element, Length};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption};
use koon_ui::{BadgeKind, accent_button, ghost_button, glass_card_with, status_badge};

use super::{App, Confirm, Job, JobKind, LogTarget, Message};
use crate::launchers::{Launcher, Status, format_size};

/// Height of a card's button row, with or without a button.
const ACTION_HEIGHT: f32 = 36.0;

impl App {
    pub(super) fn launchers_card(&self) -> Element<'_, Message> {
        let lang = self.lang;
        let title = lang.t("hub.launchers.title");
        let statuses = match &self.launchers {
            None => {
                return glass_card_with(
                    title,
                    Some(status_badge(BadgeKind::Idle, lang.t("hub.main.detecting"))),
                    caption(lang.t("hub.main.detecting_components")),
                );
            }
            Some(Err(err)) => {
                let content = column![
                    caption(err.as_str()).color(theme::DANGER),
                    ghost_button(lang.t("hub.main.refresh"), Some(Message::RefreshLaunchers), None),
                ]
                .spacing(spacing::SM);
                return glass_card_with(
                    title,
                    Some(status_badge(BadgeKind::Err, lang.t("hub.maintenance.error"))),
                    content,
                );
            }
            Some(Ok(statuses)) => statuses,
        };

        let used: u64 = statuses
            .iter()
            .map(|s| s.app_bytes)
            .chain(self.launcher_data.iter().flatten().flatten().copied())
            .fold(0, u64::saturating_add);
        let badge = if !self.tools.flatpak {
            status_badge(BadgeKind::Idle, lang.t("hub.main.flatpak_not_found"))
        } else {
            let size = format_size(used, lang);
            status_badge(BadgeKind::Info, lang.tf("hub.launchers.total", &[("size", &size)]))
        };

        let mut content = column![caption(lang.t("hub.launchers.intro"))].spacing(spacing::SM);
        for pair in Launcher::ALL.chunks(2) {
            let cards = pair.iter().map(|l| self.launcher_item(*l, &statuses[l.index()]));
            content = content.push(row(cards).spacing(spacing::SM));
        }
        content = content
            .push(row![
                ghost_button(
                    lang.t("hub.main.refresh"),
                    self.job.is_none().then_some(Message::RefreshLaunchers),
                    None
                ),
                space::horizontal(),
            ])
            .push(self.log_view(&self.launcher_log, self.launcher_log_open, LogTarget::Launchers));
        glass_card_with(title, Some(badge), content)
    }

    fn launcher_item<'a>(&'a self, launcher: Launcher, status: &'a Status) -> Element<'a, Message> {
        let lang = self.lang;
        let flatpak = !status.installations.is_empty();
        let badge = if flatpak {
            status_badge(BadgeKind::Ok, lang.t("hub.main.installed"))
        } else if status.native {
            status_badge(BadgeKind::Ok, lang.t("hub.launchers.system_package"))
        } else {
            status_badge(BadgeKind::Idle, lang.t("hub.main.not_installed"))
        };

        // `None` while measuring, or if it could not be measured.
        let data = self.launcher_data.and_then(|sizes| sizes[launcher.index()]);
        let data_line =
            |bytes: u64| lang.tf("hub.launchers.data_size", &[("size", &format_size(bytes, lang))]);
        let storage = if flatpak {
            let size = format_size(status.app_bytes, lang);
            let app = lang.tf("hub.launchers.app_size", &[("size", &size)]);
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

        let idle = self.job.is_none();
        let busy = |label: &'static str| -> Element<'_, Message> {
            ghost_button(lang.t(label), None, Some(self.spin)).into()
        };
        let button: Option<Element<'_, Message>> = match &self.job {
            Some(Job { kind: JobKind::InstallLauncher(l), .. }) if *l == launcher => {
                Some(busy("hub.main.installing"))
            }
            Some(Job { kind: JobKind::UninstallLauncher(l), .. }) if *l == launcher => {
                Some(busy("hub.launchers.uninstalling"))
            }
            _ if !self.tools.flatpak => None,
            _ if flatpak => Some(
                ghost_button(
                    lang.t("hub.launchers.uninstall"),
                    idle.then_some(Message::Ask(Confirm::UninstallLauncher(launcher))),
                    None,
                )
                .into(),
            ),
            _ if status.native => None,
            _ => Some(
                accent_button(
                    lang.t("hub.main.install"),
                    idle.then_some(Message::Start(JobKind::InstallLauncher(launcher))),
                )
                .into(),
            ),
        };

        // The empty line and row keep neighbouring cards the same height.
        let storage = if storage.is_empty() { " ".to_owned() } else { storage };
        let mut actions = row![space::horizontal()].align_y(Alignment::Center).height(ACTION_HEIGHT);
        if let Some(button) = button {
            actions = actions.push(button);
        }
        let item = column![
            // The name wraps before the badge does.
            row![body(launcher.label()).width(Length::Fill), badge]
                .spacing(spacing::SM)
                .align_y(Alignment::Center),
            caption(lang.t(launcher.description())),
            caption(storage),
            actions,
        ]
        .spacing(spacing::XS);

        container(item).padding([10, 14]).width(Length::Fill).style(theme::panel).into()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Tab;
    use super::*;
    use crate::backend::{CmdEvent, Tools};
    use crate::launchers::Statuses;
    use crate::test_support::{assert_shows, click, snapshot};
    use iced::Size;
    use koon_i18n::Lang;

    const SIZE: Size = Size::new(960.0, 1500.0);

    fn statuses() -> Statuses {
        let mut statuses = Statuses::default();
        statuses[Launcher::Steam.index()] =
            Status { installations: vec!["system".into()], app_bytes: 4_000_000, native: false };
        statuses[Launcher::Lutris.index()] = Status { native: true, ..Status::default() };
        statuses
    }

    fn app() -> App {
        let (mut app, _) = App::new();
        app.tools = Tools { flatpak: true, ..Tools::default() };
        app.lang = Lang::En;
        app.checking = false;
        app.tab = Tab::Apps;
        let _ = app.update(Message::LaunchersLoaded(Ok(statuses())));
        let _ =
            app.update(Message::LauncherDataLoaded([Some(2_500_000_000), Some(7_000_000), Some(0), None]));
        app
    }

    fn running(app: &App) -> Option<JobKind> {
        app.job.as_ref().map(|j| j.kind.clone())
    }

    #[test]
    fn cards_show_state_and_storage() {
        let app = app();
        for label in [
            "Game Launchers",
            "Heroic Games Launcher",
            "ProtonUp-Qt",
            "System package",
            "App: 4 MB · Data: 2.5 GB",
            "Data kept in ~/.var/app: 7 MB",
            "2.5 GB on disk",
        ] {
            assert_shows(app.view(), SIZE, label);
        }
        snapshot(app.view(), SIZE, &app.theme(), "hub-launchers");
    }

    #[test]
    fn install_is_one_click() {
        let mut app = app();
        // The first "Install" is Heroic's: Steam is installed.
        for message in click(app.view(), SIZE, "Install") {
            let _ = app.update(message);
        }
        assert_eq!(running(&app), Some(JobKind::InstallLauncher(Launcher::Heroic)));
        assert!(app.job.as_ref().unwrap().spec.display().ends_with("flathub com.heroicgameslauncher.hgl"));
    }

    #[test]
    fn uninstall_asks_first_and_targets_the_installation() {
        let mut app = app();
        for message in click(app.view(), SIZE, "Uninstall") {
            let _ = app.update(message);
        }
        assert_eq!(app.confirm, Some(Confirm::UninstallLauncher(Launcher::Steam)));
        assert_eq!(running(&app), None);
        assert_shows(app.view(), SIZE, "Uninstall Steam?");
        snapshot(app.view(), Size::new(960.0, 700.0), &app.theme(), "hub-uninstall-confirm");

        let _ = app.update(Message::Confirmed);
        assert_eq!(running(&app), Some(JobKind::UninstallLauncher(Launcher::Steam)));
        assert_eq!(
            app.job.as_ref().unwrap().spec.display(),
            "flatpak uninstall -y --noninteractive --system com.valvesoftware.Steam"
        );
        let id = app.job.as_ref().unwrap().id;
        let _ = app.update(Message::Job((id, CmdEvent::Exited(0))));
        assert_eq!(running(&app), None);
    }

    #[test]
    fn nothing_to_uninstall_without_an_installation() {
        let mut app = app();
        let _ = app.update(Message::Start(JobKind::UninstallLauncher(Launcher::Heroic)));
        assert_eq!(running(&app), None);
        app.tools.flatpak = false;
        let _ = app.update(Message::Start(JobKind::InstallLauncher(Launcher::Heroic)));
        assert_eq!(running(&app), None);
    }

    #[test]
    fn cards_render_in_every_language() {
        for lang in Lang::ALL {
            let mut app = app();
            app.lang = lang;
            assert_shows(app.view(), SIZE, "Lutris");
            let name = format!("hub-launchers-{}", lang.code());
            snapshot(app.view(), Size::new(720.0, 1500.0), &app.theme(), &name);
        }
    }
}
