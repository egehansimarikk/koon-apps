//! The Super+V popup: searchable clipboard history plus a Quick Notes pad.
//!
//! The popup always owns `org.koon.Clip.Popup` (so the daemon can close or
//! focus it). Without a daemon it also takes `org.koon.Clip` and records the
//! clipboard itself while open.

use std::time::{Duration, Instant, SystemTime};

use iced::keyboard::{self, key::Named};
use iced::widget::{button, column, container, image, row, scrollable, space, text, text_editor, text_input};
use iced::{Alignment, ContentFit, Element, Event, Length, Subscription, Task, Theme, event, window};
use koon_ipc::{CLIP_BUS_NAME, CLIP_POPUP_BUS_NAME, ClipHandle, ClipRequest, ServiceEvent, ThemePalette};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{caption, title};
use koon_ui::{Accent, BadgeKind, banner, ghost_button, segmented, status_badge, toggle_row};

use crate::recorder::{self, RecordEvent};
use crate::store::{Content, Entry, Filter, History, Settings, Store, now_unix};
use crate::watcher;

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const NOTES_DEBOUNCE: Duration = Duration::from_millis(750);
const PREVIEW_CHARS: usize = 140;
const SEARCH_ID: &str = "koon-clip-search";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    History,
    Notes,
}

#[derive(Debug, Clone)]
pub enum Message {
    Accent(ThemePalette),
    Tab(Tab),
    Query(String),
    Filter(Filter),
    Move(i32),
    Activate,
    Copy(u64),
    Copied(u64, Result<(), String>),
    Pin(u64, bool),
    Delete(u64),
    Clear,
    CloseAfterCopy(bool),
    Poll,
    Notes(text_editor::Action),
    FlushNotes,
    /// Requests to the popup's own name (`org.koon.Clip.Popup`).
    Popup(ServiceEvent<ClipHandle, ClipRequest>),
    /// `org.koon.Clip`, owned only when no daemon is running.
    Primary(ServiceEvent<ClipHandle, ClipRequest>),
    Record(RecordEvent),
    DismissNotice,
    Close,
}

