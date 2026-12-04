//! Connection handles with graceful fallback.
//!
//! Apps own a *handle* that exports their service on the session bus. If the
//! bus is unreachable (e.g. running under a bare compositor, inside a test
//! container, or when another instance already owns the name), the handle
//! degrades to a no-op: every `publish_*` call silently succeeds so the UI
//! never depends on IPC being available.

use futures::{Stream, StreamExt};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tracing::{debug, warn};
use zbus::object_server::Interface;
use zbus::{Connection, connection};

use crate::audio::{AUDIO_BUS_NAME, AUDIO_OBJECT_PATH, AudioProxy, AudioService};
use crate::capture::{CAPTURE_BUS_NAME, CAPTURE_OBJECT_PATH, CaptureProxy, CaptureService};
use crate::clip::{CLIP_BUS_NAME, CLIP_OBJECT_PATH, ClipProxy, ClipService};
use crate::hub::{HUB_BUS_NAME, HUB_OBJECT_PATH, HubProxy, HubService};
use crate::perf::{PERF_BUS_NAME, PERF_OBJECT_PATH, PerfProxy, PerfService};
use crate::types::{
    AudioRequest, AudioState, CaptureRequest, ClipRequest, GpuMode, HubRequest, PerfState, PowerProfile,
    ReplayStatus, SystemStatus, ThemePalette,
};
use crate::wall::{WALL_BUS_NAME, WALL_OBJECT_PATH, WallProxy, WallService};

/// Exports `iface` at `path` under the well-known `name`, or logs and returns
/// `None` when the session bus is unavailable or the name is taken.
async fn export<I: Interface>(name: &str, path: &str, iface: I) -> Option<Connection> {
    let result =
        async { connection::Builder::session()?.name(name)?.serve_at(path, iface)?.build().await }.await;
    match result {
        Ok(conn) => {
            debug!("exported {name} on the session bus");
            Some(conn)
        }
        Err(err) => {
            warn!("IPC disabled: cannot export {name}: {err}");
            None
        }
    }
}

/// Item of a service stream (see [`AudioHandle::serve_stream`]): first the
/// handle once the export attempt finished, then incoming control requests.
#[derive(Debug, Clone)]
pub enum ServiceEvent<H, R> {
    Ready(H),
    Request(R),
}

fn service_stream<H, R, Fut>(serve: Fut) -> impl Stream<Item = ServiceEvent<H, R>> + Send + 'static
where
    H: Send + 'static,
    R: Send + 'static,
    Fut: Future<Output = (H, UnboundedReceiver<R>)> + Send + 'static,
{
    futures::stream::once(serve).flat_map(|(handle, rx)| {
        let requests = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|r| (ServiceEvent::Request(r), rx))
        });
        futures::stream::once(std::future::ready(ServiceEvent::Ready(handle))).chain(requests)
    })
}

/// Handle to the `org.koon.Perf` service exported by `koon-perf`.
#[derive(Debug, Clone, Default)]
pub struct PerfHandle {
    conn: Option<Connection>,
}

impl PerfHandle {
    /// Exports `org.koon.Perf` on the session bus, or returns a no-op handle.
    pub async fn serve(initial: PerfState) -> Self {
        let result = async {
            connection::Builder::session()?
                .name(PERF_BUS_NAME)?
                .serve_at(PERF_OBJECT_PATH, PerfService::new(initial))?
                .build()
                .await
        }
        .await;

        match result {
            Ok(conn) => {
                debug!("exported {PERF_BUS_NAME} on the session bus");
                Self { conn: Some(conn) }
            }
            Err(err) => {
                warn!("IPC disabled: cannot export {PERF_BUS_NAME}: {err}");
                Self::disabled()
            }
        }
    }

    /// A handle that ignores every publish call.
    pub fn disabled() -> Self {
        Self { conn: None }
    }

    /// Wraps a connection that already serves a [`PerfService`] at
    /// [`PERF_OBJECT_PATH`] (useful for peer-to-peer setups and tests).
    pub fn from_connection(conn: Connection) -> Self {
        Self { conn: Some(conn) }
    }

    pub fn is_active(&self) -> bool {
        self.conn.is_some()
    }

    /// Updates the active profile and notifies subscribers if it changed.
    pub async fn publish_profile(&self, profile: PowerProfile) {
        if let Err(err) = self.try_publish_profile(profile).await {
            warn!("failed to publish power profile: {err}");
        }
    }

