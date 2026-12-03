//! koon-capture GUI: screenshot buttons and replay-buffer control.
//!
//! The replay buffer itself lives in `koon-capture --daemon`; this window is a
//! client of `org.koon.Capture` and starts the daemon on demand.

use std::path::PathBuf;
use std::time::Duration;

use iced::widget::{column, container, row, scrollable, space};
use iced::{Alignment, Element, Length, Subscription, Task, Theme, window};
use koon_ipc::{CaptureRequest, ReplayStatus};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{caption, mono, title};
use koon_ui::{
    BadgeKind, LogBuffer, LogStream, accent_button, banner, ghost_button, glass_card_with, log_viewer,
    segmented, status_badge, toggle_row,
};

use crate::cli::{DEFAULT_REPLAY_SECONDS, REPLAY_LENGTHS, ShotKind};
use crate::replay::{self, Backend, clips_dir};
use crate::shot::{self, Compositor, Shot, ShotError, Tools, screenshot_dir};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const SPINNER_INTERVAL: Duration = Duration::from_millis(90);
/// Time for the minimised window to disappear before capturing.
const HIDE_DELAY: Duration = Duration::from_millis(450);

#[derive(Debug, Clone)]
pub enum Message {
    /// The Kōon accent palette changed (koon-wall).
    Accent(koon_ui::ThemePalette),
    Shoot(ShotKind),
    Shot(Result<Shot, ShotError>),
    Poll,
    Status(Option<ReplayStatus>),
    SetSeconds(u32),
    ToggleReplay(bool),
    SaveReplay,
    ReplayDone(&'static str, Result<(), String>),
    ToggleLog,
    ClearLog,
    DismissNotice,
    Spin,
}

pub struct App {
    accent: koon_ui::Accent,
    tools: Tools,
    compositor: Compositor,
    backend: Option<Backend>,
    shooting: Option<ShotKind>,
    last_shot: Option<PathBuf>,
    /// `None` = daemon not running.
    replay: Option<ReplayStatus>,
    seconds: u32,
    replay_busy: Option<&'static str>,
    log: LogBuffer,
    log_open: bool,
    notice: Option<(BadgeKind, String)>,
    spin: usize,
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        let app = Self {
            accent: koon_ui::Accent::load(),
            tools: Tools::detect(),
            compositor: Compositor::detect(),
            backend: Backend::detect(),
            shooting: None,
            last_shot: None,
            replay: None,
            seconds: DEFAULT_REPLAY_SECONDS,
            replay_busy: None,
            log: LogBuffer::default(),
            log_open: false,
            notice: None,
            spin: 0,
        };
        (app, Task::perform(replay::status(), Message::Status))
    }

