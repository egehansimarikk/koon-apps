//! koon-wall GUI: wallpaper gallery with a live accent-palette preview.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use futures::StreamExt;
use iced::widget::{button, column, container, image, row, scrollable, space, text};
use iced::{Alignment, Border, Color, ContentFit, Element, Length, Subscription, Task, Theme};
use koon_ipc::{ThemePalette, WallHandle};
use koon_ui::accent::parse_hex;
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{caption, mono, title};
use koon_ui::{Accent, BadgeKind, accent_button, banner, ghost_button, glass_card_with, status_badge};

use crate::config::{self, Applied};
use crate::gallery::{self, Wallpaper};
use crate::palette::{self, from_hex};
use crate::setter::Backend;

const TILE_WIDTH: f32 = 210.0;
const TILE_HEIGHT: f32 = 118.0;
const SIDEBAR_WIDTH: f32 = 320.0;
const SPINNER_INTERVAL: Duration = Duration::from_millis(90);

#[derive(Debug, Clone)]
pub enum Message {
    Accent(ThemePalette),
    IpcReady(WallHandle),
    Scanned(Vec<Wallpaper>),
    Thumb(PathBuf, Result<PathBuf, String>),
    Select(usize),
    Previewed(PathBuf, Result<ThemePalette, String>),
    Apply,
    Applied(Result<Applied, String>),
    Import,
    Imported(Result<Option<PathBuf>, String>),
    Rescan,
    Reset,
    ResetDone(Result<ThemePalette, String>),
    DismissNotice,
    Spin,
}

pub struct App {
    accent: Accent,
    ipc: WallHandle,
    backend: Option<Backend>,
    wallpapers: Vec<Wallpaper>,
    scanning: bool,
    thumbs: HashMap<PathBuf, PathBuf>,
    selected: Option<usize>,
    /// Select this wallpaper once the next scan lands (after an import).
    pending_select: Option<PathBuf>,
    preview: Option<(PathBuf, Result<ThemePalette, String>)>,
    busy: Option<&'static str>,
    notice: Option<(BadgeKind, String)>,
    spin: usize,
}

fn scan_task() -> Task<Message> {
    Task::perform(
        async {
            tokio::task::spawn_blocking(|| gallery::scan(&gallery::default_dirs())).await.unwrap_or_default()
        },
        Message::Scanned,
    )
}