    /// Updates the GPU mode and notifies subscribers if anything changed.
    pub async fn publish_gpu_mode(&self, mode: GpuMode, action_required: bool) {
        if let Err(err) = self.try_publish_gpu_mode(mode, action_required).await {
            warn!("failed to publish GPU mode: {err}");
        }
    }

    async fn try_publish_profile(&self, profile: PowerProfile) -> zbus::Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let iface = conn.object_server().interface::<_, PerfService>(PERF_OBJECT_PATH).await?;
        let emitter = iface.signal_emitter();
        let mut service = iface.get_mut().await;
        if service.state.profile == profile {
            return Ok(());
        }
        service.state.profile = profile;
        service.active_profile_changed(emitter).await?;
        PerfService::profile_changed(emitter, profile).await
    }

    async fn try_publish_gpu_mode(&self, mode: GpuMode, action_required: bool) -> zbus::Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let iface = conn.object_server().interface::<_, PerfService>(PERF_OBJECT_PATH).await?;
        let emitter = iface.signal_emitter();
        let mut service = iface.get_mut().await;
        let mode_changed = service.state.gpu_mode != mode;
        let action_changed = service.state.action_required != action_required;
        if !mode_changed && !action_changed {
            return Ok(());
        }
        service.state.gpu_mode = mode;
        service.state.action_required = action_required;
        if mode_changed {
            service.gpu_mode_changed(emitter).await?;
        }
        if action_changed {
            service.action_required_changed(emitter).await?;
        }
        PerfService::gpu_mode_switched(emitter, mode, action_required).await
    }
}

/// Handle to the `org.koon.Hub` service exported by `koon-hub`.
#[derive(Debug, Clone, Default)]
pub struct HubHandle {
    conn: Option<Connection>,
}

impl HubHandle {
    /// Exports `org.koon.Hub`; control requests arrive on the receiver. Falls
    /// back to a no-op handle (whose receiver never yields).
    pub async fn serve() -> (Self, UnboundedReceiver<HubRequest>) {
        let (tx, rx) = unbounded_channel();
        let conn = export(HUB_BUS_NAME, HUB_OBJECT_PATH, HubService::new(Some(tx))).await;
        (Self { conn }, rx)
    }

    /// [`serve`](Self::serve) as a stream, convenient for `iced::Task::run`.
    pub fn serve_stream() -> impl Stream<Item = ServiceEvent<Self, HubRequest>> + Send + 'static {
        service_stream(Self::serve())
    }

    pub fn disabled() -> Self {
        Self { conn: None }
    }

    /// Wraps a connection that already serves a [`HubService`] at
    /// [`HUB_OBJECT_PATH`].
    pub fn from_connection(conn: Connection) -> Self {
        Self { conn: Some(conn) }
    }

    pub fn is_active(&self) -> bool {
        self.conn.is_some()
    }

    /// Replaces the published update status and notifies subscribers if it changed.
    pub async fn publish_status(&self, status: SystemStatus) {
        if let Err(err) = self.try_publish_status(status).await {
            warn!("failed to publish system status: {err}");
        }
    }

    /// Marks whether a long-running job is in progress.
    pub async fn publish_busy(&self, busy: bool) {
        if let Err(err) = self.try_publish_busy(busy).await {
            warn!("failed to publish busy state: {err}");
        }
    }

    async fn try_publish_status(&self, status: SystemStatus) -> zbus::Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let iface = conn.object_server().interface::<_, HubService>(HUB_OBJECT_PATH).await?;
        let emitter = iface.signal_emitter();
        let mut service = iface.get_mut().await;
        if service.status == status {
            return Ok(());
        }
        let count_changed = service.status.total_pending() != status.total_pending();
        service.status = status.clone();
        service.status_changed(emitter).await?;
        if count_changed {
            service.pending_updates_changed(emitter).await?;
        }
        HubService::updates_changed(emitter, status).await
    }

    async fn try_publish_busy(&self, busy: bool) -> zbus::Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let iface = conn.object_server().interface::<_, HubService>(HUB_OBJECT_PATH).await?;
        let mut service = iface.get_mut().await;
        if service.busy == busy {
            return Ok(());
        }
        service.busy = busy;
        service.busy_changed(iface.signal_emitter()).await
    }
}

/// Handle to the `org.koon.Audio` service exported by `koon-audio`.
#[derive(Debug, Clone, Default)]
pub struct AudioHandle {
    conn: Option<Connection>,
}

