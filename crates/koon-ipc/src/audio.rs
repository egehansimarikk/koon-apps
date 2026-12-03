//! `org.koon.Audio`: default-sink volume / mute and EQ state, served by `koon-audio`.

use tokio::sync::mpsc::UnboundedSender;
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface, proxy};

use crate::types::{AudioRequest, AudioState};

pub const AUDIO_BUS_NAME: &str = "org.koon.Audio";
pub const AUDIO_OBJECT_PATH: &str = "/org/koon/Audio";

/// Server-side object exported by `koon-audio`.
///
/// Control methods do not act directly: they forward an [`AudioRequest`] to
/// the app, which applies it and then publishes the new state.
#[derive(Debug, Default)]
pub struct AudioService {
    pub(crate) state: AudioState,
    pub(crate) requests: Option<UnboundedSender<AudioRequest>>,
}

impl AudioService {
    pub fn new(state: AudioState, requests: Option<UnboundedSender<AudioRequest>>) -> Self {
        Self { state, requests }
    }

    fn forward(&self, request: AudioRequest) -> fdo::Result<()> {
        let tx = self.requests.as_ref().ok_or_else(|| fdo::Error::NotSupported("read-only".into()))?;
        tx.send(request).map_err(|_| fdo::Error::Failed("koon-audio is shutting down".into()))
    }
}

#[interface(name = "org.koon.Audio")]
impl AudioService {
    async fn get_state(&self) -> AudioState {
        self.state.clone()
    }

    /// Sets the default sink volume in percent (clamped to 0–150).
    async fn set_volume(&self, percent: u32) -> fdo::Result<()> {
        self.forward(AudioRequest::SetVolume(percent.min(150)))
    }

    async fn set_muted(&self, muted: bool) -> fdo::Result<()> {
        self.forward(AudioRequest::SetMuted(muted))
    }

    async fn set_eq_enabled(&self, enabled: bool) -> fdo::Result<()> {
        self.forward(AudioRequest::SetEqEnabled(enabled))
    }

    #[zbus(property)]
    async fn sink_name(&self) -> String {
        self.state.sink_name.clone()
    }

    #[zbus(property)]
    async fn volume(&self) -> u32 {
        self.state.volume_percent
    }

    #[zbus(property)]
    async fn muted(&self) -> bool {
        self.state.muted
    }

    #[zbus(property)]
    async fn eq_enabled(&self) -> bool {
        self.state.eq_enabled
    }

    #[zbus(signal)]
    pub async fn state_changed(emitter: &SignalEmitter<'_>, state: AudioState) -> zbus::Result<()>;
}

/// Client proxy, e.g. for `koon-panel`.
#[proxy(interface = "org.koon.Audio", default_service = "org.koon.Audio", default_path = "/org/koon/Audio")]
pub trait Audio {
    fn get_state(&self) -> zbus::Result<AudioState>;
    fn set_volume(&self, percent: u32) -> zbus::Result<()>;
    fn set_muted(&self, muted: bool) -> zbus::Result<()>;
    fn set_eq_enabled(&self, enabled: bool) -> zbus::Result<()>;

    #[zbus(property)]
    fn sink_name(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn volume(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn muted(&self) -> zbus::Result<bool>;

    #[zbus(property)]
    fn eq_enabled(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn state_changed(&self, state: AudioState) -> zbus::Result<()>;
}
