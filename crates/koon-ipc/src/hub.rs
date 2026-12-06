//! `org.koon.Hub`: pending system update counts, served by `koon-hub`.

use tokio::sync::mpsc::UnboundedSender;
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface, proxy};

use crate::types::{HubRequest, SystemStatus};

pub const HUB_BUS_NAME: &str = "org.koon.Hub";
pub const HUB_OBJECT_PATH: &str = "/org/koon/Hub";
/// Owned by `koon-hub --watch-errors` so only one watcher runs per user.
pub const HUB_WATCH_BUS_NAME: &str = "org.koon.Hub.Watch";
/// Owned by `koon-hub --background` (tray and update notifications), one per user.
pub const HUB_BACKGROUND_BUS_NAME: &str = "org.koon.Hub.Background";
pub const HUB_BACKGROUND_OBJECT_PATH: &str = "/org/koon/Hub/Background";

/// Server-side object exported by `koon-hub`.
#[derive(Debug, Default)]
pub struct HubService {
    pub(crate) status: SystemStatus,
    pub(crate) busy: bool,
    pub(crate) requests: Option<UnboundedSender<HubRequest>>,
}

impl HubService {
    /// A service that forwards control requests to `requests`.
    pub fn new(requests: Option<UnboundedSender<HubRequest>>) -> Self {
        Self { requests, ..Self::default() }
    }
}

#[interface(name = "org.koon.Hub")]
impl HubService {
    /// Switches the hub window to System & Maintenance.
    async fn show_maintenance(&self) -> fdo::Result<()> {
        let tx = self.requests.as_ref().ok_or_else(|| fdo::Error::NotSupported("read-only".into()))?;
        tx.send(HubRequest::ShowMaintenance)
            .map_err(|_| fdo::Error::Failed("koon-hub is shutting down".into()))
    }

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
    fn show_maintenance(&self) -> zbus::Result<()>;

    #[zbus(property)]
    fn pending_updates(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn status(&self) -> zbus::Result<SystemStatus>;

    #[zbus(property)]
    fn busy(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn updates_changed(&self, status: SystemStatus) -> zbus::Result<()>;
}
