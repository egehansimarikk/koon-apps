//! `org.koon.Wall`: wallpaper-derived accent palette, served by `koon-wall`.

use zbus::object_server::SignalEmitter;
use zbus::{interface, proxy};

use crate::types::ThemePalette;

pub const WALL_BUS_NAME: &str = "org.koon.Wall";
pub const WALL_OBJECT_PATH: &str = "/org/koon/Wall";

/// Server-side object exported by `koon-wall`.
#[derive(Debug, Default)]
pub struct WallService {
    pub(crate) palette: ThemePalette,
}

impl WallService {
    pub fn new(palette: ThemePalette) -> Self {
        Self { palette }
    }
}

#[interface(name = "org.koon.Wall")]
impl WallService {
    async fn get_palette(&self) -> ThemePalette {
        self.palette.clone()
    }

    #[zbus(property)]
    async fn accent_hex(&self) -> String {
        self.palette.accent_hex.clone()
    }

    #[zbus(property)]
    async fn wallpaper(&self) -> String {
        self.palette.wallpaper.clone()
    }

    /// A new palette was applied; `koon-shell` and Kōon apps re-theme.
    #[zbus(signal)]
    pub async fn theme_updated(emitter: &SignalEmitter<'_>, palette: ThemePalette) -> zbus::Result<()>;
}

/// Client proxy for `koon-shell` and `koon-ui` apps.
#[proxy(interface = "org.koon.Wall", default_service = "org.koon.Wall", default_path = "/org/koon/Wall")]
pub trait Wall {
    fn get_palette(&self) -> zbus::Result<ThemePalette>;

    #[zbus(property)]
    fn accent_hex(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn wallpaper(&self) -> zbus::Result<String>;

    #[zbus(signal)]
    fn theme_updated(&self, palette: ThemePalette) -> zbus::Result<()>;
}
