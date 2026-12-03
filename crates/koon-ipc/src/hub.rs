//! `org.koon.Hub`: pending system update counts, served by `koon-hub`.

use zbus::object_server::SignalEmitter;
use zbus::{interface, proxy};

use crate::types::SystemStatus;

pub const HUB_BUS_NAME: &str = "org.koon.Hub";
pub const HUB_OBJECT_PATH: &str = "/org/koon/Hub";

/// Server-side object exported by `koon-hub`.
#[derive(Debug, Default)]
pub struct HubService {
    pub(crate) status: SystemStatus,
    pub(crate) busy: bool,
}

#[interface(name = "org.koon.Hub")]
impl HubService {
    /// Total pending updates (OS + Flatpak), handy for a panel badge.
    #[zbus(property)]
    async fn pending_updates(&self) -> u32 {
        self.status.total_pending()
    }

    #[zbus(property)]
    async fn status(&self) -> SystemStatus {
        self.status.clone()
    }

    /// `true` while an update or setup job is running.
    #[zbus(property)]
    async fn busy(&self) -> bool {
        self.busy
    }

    #[zbus(signal)]
    pub async fn updates_changed(emitter: &SignalEmitter<'_>, status: SystemStatus) -> zbus::Result<()>;
}

/// Client proxy, e.g. for `koon-panel`.
#[proxy(interface = "org.koon.Hub", default_service = "org.koon.Hub", default_path = "/org/koon/Hub")]
pub trait Hub {
    #[zbus(property)]
    fn pending_updates(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn status(&self) -> zbus::Result<SystemStatus>;

    #[zbus(property)]
    fn busy(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn updates_changed(&self, status: SystemStatus) -> zbus::Result<()>;
}