impl AudioHandle {
    /// Exports `org.koon.Audio`; control requests arrive on the receiver.
    /// Falls back to a no-op handle (whose receiver never yields).
    pub async fn serve(initial: AudioState) -> (Self, UnboundedReceiver<AudioRequest>) {
        let (tx, rx) = unbounded_channel();
        let conn = export(AUDIO_BUS_NAME, AUDIO_OBJECT_PATH, AudioService::new(initial, Some(tx))).await;
        (Self { conn }, rx)
    }

    /// [`serve`](Self::serve) as a stream, convenient for `iced::Task::run`.
    pub fn serve_stream(
        initial: AudioState,
    ) -> impl Stream<Item = ServiceEvent<Self, AudioRequest>> + Send + 'static {
        service_stream(Self::serve(initial))
    }

    pub fn disabled() -> Self {
        Self { conn: None }
    }

    /// Wraps a connection that already serves an [`AudioService`] at [`AUDIO_OBJECT_PATH`].
    pub fn from_connection(conn: Connection) -> Self {
        Self { conn: Some(conn) }
    }

    pub fn is_active(&self) -> bool {
        self.conn.is_some()
    }

    /// Replaces the published state and notifies subscribers if it changed.
    pub async fn publish_state(&self, state: AudioState) {
        if let Err(err) = self.try_publish_state(state).await {
            warn!("failed to publish audio state: {err}");
        }
    }

    async fn try_publish_state(&self, state: AudioState) -> zbus::Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let iface = conn.object_server().interface::<_, AudioService>(AUDIO_OBJECT_PATH).await?;
        let emitter = iface.signal_emitter();
        let mut service = iface.get_mut().await;
        let old = std::mem::replace(&mut service.state, state.clone());
        if old == state {
            return Ok(());
        }
        if old.sink_name != state.sink_name {
            service.sink_name_changed(emitter).await?;
        }
        if old.volume_percent != state.volume_percent {
            service.volume_changed(emitter).await?;
        }
        if old.muted != state.muted {
            service.muted_changed(emitter).await?;
        }
        if old.eq_enabled != state.eq_enabled {
            service.eq_enabled_changed(emitter).await?;
        }
        AudioService::state_changed(emitter, state).await
    }
}

/// Handle to the `org.koon.Capture` service exported by `koon-capture`.
#[derive(Debug, Clone, Default)]
pub struct CaptureHandle {
    conn: Option<Connection>,
}

impl CaptureHandle {
    /// Exports `org.koon.Capture`; control requests arrive on the receiver.
    /// Falls back to a no-op handle when the bus is unavailable or another
    /// instance (e.g. `koon-capture --daemon`) already owns the name.
    pub async fn serve(initial: ReplayStatus) -> (Self, UnboundedReceiver<CaptureRequest>) {
        let (tx, rx) = unbounded_channel();
        let conn =
            export(CAPTURE_BUS_NAME, CAPTURE_OBJECT_PATH, CaptureService::new(initial, Some(tx))).await;
        (Self { conn }, rx)
    }

    /// [`serve`](Self::serve) as a stream, convenient for `iced::Task::run`.
    pub fn serve_stream(
        initial: ReplayStatus,
    ) -> impl Stream<Item = ServiceEvent<Self, CaptureRequest>> + Send + 'static {
        service_stream(Self::serve(initial))
    }

    pub fn disabled() -> Self {
        Self { conn: None }
    }

    /// Wraps a connection that already serves a [`CaptureService`] at [`CAPTURE_OBJECT_PATH`].
    pub fn from_connection(conn: Connection) -> Self {
        Self { conn: Some(conn) }
    }

    pub fn is_active(&self) -> bool {
        self.conn.is_some()
    }

    /// Replaces the published replay status, emitting property changes.
    pub async fn publish_status(&self, status: ReplayStatus) {
        if let Err(err) = self.try_publish_status(status).await {
            warn!("failed to publish replay status: {err}");
        }
    }

    /// Announces a saved clip (`ReplaySaved` signal + `LastClip` property).
    pub async fn publish_saved(&self, path: &str) {
        if let Err(err) = self.try_publish_saved(path).await {
            warn!("failed to publish saved replay: {err}");
        }
    }

    async fn try_publish_status(&self, status: ReplayStatus) -> zbus::Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let iface = conn.object_server().interface::<_, CaptureService>(CAPTURE_OBJECT_PATH).await?;
        let emitter = iface.signal_emitter();
        let mut service = iface.get_mut().await;
        let old = std::mem::replace(&mut service.status, status.clone());
        if old.active != status.active {
            service.replay_active_changed(emitter).await?;
        }
        if old.seconds != status.seconds {
            service.replay_seconds_changed(emitter).await?;
        }
        if old.backend != status.backend {
            service.backend_changed(emitter).await?;
        }
        if old.last_clip != status.last_clip {
            service.last_clip_changed(emitter).await?;
        }
        Ok(())
    }

    async fn try_publish_saved(&self, path: &str) -> zbus::Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let iface = conn.object_server().interface::<_, CaptureService>(CAPTURE_OBJECT_PATH).await?;
        let emitter = iface.signal_emitter();
        let mut service = iface.get_mut().await;
        if service.status.last_clip != path {
            service.status.last_clip = path.to_owned();
            service.last_clip_changed(emitter).await?;
        }
        CaptureService::replay_saved(emitter, path).await
    }
}

