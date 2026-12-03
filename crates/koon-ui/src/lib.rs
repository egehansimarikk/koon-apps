//! Shared look & feel for Kōon OS utilities.
//!
//! * [`accent`] — the dynamic, wallpaper-derived accent (`theme.json` / `org.koon.Wall`).
//! * [`theme`] — palette constants, the iced [`Theme`](iced::Theme) and style functions.
//! * [`typography`] — text helpers with a consistent type scale.
//! * [`widgets`] — `glass_card`, `accent_button`, `status_badge`, `toggle_row`,
//!   `log_viewer` and friends.

pub mod accent;
pub mod theme;
pub mod typography;
pub mod widgets;

pub use accent::{Accent, accent_subscription, koon_theme_with, load_palette};
pub use koon_ipc::ThemePalette;
pub use theme::{app_style, koon_theme};
pub use widgets::*;
