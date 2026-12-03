//! `org.koon.Capture`: replay-buffer status and control, served by `koon-capture`.

use tokio::sync::mpsc::UnboundedSender;
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface, proxy};

use crate::types::{CaptureRequest, ReplayStatus};

pub const CAPTURE_BUS_NAME: &str = "org.koon.Capture";
pub const CAPTURE_OBJECT_PATH: &str = "/org/koon/Capture";

/// Server-side object exported by `koon-capture` (GUI or `--daemon`).
#[derive(Debug, Default)]
pub struct CaptureService {
    pub(crate) status: ReplayStatus,
    pub(crate) requests: Option<UnboundedSender<CaptureRequest>>,
}

impl CaptureService {
    pub fn new(status: ReplayStatus, requests: Option<UnboundedSender<CaptureRequest>>) -> Self {
        Self { status, requests }
    }

    fn forward(&self, request: CaptureRequest) -> fdo::Result<()> {
        let tx = self.requests.as_ref().ok_or_else(|| fdo::Error::NotSupported("read-only".into()))?;
        tx.send(request).map_err(|_| fdo::Error::Failed("koon-capture is shutting down".into()))
    }
}

#[interface(name = "org.koon.Capture")]
impl CaptureService {
    async fn get_status(&self) -> ReplayStatus {
        self.status.clone()
    }

    /// Saves the last N seconds of the replay buffer. The resulting path is
    /// announced with the `ReplaySaved` signal.
    async fn save_replay(&self) -> fdo::Result<()> {
        if !self.status.active {
            return Err(fdo::Error::Failed("replay buffer is not running".into()));
        }
        self.forward(CaptureRequest::SaveReplay)
    }

    /// Starts the replay buffer with the given length (15, 30 or 60 s).
    async fn start_replay(&self, seconds: u32) -> fdo::Result<()> {
        self.forward(CaptureRequest::StartReplay(seconds))
    }

    async fn stop_replay(&self) -> fdo::Result<()> {
        self.forward(CaptureRequest::StopReplay)
    }

    #[zbus(property)]
    async fn replay_active(&self) -> bool {
        self.status.active
    }

    #[zbus(property)]
    async fn replay_seconds(&self) -> u32 {
        self.status.seconds
    }

    #[zbus(property)]
    async fn backend(&self) -> String {
        self.status.backend.clone()
    }

    #[zbus(property)]
    async fn last_clip(&self) -> String {
        self.status.last_clip.clone()
    }

    #[zbus(signal)]
    pub async fn replay_saved(emitter: &SignalEmitter<'_>, path: &str) -> zbus::Result<()>;
}

/// Client proxy, e.g. for `koon-panel` or `koon-capture --save-replay`.
#[proxy(
    interface = "org.koon.Capture",
    default_service = "org.koon.Capture",
    default_path = "/org/koon/Capture"
)]
pub trait Capture {
    fn get_status(&self) -> zbus::Result<ReplayStatus>;
    fn save_replay(&self) -> zbus::Result<()>;
    fn start_replay(&self, seconds: u32) -> zbus::Result<()>;
    fn stop_replay(&self) -> zbus::Result<()>;

    #[zbus(property)]
    fn replay_active(&self) -> zbus::Result<bool>;

    #[zbus(property)]
    fn replay_seconds(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn backend(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn last_clip(&self) -> zbus::Result<String>;

    #[zbus(signal)]
    fn replay_saved(&self, path: String) -> zbus::Result<()>;
}