/// Handle to the `org.koon.Clip` service exported by `koon-clip`.
#[derive(Debug, Clone, Default)]
pub struct ClipHandle {
    conn: Option<Connection>,
}

impl ClipHandle {
    /// Exports `org.koon.Clip`; popup requests arrive on the receiver. Falls
    /// back to a no-op handle when the bus is unavailable or another instance
    /// already owns the name (check [`is_active`](Self::is_active)).
    pub async fn serve(entries: u32) -> (Self, UnboundedReceiver<ClipRequest>) {
        Self::serve_named(CLIP_BUS_NAME, entries).await
    }

    /// Like [`serve`](Self::serve) under another well-known name, e.g.
    /// [`CLIP_POPUP_BUS_NAME`](crate::clip::CLIP_POPUP_BUS_NAME).
    pub async fn serve_named(name: &'static str, entries: u32) -> (Self, UnboundedReceiver<ClipRequest>) {
        let (tx, rx) = unbounded_channel();
        let conn = export(name, CLIP_OBJECT_PATH, ClipService::new(entries, Some(tx))).await;
        (Self { conn }, rx)
    }

    /// [`serve_named`](Self::serve_named) as a stream, convenient for `iced::Task::run`.
    pub fn serve_stream(
        name: &'static str,
        entries: u32,
    ) -> impl Stream<Item = ServiceEvent<Self, ClipRequest>> + Send + 'static {
        service_stream(Self::serve_named(name, entries))
    }

    pub fn disabled() -> Self {
        Self { conn: None }
    }

    /// Wraps a connection that already serves a [`ClipService`] at [`CLIP_OBJECT_PATH`].
    pub fn from_connection(conn: Connection) -> Self {
        Self { conn: Some(conn) }
    }

    pub fn is_active(&self) -> bool {
        self.conn.is_some()
    }

    /// Announces a history change (`HistoryChanged` signal + `Entries` property).
    pub async fn publish_changed(&self, entries: u32) {
        if let Err(err) = self.try_publish_changed(entries).await {
            warn!("failed to publish clipboard history change: {err}");
        }
    }

    async fn try_publish_changed(&self, entries: u32) -> zbus::Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let iface = conn.object_server().interface::<_, ClipService>(CLIP_OBJECT_PATH).await?;
        let emitter = iface.signal_emitter();
        let mut service = iface.get_mut().await;
        if service.entries != entries {
            service.entries = entries;
            service.entries_changed(emitter).await?;
        }
        ClipService::history_changed(emitter).await
    }
}

/// Handle to the `org.koon.Wall` service exported by `koon-wall`.
#[derive(Debug, Clone, Default)]
pub struct WallHandle {
    conn: Option<Connection>,
}

impl WallHandle {
    /// Exports `org.koon.Wall`, or returns a no-op handle.
    pub async fn serve(initial: ThemePalette) -> Self {
        Self { conn: export(WALL_BUS_NAME, WALL_OBJECT_PATH, WallService::new(initial)).await }
    }

    pub fn disabled() -> Self {
        Self { conn: None }
    }

    /// Wraps a connection that already serves a [`WallService`] at [`WALL_OBJECT_PATH`].
    pub fn from_connection(conn: Connection) -> Self {
        Self { conn: Some(conn) }
    }