pub struct App {
    accent: Accent,
    store: Store,
    history: History,
    modified: Option<SystemTime>,
    tab: Tab,
    query: String,
    filter: Filter,
    selected: usize,
    settings: Settings,
    notes: text_editor::Content,
    notes_dirty: Option<Instant>,
    wl_clipboard: bool,
    /// We own `org.koon.Clip` (no daemon), so we record while open.
    primary: Option<ClipHandle>,
    _popup: Option<ClipHandle>,
    notice: Option<(BadgeKind, String)>,
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        let store = Store::open_default();
        let app = Self {
            accent: Accent::load(),
            history: store.load(),
            modified: store.modified(),
            tab: Tab::History,
            query: String::new(),
            filter: Filter::All,
            selected: 0,
            settings: store.load_settings(),
            notes: text_editor::Content::with_text(&store.load_notes()),
            notes_dirty: None,
            wl_clipboard: watcher::available(),
            primary: None,
            _popup: None,
            notice: None,
            store,
        };
        let entries = app.history.len() as u32;
        let tasks = Task::batch([
            iced::widget::operation::focus(SEARCH_ID),
            Task::run(ClipHandle::serve_stream(CLIP_POPUP_BUS_NAME, entries), Message::Popup),
            Task::run(ClipHandle::serve_stream(CLIP_BUS_NAME, entries), Message::Primary),
        ]);
        (app, tasks)
    }

    pub fn theme(&self) -> Theme {
        self.accent.theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            koon_ui::accent_subscription().map(Message::Accent),
            iced::time::every(POLL_INTERVAL).map(|_| Message::Poll),
            event::listen_with(key_message),
            window::close_requests().map(|_| Message::Close),
        ];
        if self.notes_dirty.is_some() {
            subs.push(iced::time::every(NOTES_DEBOUNCE / 3).map(|_| Message::FlushNotes));
        }
        Subscription::batch(subs)
    }

    fn visible(&self) -> Vec<&Entry> {
        self.history.search(&self.query, self.filter)
    }

    fn reload(&mut self) {
        self.history = self.store.load();
        self.modified = self.store.modified();
        self.selected = self.selected.min(self.visible().len().saturating_sub(1));
    }

    fn save_notes(&mut self) {
        if self.notes_dirty.take().is_some()
            && let Err(err) = self.store.save_notes(&self.notes.text())
        {
            self.notice = Some((BadgeKind::Err, format!("Saving notes failed: {err}")));
        }
    }

    fn store_result(&mut self, result: std::io::Result<impl Sized>) {
        if let Err(err) = result {
            self.notice = Some((BadgeKind::Err, format!("Updating history failed: {err}")));
        }
        self.reload();
    }

    fn close(&mut self) -> Task<Message> {
        self.save_notes();
        iced::exit()
    }

    fn handle_request(&mut self, request: ClipRequest) -> Task<Message> {
        match request {
            ClipRequest::Toggle | ClipRequest::Hide => self.close(),
            ClipRequest::Show => window::latest().and_then(window::gain_focus),
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Accent(palette) => {
                self.accent.apply(palette);
            }
            Message::Tab(tab) => {
                self.tab = tab;
                if tab == Tab::History {
                    return iced::widget::operation::focus(SEARCH_ID);
                }
            }
            Message::Query(query) => {
                self.query = query;
                self.selected = 0;
            }
            Message::Filter(filter) => {
                self.filter = filter;
                self.selected = 0;
            }
            Message::Move(delta) => {
                let len = self.visible().len();
                if self.tab == Tab::History && len > 0 {
                    self.selected =
                        (self.selected as i64 + i64::from(delta)).clamp(0, len as i64 - 1) as usize;
                }
            }
            Message::Activate => {
                if self.tab == Tab::History
                    && let Some(id) = self.visible().get(self.selected).map(|e| e.id)
                {
                    return self.update(Message::Copy(id));
                }
            }
            Message::Copy(id) => {
                let Some(entry) = self.history.get(id) else { return Task::none() };
                if !self.wl_clipboard {
                    self.notice = Some((BadgeKind::Err, "wl-copy is not installed".into()));
                    return Task::none();
                }
                let (store, content) = (self.store.clone(), entry.content.clone());
                return Task::perform(async move { watcher::copy(&store, &content).await }, move |r| {
                    Message::Copied(id, r)
                });
            }
            Message::Copied(id, result) => match result {
                Ok(()) => {
                    let touched = self.store.touch(id, now_unix());
                    self.store_result(touched);
                    if self.settings.close_after_copy {
                        return self.close();
                    }
                    self.selected = 0;
                    self.notice = Some((BadgeKind::Ok, "Copied to clipboard".into()));
                }
                Err(err) => self.notice = Some((BadgeKind::Err, format!("Copy failed: {err}"))),
            },
            Message::Pin(id, pinned) => {
                let result = self.store.set_pinned(id, pinned);
                self.store_result(result);
            }
            Message::Delete(id) => {
                let result = self.store.remove(id);
                self.store_result(result);
            }
            Message::Clear => {
                let result = self.store.clear(true);
                self.store_result(result);
            }
            Message::CloseAfterCopy(on) => {
                self.settings.close_after_copy = on;
                if let Err(err) = self.store.save_settings(self.settings) {
                    self.notice = Some((BadgeKind::Err, format!("Saving settings failed: {err}")));
                }
            }
            Message::Poll => {
                if self.store.modified() != self.modified {
                    self.reload();
                }
            }
            Message::Notes(action) => {
                let edit = action.is_edit();
                self.notes.perform(action);
                if edit {
                    self.notes_dirty = Some(Instant::now());
                }
            }
            Message::FlushNotes => {
                if self.notes_dirty.is_some_and(|t| t.elapsed() >= NOTES_DEBOUNCE) {
                    self.save_notes();
                }
            }
            Message::Popup(ServiceEvent::Ready(handle)) => self._popup = Some(handle),
            Message::Popup(ServiceEvent::Request(request)) => return self.handle_request(request),
            Message::Primary(ServiceEvent::Ready(handle)) => {
                if handle.is_active() && self.wl_clipboard {
                    // No daemon: record while the popup is open.
                    self.primary = Some(handle);
                    return Task::run(recorder::record(self.store.clone()), Message::Record);
                }
            }
            Message::Primary(ServiceEvent::Request(request)) => return self.handle_request(request),
            Message::Record(event) => match event {
                RecordEvent::Recorded { entries } => {
                    self.reload();
                    if let Some(handle) = self.primary.clone() {
                        return Task::future(async move { handle.publish_changed(entries as u32).await })
                            .discard();
                    }
                }
                RecordEvent::Polling(_) => {}
                RecordEvent::Error(err) => self.notice = Some((BadgeKind::Warn, format!("Clipboard: {err}"))),
            },
            Message::DismissNotice => self.notice = None,
            Message::Close => return self.close(),
        }
        Task::none()
    }

    pub fn view(&self) -> Element<'_, Message> {
        let header = row![
            title("Clipboard"),
            space::horizontal(),
            container(segmented(
                &[(Tab::History, "History"), (Tab::Notes, "Notes")],
                Some(self.tab),
                true,
                Message::Tab,
            ))
            .width(Length::Fixed(200.0)),
        ]
        .align_y(Alignment::Center);

        let mut page = column![header].spacing(spacing::MD);
        if !self.wl_clipboard {
            page = page.push(banner(
                BadgeKind::Warn,
                "wl-clipboard is not installed: history cannot be recorded or copied back.",
                None,
            ));
        }
        if let Some((kind, msg)) = &self.notice {
            page = page.push(banner(*kind, msg.as_str(), Some(Message::DismissNotice)));
        }
        let page = match self.tab {
            Tab::History => page.push(self.history_view()),
            Tab::Notes => page.push(self.notes_view()),
        };
        container(page).padding(spacing::LG).width(Length::Fill).height(Length::Fill).into()
    }

    fn history_view(&self) -> Element<'_, Message> {
        let search = text_input("Search clipboard…", &self.query)
            .id(SEARCH_ID)
            .on_input(Message::Query)
            .padding([8, 12])
            .style(theme::input);
        let filters =
            segmented(&Filter::ALL.map(|f| (f, f.label())), Some(self.filter), true, Message::Filter);

        let visible = self.visible();
        let list: Element<'_, Message> = if visible.is_empty() {
            let msg = if self.history.len() == 0 {
                "Nothing copied yet. Copy some text or an image and it shows up here."
            } else {
                "No matches."
            };
            container(caption(msg)).padding(spacing::XL).center_x(Length::Fill).into()
        } else {
            scrollable(
                column(visible.iter().enumerate().map(|(i, e)| self.entry_row(e, i == self.selected)))
                    .spacing(spacing::SM),
            )
            .style(theme::scrollbar)
            .height(Length::Fill)
            .into()
        };

        let footer = row![
            container(toggle_row(
                "Close after copy",
                "Esc closes · ↑↓ select · Enter copies",
                [],
                self.settings.close_after_copy,
                Some(Message::CloseAfterCopy),
            ))
            .width(Length::Fill),
            ghost_button("Clear", (self.history.len() > 0).then_some(Message::Clear), None),
        ]
        .spacing(spacing::MD)
        .align_y(Alignment::Center);

        column![search, filters, list, footer].spacing(spacing::MD).height(Length::Fill).into()
    }

    fn entry_row<'a>(&'a self, entry: &'a Entry, selected: bool) -> Element<'a, Message> {
        let mut badges = row![].spacing(spacing::XS);
        badges = match &entry.content {
            Content::Text { .. } => badges.push(status_badge(BadgeKind::Info, "Text")),
            Content::Image { .. } => badges.push(status_badge(BadgeKind::Ok, "Image")),
        };
        if entry.pinned {
            badges = badges.push(status_badge(BadgeKind::Warn, "Pinned"));
        }

        let body: Element<'a, Message> = match &entry.content {
            Content::Text { .. } => text(entry.preview(PREVIEW_CHARS)).size(13).into(),
            Content::Image { file, .. } => row![
                image(image::Handle::from_path(self.store.image_path(file)))
                    .height(Length::Fixed(56.0))
                    .content_fit(ContentFit::Contain),
                caption(entry.preview(PREVIEW_CHARS)),
            ]
            .spacing(spacing::SM)
            .align_y(Alignment::Center)
            .into(),
        };

        let icon = |glyph: &'a str, msg: Message| {
            button(text(glyph).size(14)).padding([2, 6]).style(theme::link_button).on_press(msg)
        };
        let actions = row![
            icon(if entry.pinned { "★" } else { "☆" }, Message::Pin(entry.id, !entry.pinned)),
            icon("✕", Message::Delete(entry.id)),
        ]
        .spacing(spacing::XS);

        let content = column![row![badges, space::horizontal(), actions].align_y(Alignment::Center), body,]
            .spacing(spacing::XS);

        button(content)
            .width(Length::Fill)
            .padding([8, 12])
            .on_press(Message::Copy(entry.id))
            .style(move |theme: &Theme, status| {
                let base = if selected { theme::selected_panel(theme) } else { theme::panel(theme) };
                let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: base.background,
                    text_color: theme::TEXT,
                    border: if hovered {
                        iced::Border { color: theme.palette().primary, ..base.border }
                    } else {
                        base.border
                    },
                    shadow: base.shadow,
                    snap: true,
                }
            })
            .into()
    }

    fn notes_view(&self) -> Element<'_, Message> {
        let status = if self.notes_dirty.is_some() { "Saving…" } else { "Saved" };
        column![
            text_editor(&self.notes)
                .placeholder("Quick notes — Markdown welcome…")
                .on_action(Message::Notes)
                .padding(spacing::MD)
                .height(Length::Fill)
                .style(theme::editor),
            row![
                caption(self.store.notes_path().display().to_string()),
                space::horizontal(),
                caption(status)
            ],
        ]
        .spacing(spacing::SM)
        .height(Length::Fill)
        .into()
    }
}

/// Global shortcuts: Esc closes, ↑/↓ select, Enter copies.
fn key_message(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) = event else { return None };
    match key.as_ref() {
        keyboard::Key::Named(Named::Escape) => Some(Message::Close),
        keyboard::Key::Named(Named::ArrowDown) => Some(Message::Move(1)),
        keyboard::Key::Named(Named::ArrowUp) => Some(Message::Move(-1)),
        keyboard::Key::Named(Named::Enter) => Some(Message::Activate),
        _ => None,
    }
}