    pub fn theme(&self) -> Theme {
        self.accent.theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![iced::time::every(POLL_INTERVAL).map(|_| Message::Poll)];
        if self.shooting.is_some() || self.replay_busy.is_some() {
            subs.push(iced::time::every(SPINNER_INTERVAL).map(|_| Message::Spin));
        }
        subs.push(koon_ui::accent_subscription().map(Message::Accent));
        Subscription::batch(subs)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Accent(palette) => {
                self.accent.apply(palette);
                Task::none()
            }
            Message::Shoot(kind) => {
                if self.shooting.is_some() {
                    return Task::none();
                }
                self.shooting = Some(kind);
                let (tools, compositor) = (self.tools, self.compositor);
                // Get our own window out of the picture first.
                window::latest().and_then(|id| window::minimize(id, true)).chain(Task::perform(
                    async move {
                        tokio::time::sleep(HIDE_DELAY).await;
                        shot::take(kind, true, tools, compositor).await
                    },
                    Message::Shot,
                ))
            }
            Message::Shot(result) => {
                self.shooting = None;
                match result {
                    Ok(shot) => {
                        let path = shot.path.display().to_string();
                        self.log.push(LogStream::Stdout, format!("Saved {path}"));
                        let msg = match &shot.clipboard_error {
                            None if shot.copied => format!("Saved and copied to clipboard: {path}"),
                            None => format!("Saved {path}"),
                            Some(err) => {
                                self.log.push(LogStream::Stderr, format!("Clipboard: {err}"));
                                format!("Saved {path} (clipboard unavailable: {err})")
                            }
                        };
                        self.notice = Some((BadgeKind::Ok, msg));
                        self.last_shot = Some(shot.path);
                    }
                    Err(ShotError::Cancelled) => self.log.info("Selection cancelled"),
                    Err(err) => {
                        self.log.push(LogStream::Stderr, err.to_string());
                        self.notice = Some((BadgeKind::Err, format!("Screenshot failed: {err}")));
                    }
                }
                window::latest().and_then(|id| window::minimize(id, false))
            }
            Message::Poll => Task::perform(replay::status(), Message::Status),
            Message::Status(status) => {
                if let Some(s) = &status {
                    if let Some(old) = &self.replay
                        && !s.last_clip.is_empty()
                        && s.last_clip != old.last_clip
                    {
                        self.log.push(LogStream::Stdout, format!("Replay saved to {}", s.last_clip));
                        self.notice = Some((BadgeKind::Ok, format!("Replay saved: {}", s.last_clip)));
                    }
                    if s.active && self.replay_busy.is_none() {
                        self.seconds = s.seconds;
                    }
                }
                self.replay = status;
                Task::none()
            }
            Message::SetSeconds(s) => {
                self.seconds = s;
                // Restart a running buffer with the new length.
                if self.replay.as_ref().is_some_and(|r| r.active) {
                    return self.update(Message::ToggleReplay(true));
                }
                Task::none()
            }
            Message::ToggleReplay(on) => {
                if self.replay_busy.is_some() {
                    return Task::none();
                }
                let seconds = self.seconds;
                if on {
                    self.replay_busy = Some("Starting");
                    self.log.info(format!("Starting {seconds} s replay buffer"));
                    Task::perform(async move { replay::ensure_started(seconds).await.map(drop) }, |r| {
                        Message::ReplayDone("start", r)
                    })
                } else {
                    self.replay_busy = Some("Stopping");
                    Task::perform(replay::control(CaptureRequest::StopReplay), |r| {
                        Message::ReplayDone("stop", r)
                    })
                }
            }
            Message::SaveReplay => {
                if self.replay_busy.is_some() {
                    return Task::none();
                }
                self.replay_busy = Some("Saving");
                self.log.info("Saving replay…");
                Task::perform(replay::control(CaptureRequest::SaveReplay), |r| Message::ReplayDone("save", r))
            }
            Message::ReplayDone(what, result) => {
                self.replay_busy = None;
                if let Err(err) = result {
                    self.log.push(LogStream::Stderr, &err);
                    self.notice = Some((BadgeKind::Err, format!("Couldn't {what} the replay buffer: {err}")));
                }
                Task::perform(replay::status(), Message::Status)
            }
            Message::ToggleLog => {
                self.log_open = !self.log_open;
                Task::none()
            }
            Message::ClearLog => {
                self.log.clear();
                Task::none()
            }
            Message::DismissNotice => {
                self.notice = None;
                Task::none()
            }
            Message::Spin => {
                self.spin = self.spin.wrapping_add(1);
                Task::none()
            }
        }
    }

    // -----------------------------------------------------------------------
    // View
    // -----------------------------------------------------------------------

    pub fn view(&self) -> Element<'_, Message> {
        let daemon_badge = match &self.replay {
            Some(r) if r.active => status_badge(BadgeKind::Ok, "Replay running"),
            Some(_) => status_badge(BadgeKind::Info, "Daemon idle"),
            None => status_badge(BadgeKind::Idle, "Daemon off"),
        };
        let header = row![
            column![title("Capture"), caption("Screenshots and instant replay")].spacing(2),
            space::horizontal(),
            daemon_badge,
        ]
        .align_y(Alignment::Center);

        let mut page = column![header].spacing(spacing::LG);
        if let Some((kind, msg)) = &self.notice {
            page = page.push(banner(*kind, msg.as_str(), Some(Message::DismissNotice)));
        }
        page = page.push(row![self.screenshot_card(), self.replay_card()].spacing(spacing::LG)).push(
            glass_card_with(
                "Activity",
                None::<Element<'_, Message>>,
                log_viewer(&self.log, self.log_open, Message::ToggleLog, Some(Message::ClearLog)),
            ),
        );

        scrollable(container(page).padding(spacing::XL).width(Length::Fill))
            .style(theme::scrollbar)
            .height(Length::Fill)
            .into()
    }

    fn tool_badges(&self) -> Element<'_, Message> {
        let mut badges = row![].spacing(spacing::SM);
        for (present, name) in
            [(self.tools.grim, "grim"), (self.tools.slurp, "slurp"), (self.tools.wl_copy, "wl-copy")]
        {
            badges = badges.push(if present {
                status_badge(BadgeKind::Ok, name)
            } else {
                status_badge(BadgeKind::Warn, format!("{name} missing"))
            });
        }
        if !self.compositor.supports_window() {
            badges = badges.push(status_badge(BadgeKind::Idle, "Active window unsupported"));
        }
        badges.into()
    }

    fn screenshot_card(&self) -> Element<'_, Message> {
        let mut buttons = row![].spacing(spacing::SM);
        for kind in ShotKind::ALL {
            let missing = self.tools.missing_for(kind, self.compositor);
            let unsupported = kind == ShotKind::Window && !self.compositor.supports_window();
            let enabled = self.shooting.is_none() && missing.is_none() && !unsupported;
            let button: Element<'_, Message> = if self.shooting == Some(kind) {
                ghost_button(kind.label(), None, Some(self.spin)).into()
            } else {
                accent_button(kind.label(), enabled.then_some(Message::Shoot(kind))).into()
            };
            buttons = buttons.push(button);
        }

        let mut content = column![
            self.tool_badges(),
            buttons,
            caption(format!("Saved to {} and copied to the clipboard.", screenshot_dir().display())),
        ]
        .spacing(spacing::MD);
        if let Some(path) = &self.last_shot {
            content =
                content.push(row![caption("Last:"), mono(path.display().to_string())].spacing(spacing::SM));
        }
        content = content.push(caption("Hotkeys: koon-capture --region | --fullscreen | --window"));
        glass_card_with("Screenshot", None::<Element<'_, Message>>, content)
    }

    fn replay_card(&self) -> Element<'_, Message> {
        let backend_badge = match self.backend {
            Some(b) => status_badge(BadgeKind::Ok, b.name()),
            None => status_badge(BadgeKind::Warn, "No recorder"),
        };
        let active = self.replay.as_ref().is_some_and(|r| r.active);
        let busy = self.replay_busy.is_some();
        let can_control = self.backend.is_some() && !busy;

        let lengths: Vec<(u32, &str)> = REPLAY_LENGTHS
            .iter()
            .map(|&s| {
                (
                    s,
                    if s == 15 {
                        "15 s"
                    } else if s == 30 {
                        "30 s"
                    } else {
                        "60 s"
                    },
                )
            })
            .collect();

        let description = match self.backend {
            Some(Backend::GpuScreenRecorder) => "60 FPS, hardware encoding (NVENC / VAAPI)",
            Some(Backend::WfRecorder) => "60 FPS via wf-recorder segments (best effort)",
            None => "Install gpu-screen-recorder to enable instant replay",
        };
        let toggle = toggle_row(
            "Replay buffer",
            description,
            [],
            active,
            can_control.then_some(Message::ToggleReplay),
        );

        let save: Element<'_, Message> = match self.replay_busy {
            Some(label) => ghost_button(label, None, Some(self.spin)).into(),
            None => accent_button("Save Replay", (active).then_some(Message::SaveReplay)).into(),
        };
        let mut content = column![
            toggle,
            segmented(&lengths, Some(self.seconds), can_control, Message::SetSeconds),
            row![caption(format!("Clips go to {}", clips_dir().display())), space::horizontal(), save]
                .align_y(Alignment::Center),
        ]
        .spacing(spacing::MD);
        if let Some(r) = &self.replay
            && !r.last_clip.is_empty()
        {
            content =
                content.push(row![caption("Last clip:"), mono(r.last_clip.as_str())].spacing(spacing::SM));
        }
        content = content.push(caption("Hotkey: koon-capture --save-replay"));
        glass_card_with("Instant Replay", Some(backend_badge), content)
    }
}