    pub fn is_active(&self) -> bool {
        self.conn.is_some()
    }

    /// Replaces the palette and emits `ThemeUpdated` (always, so listeners
    /// can re-sync even when the colours are unchanged).
    pub async fn publish_palette(&self, palette: ThemePalette) {
        if let Err(err) = self.try_publish_palette(palette).await {
            warn!("failed to publish theme palette: {err}");
        }
    }

    async fn try_publish_palette(&self, palette: ThemePalette) -> zbus::Result<()> {
        let Some(conn) = &self.conn else { return Ok(()) };
        let iface = conn.object_server().interface::<_, WallService>(WALL_OBJECT_PATH).await?;
        let emitter = iface.signal_emitter();
        let mut service = iface.get_mut().await;
        let old = std::mem::replace(&mut service.palette, palette.clone());
        if old.accent_hex != palette.accent_hex {
            service.accent_hex_changed(emitter).await?;
        }
        if old.wallpaper != palette.wallpaper {
            service.wallpaper_changed(emitter).await?;
        }
        WallService::theme_updated(emitter, palette).await
    }
}

/// Why a one-shot request to a running service did not succeed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    /// No session bus, or nobody owns the service name.
    #[error("the service is not running")]
    Unavailable,
    /// The service refused (e.g. the replay buffer is not running).
    #[error("{0}")]
    Failed(String),
}

/// Kept for `koon-capture`: [`request_save_replay`] errors.
pub type SaveReplayError = ServiceError;

fn map_call_error(err: zbus::Error) -> ServiceError {
    match &err {
        zbus::Error::MethodError(name, _, _)
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
        {
            ServiceError::Unavailable
        }
        zbus::Error::FDO(e)
            if matches!(**e, zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)) =>
        {
            ServiceError::Unavailable
        }
        zbus::Error::FDO(e) => match &**e {
            zbus::fdo::Error::Failed(msg) => ServiceError::Failed(msg.clone()),
            other => ServiceError::Failed(other.to_string()),
        },
        zbus::Error::MethodError(_, Some(msg), _) => ServiceError::Failed(msg.clone()),
        _ => ServiceError::Failed(err.to_string()),
    }
}

/// Asks the running `org.koon.Capture` service to save the replay buffer.
pub async fn request_save_replay() -> Result<(), ServiceError> {
    let conn = Connection::session().await.map_err(|_| ServiceError::Unavailable)?;
    let proxy = CaptureProxy::new(&conn).await.map_err(|_| ServiceError::Unavailable)?;
    proxy.save_replay().await.map_err(map_call_error)
}

/// Asks the running hub to show its System & Maintenance tab.
pub async fn request_show_maintenance() -> Result<(), ServiceError> {
    // Calling a name nobody owns could otherwise try to activate it.
    if !name_has_owner(HUB_BUS_NAME).await {
        return Err(ServiceError::Unavailable);
    }
    let conn = Connection::session().await.map_err(|_| ServiceError::Unavailable)?;
    let proxy = HubProxy::new(&conn).await.map_err(|_| ServiceError::Unavailable)?;
    proxy.show_maintenance().await.map_err(map_call_error)
}

/// Sends a popup request (`--toggle`, `--show`, `--hide`) to the running
/// `org.koon.Clip` owner.
pub async fn request_clip(request: ClipRequest) -> Result<(), ServiceError> {
    request_clip_at(CLIP_BUS_NAME, request).await
}

/// [`request_clip`] addressed to another owner of the `org.koon.Clip`
/// interface (the popup window's `org.koon.Clip.Popup`).
pub async fn request_clip_at(name: &str, request: ClipRequest) -> Result<(), ServiceError> {
    let conn = Connection::session().await.map_err(|_| ServiceError::Unavailable)?;
    let proxy = async { ClipProxy::builder(&conn).destination(name.to_owned())?.build().await }
        .await
        .map_err(|_: zbus::Error| ServiceError::Unavailable)?;
    let result = match request {
        ClipRequest::Toggle => proxy.toggle().await,
        ClipRequest::Show => proxy.show().await,
        ClipRequest::Hide => proxy.hide().await,
    };
    result.map_err(map_call_error)
}

/// Whether some process currently owns `name` on the session bus.
pub async fn name_has_owner(name: &str) -> bool {
    async {
        let conn = Connection::session().await.ok()?;
        let dbus = zbus::fdo::DBusProxy::new(&conn).await.ok()?;
        let name = zbus::names::BusName::try_from(name).ok()?;
        dbus.name_has_owner(name).await.ok()
    }
    .await
    .unwrap_or(false)
}