fn thumbs_task(paths: Vec<PathBuf>) -> Task<Message> {
    let cache = gallery::thumb_cache();
    let stream = futures::stream::iter(paths).then(move |path| {
        let cache = cache.clone();
        async move {
            let p = path.clone();
            let result = tokio::task::spawn_blocking(move || gallery::ensure_thumbnail(&cache, &p))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            Message::Thumb(path, result)
        }
    });
    Task::run(stream, |m| m)
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        let accent = Accent::load();
        let initial = accent.palette().clone();
        let app = Self {
            accent,
            ipc: WallHandle::disabled(),
            backend: Backend::detect(),
            wallpapers: Vec::new(),
            scanning: true,
            thumbs: HashMap::new(),
            selected: None,
            pending_select: None,
            preview: None,
            busy: None,
            notice: None,
            spin: 0,
        };
        (app, Task::batch([scan_task(), Task::perform(WallHandle::serve(initial), Message::IpcReady)]))
    }

    pub fn theme(&self) -> Theme {
        self.accent.theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![koon_ui::accent_subscription().map(Message::Accent)];
        if self.busy.is_some() || self.scanning {
            subs.push(iced::time::every(SPINNER_INTERVAL).map(|_| Message::Spin));
        }
        Subscription::batch(subs)
    }

    fn current_wallpaper(&self) -> &str {
        &self.accent.palette().wallpaper
    }

    fn adopt(&mut self, palette: ThemePalette) -> Task<Message> {
        self.accent.apply(palette.clone());
        let ipc = self.ipc.clone();
        Task::future(async move { ipc.publish_palette(palette).await }).discard()
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Accent(palette) => {
                // Changes made by `koon-wall --set/--reset` while we own the
                // bus name: adopt and relay them.
                if palette != *self.accent.palette() {
                    return self.adopt(palette);
                }
            }
            Message::IpcReady(handle) => self.ipc = handle,
            Message::Scanned(wallpapers) => {
                self.scanning = false;
                let selected_path = self
                    .pending_select
                    .take()
                    .or_else(|| self.selected.and_then(|i| self.wallpapers.get(i)).map(|w| w.path.clone()));
                self.wallpapers = wallpapers;
                self.selected = selected_path
                    .or_else(|| Some(PathBuf::from(self.current_wallpaper())))
                    .and_then(|p| self.wallpapers.iter().position(|w| w.path == p));
                let missing: Vec<PathBuf> = self
                    .wallpapers
                    .iter()
                    .map(|w| w.path.clone())
                    .filter(|p| !self.thumbs.contains_key(p))
                    .collect();
                let mut tasks = vec![thumbs_task(missing)];
                if let Some(i) = self.selected {
                    tasks.push(self.update(Message::Select(i)));
                }
                return Task::batch(tasks);
            }
            Message::Thumb(path, result) => match result {
                Ok(thumb) => {
                    self.thumbs.insert(path, thumb);
                }
                Err(err) => tracing::warn!("thumbnail: {err}"),
            },
            Message::Select(i) => {
                let Some(wallpaper) = self.wallpapers.get(i) else { return Task::none() };
                self.selected = Some(i);
                let path = wallpaper.path.clone();
                if self.preview.as_ref().is_some_and(|(p, _)| *p == path) {
                    return Task::none();
                }
                self.preview = None;
                return Task::perform(config::extract(path.clone()), move |r| {
                    Message::Previewed(path.clone(), r)
                });
            }
            Message::Previewed(path, result) => {
                let still_selected =
                    self.selected.and_then(|i| self.wallpapers.get(i)).is_some_and(|w| w.path == path);
                if still_selected {
                    self.preview = Some((path, result));
                }
            }
            Message::Apply => {
                let Some(wallpaper) = self.selected.and_then(|i| self.wallpapers.get(i)) else {
                    return Task::none();
                };
                self.busy = Some("Applying…");
                let (path, backend) = (wallpaper.path.clone(), self.backend);
                return Task::perform(
                    async move { config::apply_wallpaper(&path, backend).await },
                    Message::Applied,
                );
            }
            Message::Applied(result) => {
                self.busy = None;
                match result {
                    Ok(applied) => {
                        self.notice = Some(match applied.warning {
                            Some(w) => (BadgeKind::Warn, w),
                            None => (BadgeKind::Ok, "Wallpaper and accent applied".into()),
                        });
                        return self.adopt(applied.palette);
                    }
                    Err(err) => self.notice = Some((BadgeKind::Err, err)),
                }
            }
            Message::Import => {
                return Task::perform(
                    async {
                        let picked = rfd::AsyncFileDialog::new()
                            .set_title("Import wallpaper")
                            .add_filter("Images", &gallery::EXTENSIONS)
                            .pick_file()
                            .await;
                        match picked {
                            Some(file) => gallery::import(file.path().to_path_buf()).await.map(Some),
                            None => Ok(None),
                        }
                    },
                    Message::Imported,
                );
            }
            Message::Imported(result) => match result {
                Ok(Some(path)) => {
                    self.notice = Some((BadgeKind::Ok, format!("Imported {}", path.display())));
                    self.pending_select = Some(path);
                    self.scanning = true;
                    return scan_task();
                }
                Ok(None) => {}
                Err(err) => self.notice = Some((BadgeKind::Err, format!("Import failed: {err}"))),
            },
            Message::Rescan => {
                self.scanning = true;
                return scan_task();
            }
            Message::Reset => {
                self.busy = Some("Resetting…");
                let palette = config::reset_palette(Some(self.accent.palette()));
                return Task::perform(
                    async move { config::save(&palette).await.map(|()| palette) },
                    Message::ResetDone,
                );
            }
            Message::ResetDone(result) => {
                self.busy = None;
                match result {
                    Ok(palette) => {
                        self.notice = Some((BadgeKind::Ok, "Accent reset to Kōon Sky Blue".into()));
                        return self.adopt(palette);
                    }
                    Err(err) => self.notice = Some((BadgeKind::Err, format!("Reset failed: {err}"))),
                }
            }
            Message::DismissNotice => self.notice = None,
            Message::Spin => self.spin = self.spin.wrapping_add(1),
        }
        Task::none()
    }

    pub fn view(&self) -> Element<'_, Message> {
        let backend_badge = match self.backend {
            Some(b) => status_badge(BadgeKind::Ok, b.name()),
            None => status_badge(BadgeKind::Warn, "no swww / swaybg"),
        };
        let header = row![
            title("Wallpapers"),
            space::horizontal(),
            backend_badge,
            ghost_button("Rescan", Some(Message::Rescan), self.scanning.then_some(self.spin)),
            ghost_button("Import…", Some(Message::Import), None),
        ]
        .spacing(spacing::SM)
        .align_y(Alignment::Center);

        let mut page = column![header].spacing(spacing::MD);
        if self.backend.is_none() {
            page = page.push(banner(BadgeKind::Warn, crate::setter::MISSING, None));
        }
        if let Some((kind, msg)) = &self.notice {
            page = page.push(banner(*kind, msg.as_str(), Some(Message::DismissNotice)));
        }
        page = page.push(row![self.grid(), self.sidebar()].spacing(spacing::LG).height(Length::Fill));
        container(page).padding(spacing::XL).width(Length::Fill).height(Length::Fill).into()
    }

    fn grid(&self) -> Element<'_, Message> {
        if self.wallpapers.is_empty() {
            let msg = if self.scanning {
                "Looking for wallpapers…".to_owned()
            } else {
                format!(
                    "No wallpapers found in {} or {}. Use Import… to add one.",
                    gallery::SYSTEM_DIR,
                    gallery::user_dir().display()
                )
            };
            return container(caption(msg)).center(Length::Fill).into();
        }
        iced::widget::responsive(move |size| {
            let columns = ((size.width / (TILE_WIDTH + spacing::MD)) as usize).max(1);
            let rows = self.wallpapers.chunks(columns).enumerate().map(|(r, chunk)| {
                let mut line = row![].spacing(spacing::MD);
                for (c, w) in chunk.iter().enumerate() {
                    line = line.push(self.tile(r * columns + c, w));
                }
                for _ in chunk.len()..columns {
                    line = line.push(space::horizontal());
                }
                line.into()
            });
            scrollable(column(rows).spacing(spacing::MD).padding([0.0, spacing::SM]))
                .style(theme::scrollbar)
                .height(Length::Fill)
                .into()
        })
        .into()
    }

    fn tile<'a>(&'a self, index: usize, w: &'a Wallpaper) -> Element<'a, Message> {
        let selected = self.selected == Some(index);
        let current = w.path.to_str() == Some(self.current_wallpaper());
        let thumb: Element<'a, Message> = match self.thumbs.get(&w.path) {
            Some(t) => image(image::Handle::from_path(t))
                .width(Length::Fill)
                .height(Length::Fixed(TILE_HEIGHT))
                .content_fit(ContentFit::Cover)
                .into(),
            None => container(caption("…")).center_x(Length::Fill).height(Length::Fixed(TILE_HEIGHT)).into(),
        };
        let mut label = row![text(w.name.as_str()).size(13)].spacing(spacing::XS).align_y(Alignment::Center);
        if current {
            label = label.push(space::horizontal()).push(status_badge(BadgeKind::Info, "Current"));
        }
        button(column![thumb, label].spacing(spacing::XS))
            .padding(spacing::XS)
            .width(Length::Fill)
            .on_press(Message::Select(index))
            .style(move |theme: &Theme, status| {
                let base = if selected { theme::selected_panel(theme) } else { theme::panel(theme) };
                let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: base.background,
                    text_color: theme::TEXT,
                    border: if hovered && !selected {
                        Border { color: theme.palette().primary, ..base.border }
                    } else {
                        base.border
                    },
                    shadow: base.shadow,
                    snap: true,
                }
            })
            .into()
    }

    fn sidebar(&self) -> Element<'_, Message> {
        let selected = self.selected.and_then(|i| self.wallpapers.get(i));
        let mut content = column![].spacing(spacing::MD);

        match (selected, &self.preview) {
            (None, _) => content = content.push(caption("Select a wallpaper to preview its palette.")),
            (Some(w), preview) => {
                if let Some(t) = self.thumbs.get(&w.path) {
                    content = content.push(
                        image(image::Handle::from_path(t))
                            .width(Length::Fill)
                            .height(Length::Fixed(170.0))
                            .content_fit(ContentFit::Cover),
                    );
                }
                content = content.push(text(w.name.as_str()).size(15));
                content = match preview {
                    Some((_, Ok(p))) => content.push(palette_preview(p)),
                    Some((_, Err(err))) if !err.is_empty() => content.push(caption(err.as_str())),
                    _ => content.push(caption("Extracting colours…")),
                };
                let busy = self.busy.is_some();
                content = content.push(
                    container(accent_button("Apply wallpaper", (!busy).then_some(Message::Apply)))
                        .width(Length::Fill),
                );
            }
        }

        let current = glass_card_with(
            "Current accent",
            self.busy.map(|b| status_badge(BadgeKind::Info, b)),
            column![
                palette_preview(self.accent.palette()),
                ghost_button(
                    "Reset to Kōon Sky Blue",
                    (!self.accent.palette().is_koon_default() && self.busy.is_none())
                        .then_some(Message::Reset),
                    None,
                ),
            ]
            .spacing(spacing::MD),
        );

        container(
            scrollable(
                column![glass_card_with("Preview", None::<Element<'_, Message>>, content), current]
                    .spacing(spacing::LG),
            )
            .style(theme::scrollbar),
        )
        .width(Length::Fixed(SIDEBAR_WIDTH))
        .height(Length::Fill)
        .into()
    }
}

fn swatch<'a>(label: &'a str, hex: &'a str) -> Element<'a, Message> {
    let color = parse_hex(hex).unwrap_or(Color::BLACK);
    column![
        container(space::horizontal()).width(Length::Fill).height(Length::Fixed(44.0)).style(
            move |theme: &Theme| container::Style {
                background: Some(color.into()),
                border: Border {
                    color: theme::tokens(theme).border_strong,
                    width: 1.0,
                    radius: theme::RADIUS_SM.into()
                },
                ..container::Style::default()
            }
        ),
        caption(label),
        mono(hex),
    ]
    .spacing(2)
    .width(Length::Fill)
    .into()
}

fn palette_preview(p: &ThemePalette) -> Element<'_, Message> {
    let ratio = match (from_hex(&p.accent_hex), from_hex(&p.bg_hex)) {
        (Some(a), Some(b)) => format!("Accent contrast {:.1}:1", palette::contrast_ratio(a, b)),
        _ => String::new(),
    };
    column![
        row![
            swatch("Accent", &p.accent_hex),
            swatch("Surface", &p.surface_hex),
            swatch("Background", &p.bg_hex)
        ]
        .spacing(spacing::SM),
        caption(ratio),
    ]
    .spacing(spacing::XS)
    .into()
}
