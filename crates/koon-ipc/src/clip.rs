//! `org.koon.Clip`: clipboard-history popup control, served by `koon-clip`.

use tokio::sync::mpsc::UnboundedSender;
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface, proxy};

use crate::types::ClipRequest;

pub const CLIP_BUS_NAME: &str = "org.koon.Clip";
pub const CLIP_OBJECT_PATH: &str = "/org/koon/Clip";
/// Owned by an open popup window, so the daemon can close or focus it.
pub const CLIP_POPUP_BUS_NAME: &str = "org.koon.Clip.Popup";

/// Server-side object exported by `koon-clip` (`--daemon` or the popup itself).
#[derive(Debug, Default)]
pub struct ClipService {
    pub(crate) entries: u32,
    pub(crate) requests: Option<UnboundedSender<ClipRequest>>,
}

impl ClipService {
    pub fn new(entries: u32, requests: Option<UnboundedSender<ClipRequest>>) -> Self {
        Self { entries, requests }
    }

    fn forward(&self, request: ClipRequest) -> fdo::Result<()> {
        let tx = self.requests.as_ref().ok_or_else(|| fdo::Error::NotSupported("read-only".into()))?;
        tx.send(request).map_err(|_| fdo::Error::Failed("koon-clip is shutting down".into()))
    }
}

#[interface(name = "org.koon.Clip")]
impl ClipService {
    /// Opens the popup when closed, closes it when open (bound to Super+V).
    async fn toggle(&self) -> fdo::Result<()> {
        self.forward(ClipRequest::Toggle)
    }

    async fn show(&self) -> fdo::Result<()> {
        self.forward(ClipRequest::Show)
    }

    async fn hide(&self) -> fdo::Result<()> {
        self.forward(ClipRequest::Hide)
    }

    /// Number of entries in the history.
    #[zbus(property)]
    async fn entries(&self) -> u32 {
        self.entries
    }

    /// The stored history changed (new entry, pin, delete, clear).
    #[zbus(signal)]
    pub async fn history_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Client proxy, e.g. for `koon-clip --toggle` or `koon-shell`.
#[proxy(interface = "org.koon.Clip", default_service = "org.koon.Clip", default_path = "/org/koon/Clip")]
pub trait Clip {
    fn toggle(&self) -> zbus::Result<()>;
    fn show(&self) -> zbus::Result<()>;
    fn hide(&self) -> zbus::Result<()>;

    #[zbus(property)]
    fn entries(&self) -> zbus::Result<u32>;

    #[zbus(signal)]
    fn history_changed(&self) -> zbus::Result<()>;
}