/// One-shot query of `org.koon.Wall`; `None` when unavailable.
pub async fn query_palette() -> Option<ThemePalette> {
    let conn = Connection::session().await.ok()?;
    let proxy = WallProxy::new(&conn).await.ok()?;
    proxy.get_palette().await.ok()
}

/// `ThemeUpdated` palettes from `org.koon.Wall`, including from instances
/// started later. Ends immediately (yields nothing) without a session bus.
pub fn theme_updates() -> impl Stream<Item = ThemePalette> + Send + 'static {
    futures::stream::once(async {
        let conn = Connection::session().await.ok()?;
        let proxy = WallProxy::builder(&conn)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
            .ok()?;
        proxy.receive_theme_updated().await.ok()
    })
    .filter_map(std::future::ready)
    .flatten()
    .filter_map(|signal| std::future::ready(signal.args().ok().map(|a| a.palette)))
}

/// One-shot query of `org.koon.Audio`; `None` when unavailable.
pub async fn query_audio_state() -> Option<AudioState> {
    let conn = Connection::session().await.ok()?;
    let proxy = AudioProxy::new(&conn).await.ok()?;
    proxy.get_state().await.ok()
}

/// One-shot query of `org.koon.Capture`; `None` when unavailable.
pub async fn query_replay_status() -> Option<ReplayStatus> {
    let conn = Connection::session().await.ok()?;
    let proxy = CaptureProxy::new(&conn).await.ok()?;
    proxy.get_status().await.ok()
}

/// One-shot query of `org.koon.Perf` for clients such as `koon-panel`.
///
/// Returns `None` when the session bus or the service is unavailable.
pub async fn query_perf_state() -> Option<PerfState> {
    let conn = Connection::session().await.ok()?;
    let proxy = PerfProxy::new(&conn).await.ok()?;
    proxy.get_state().await.ok()
}

/// One-shot query of `org.koon.Hub` for clients such as `koon-panel`.
///
/// Returns `None` when the session bus or the service is unavailable.
pub async fn query_system_status() -> Option<SystemStatus> {
    let conn = Connection::session().await.ok()?;
    let proxy = HubProxy::new(&conn).await.ok()?;
    proxy.status().await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::proxy::CacheProperties;

    /// Builds a connected (server, client) pair over a socketpair, no bus needed.
    async fn p2p_pair<I: zbus::object_server::Interface>(
        path: &'static str,
        iface: I,
    ) -> (Connection, Connection) {
        let guid = zbus::Guid::generate();
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let server = connection::Builder::unix_stream(a)
            .server(guid)
            .unwrap()
            .p2p()
            .serve_at(path, iface)
            .unwrap()
            .build();
        let client = connection::Builder::unix_stream(b).p2p().build();
        tokio::try_join!(server, client).unwrap()
    }

    #[tokio::test]
    async fn disabled_handles_are_noops() {
        let perf = PerfHandle::disabled();
        assert!(!perf.is_active());
        perf.publish_profile(PowerProfile::Performance).await;
        perf.publish_gpu_mode(GpuMode::Hybrid, true).await;

        AudioHandle::disabled().publish_state(AudioState::default()).await;
        CaptureHandle::disabled().publish_status(ReplayStatus::default()).await;
        CaptureHandle::disabled().publish_saved("x").await;
        ClipHandle::disabled().publish_changed(3).await;
        assert!(!WallHandle::disabled().is_active());
        WallHandle::disabled().publish_palette(ThemePalette::default()).await;

        let hub = HubHandle::disabled();
        assert!(!hub.is_active());
        hub.publish_status(SystemStatus::default()).await;
        hub.publish_busy(true).await;
    }

    #[tokio::test]
    async fn perf_publish_reaches_proxy() {
        let (server, client) = p2p_pair(PERF_OBJECT_PATH, PerfService::default()).await;
        let handle = PerfHandle::from_connection(server);
        let proxy = PerfProxy::builder(&client).cache_properties(CacheProperties::No).build().await.unwrap();

        let mut profile_signals = proxy.receive_profile_changed().await.unwrap();
        handle.publish_profile(PowerProfile::PowerSaver).await;
        let signal = profile_signals.next().await.unwrap();
        assert_eq!(signal.args().unwrap().profile, PowerProfile::PowerSaver);
        assert_eq!(proxy.active_profile().await.unwrap(), PowerProfile::PowerSaver);

        let mut gpu_signals = proxy.receive_gpu_mode_switched().await.unwrap();
        handle.publish_gpu_mode(GpuMode::Integrated, true).await;
        let signal = gpu_signals.next().await.unwrap();
        let args = signal.args().unwrap();
        assert_eq!(args.mode, GpuMode::Integrated);
        assert!(args.action_required);

        let state = proxy.get_state().await.unwrap();
        assert_eq!(
            state,
            PerfState {
                profile: PowerProfile::PowerSaver,
                gpu_mode: GpuMode::Integrated,
                action_required: true,
            }
        );
        assert!(proxy.action_required().await.unwrap());
    }

    #[tokio::test]
    async fn audio_publish_and_requests() {
        let (tx, mut rx) = unbounded_channel();
        let (server, client) =
            p2p_pair(AUDIO_OBJECT_PATH, AudioService::new(AudioState::default(), Some(tx))).await;
        let handle = AudioHandle::from_connection(server);
        let proxy = AudioProxy::builder(&client).cache_properties(CacheProperties::No).build().await.unwrap();

        let mut signals = proxy.receive_state_changed().await.unwrap();
        let state =
            AudioState { sink_name: "USB DAC".into(), volume_percent: 55, muted: false, eq_enabled: true };
        handle.publish_state(state.clone()).await;
        assert_eq!(signals.next().await.unwrap().args().unwrap().state, state);
        assert_eq!(proxy.volume().await.unwrap(), 55);
        assert_eq!(proxy.sink_name().await.unwrap(), "USB DAC");
        assert!(proxy.eq_enabled().await.unwrap());
        assert_eq!(proxy.get_state().await.unwrap(), state);

        proxy.set_volume(400).await.unwrap();
        proxy.set_muted(true).await.unwrap();
        proxy.set_eq_enabled(false).await.unwrap();
        assert_eq!(rx.recv().await, Some(AudioRequest::SetVolume(150)));
        assert_eq!(rx.recv().await, Some(AudioRequest::SetMuted(true)));
        assert_eq!(rx.recv().await, Some(AudioRequest::SetEqEnabled(false)));
    }

    #[tokio::test]
    async fn capture_publish_and_requests() {
        let (tx, mut rx) = unbounded_channel();
        let (server, client) =
            p2p_pair(CAPTURE_OBJECT_PATH, CaptureService::new(ReplayStatus::default(), Some(tx))).await;
        let handle = CaptureHandle::from_connection(server);
        let proxy =
            CaptureProxy::builder(&client).cache_properties(CacheProperties::No).build().await.unwrap();

        // Saving while inactive is refused without reaching the app.
        assert!(proxy.save_replay().await.is_err());

        let status = ReplayStatus {
            active: true,
            seconds: 30,
            backend: "gpu-screen-recorder".into(),
            last_clip: "".into(),
        };
        handle.publish_status(status.clone()).await;
        assert!(proxy.replay_active().await.unwrap());
        assert_eq!(proxy.replay_seconds().await.unwrap(), 30);

        proxy.save_replay().await.unwrap();
        proxy.start_replay(60).await.unwrap();
        proxy.stop_replay().await.unwrap();
        assert_eq!(rx.recv().await, Some(CaptureRequest::SaveReplay));
        assert_eq!(rx.recv().await, Some(CaptureRequest::StartReplay(60)));
        assert_eq!(rx.recv().await, Some(CaptureRequest::StopReplay));

        let mut saved = proxy.receive_replay_saved().await.unwrap();
        handle.publish_saved("/tmp/clip.mp4").await;
        assert_eq!(saved.next().await.unwrap().args().unwrap().path, "/tmp/clip.mp4");
        assert_eq!(
            proxy.get_status().await.unwrap(),
            ReplayStatus { last_clip: "/tmp/clip.mp4".into(), ..status }
        );
    }

    #[tokio::test]
    async fn clip_publish_and_requests() {
        let (tx, mut rx) = unbounded_channel();
        let (server, client) = p2p_pair(CLIP_OBJECT_PATH, ClipService::new(0, Some(tx))).await;
        let handle = ClipHandle::from_connection(server);
        let proxy = ClipProxy::builder(&client).cache_properties(CacheProperties::No).build().await.unwrap();

        proxy.toggle().await.unwrap();
        proxy.show().await.unwrap();
        proxy.hide().await.unwrap();
        assert_eq!(rx.recv().await, Some(ClipRequest::Toggle));
        assert_eq!(rx.recv().await, Some(ClipRequest::Show));
        assert_eq!(rx.recv().await, Some(ClipRequest::Hide));

        let mut changed = proxy.receive_history_changed().await.unwrap();
        handle.publish_changed(7).await;
        assert!(changed.next().await.is_some());
        assert_eq!(proxy.entries().await.unwrap(), 7);
    }

    #[tokio::test]
    async fn clip_read_only_service_refuses() {
        let (_server, client) = p2p_pair(CLIP_OBJECT_PATH, ClipService::new(0, None)).await;
        let proxy = ClipProxy::builder(&client).cache_properties(CacheProperties::No).build().await.unwrap();
        let err = proxy.toggle().await.unwrap_err();
        assert!(matches!(map_call_error(err), ServiceError::Failed(_)));
    }

    #[tokio::test]
    async fn wall_publish_reaches_proxy() {
        let (server, client) = p2p_pair(WALL_OBJECT_PATH, WallService::default()).await;
        let handle = WallHandle::from_connection(server);
        let proxy = WallProxy::builder(&client).cache_properties(CacheProperties::No).build().await.unwrap();
        assert!(proxy.get_palette().await.unwrap().is_koon_default());

        let mut updates = proxy.receive_theme_updated().await.unwrap();
        let palette = ThemePalette {
            accent_hex: "#f97316".into(),
            surface_hex: "#1c1410".into(),
            bg_hex: "#120c08".into(),
            wallpaper: "/usr/share/wallpapers/koon/ember.png".into(),
        };
        handle.publish_palette(palette.clone()).await;
        assert_eq!(updates.next().await.unwrap().args().unwrap().palette, palette);
        assert_eq!(proxy.accent_hex().await.unwrap(), "#f97316");
        assert_eq!(proxy.wallpaper().await.unwrap(), palette.wallpaper);
        assert_eq!(proxy.get_palette().await.unwrap(), palette);

        // Re-publishing the same palette still notifies listeners.
        handle.publish_palette(palette.clone()).await;
        assert_eq!(updates.next().await.unwrap().args().unwrap().palette, palette);
    }

    #[tokio::test]
    async fn service_stream_yields_ready_then_requests() {
        let (tx, rx) = unbounded_channel();
        tx.send(AudioRequest::SetMuted(true)).unwrap();
        drop(tx);
        let events: Vec<_> =
            service_stream(std::future::ready((AudioHandle::disabled(), rx))).collect().await;
        assert!(
            matches!(events.as_slice(), [ServiceEvent::Ready(h), ServiceEvent::Request(AudioRequest::SetMuted(true))] if !h.is_active())
        );
    }

    #[tokio::test]
    async fn hub_publish_reaches_proxy() {
        let (server, client) = p2p_pair(HUB_OBJECT_PATH, HubService::default()).await;
        let handle = HubHandle::from_connection(server);
        let proxy = HubProxy::builder(&client).cache_properties(CacheProperties::No).build().await.unwrap();

        let mut signals = proxy.receive_updates_changed().await.unwrap();
        let status = SystemStatus {
            pending_os_updates: 1,
            pending_flatpak_updates: 4,
            reboot_required: false,
            last_checked_unix: 1_700_000_000,
            booted_version: "42.1".into(),
        };
        handle.publish_status(status.clone()).await;
        let signal = signals.next().await.unwrap();
        assert_eq!(signal.args().unwrap().status, status);
        assert_eq!(proxy.pending_updates().await.unwrap(), 5);
        assert_eq!(proxy.status().await.unwrap(), status);

        handle.publish_busy(true).await;
        assert!(proxy.busy().await.unwrap());
    }

    #[tokio::test]
    async fn hub_show_maintenance_is_forwarded() {
        let (tx, mut rx) = unbounded_channel();
        let (_server, client) = p2p_pair(HUB_OBJECT_PATH, HubService::new(Some(tx))).await;
        let proxy = HubProxy::builder(&client).cache_properties(CacheProperties::No).build().await.unwrap();
        proxy.show_maintenance().await.unwrap();
        assert_eq!(rx.recv().await, Some(HubRequest::ShowMaintenance));
    }
}
