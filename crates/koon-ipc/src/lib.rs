//! D-Bus IPC between Kōon OS utilities and `koon-shell` / `koon-panel`.
//!
//! * `org.koon.Perf` ([`perf`]) — active power profile and GPU mode, exported by `koon-perf`.
//! * `org.koon.Hub` ([`hub`]) — pending update counts, exported by `koon-hub`.
//!   `org.koon.Hub.Watch` is owned by `koon-hub --watch-errors`, and
//!   `org.koon.Hub.Background` by `koon-hub --background`.
//! * `org.koon.Audio` ([`audio`]) — default-sink volume/mute and EQ state, exported by `koon-audio`.
//! * `org.koon.Capture` ([`capture`]) — replay-buffer status and control, exported by `koon-capture`.
//! * `org.koon.Clip` ([`clip`]) — clipboard popup toggle and history changes, exported by `koon-clip`.
//! * `org.koon.Wall` ([`wall`]) — wallpaper-derived accent palette, exported by `koon-wall`.
//!
//! Services are exported through [`PerfHandle`] / [`HubHandle`], which fall back
//! to no-ops when the session bus is unavailable. Clients use the generated
//! [`PerfProxy`] / [`HubProxy`] or the one-shot [`query_perf_state`] /
//! [`query_system_status`] helpers.
//!
//! [`palette`] reads the saved accent palette and follows its changes.
//!
//! [`notify`], [`systemd`] and [`udisks`] are small clients for standard
//! (non-Kōon) services that work on every desktop environment.

pub mod audio;
pub mod capture;
pub mod client;
pub mod clip;
pub mod hub;
pub mod notify;
pub mod palette;
pub mod perf;
pub mod systemd;
pub mod types;
pub mod udisks;
pub mod wall;

pub use audio::{AUDIO_BUS_NAME, AUDIO_OBJECT_PATH, AudioProxy, AudioService};
pub use capture::{CAPTURE_BUS_NAME, CAPTURE_OBJECT_PATH, CaptureProxy, CaptureService};
pub use client::{
    AudioHandle, CaptureHandle, ClipHandle, HubHandle, PerfHandle, SaveReplayError, ServiceError,
    ServiceEvent, WallHandle, name_has_owner, query_audio_state, query_palette, query_perf_state,
    query_replay_status, query_system_status, request_clip, request_clip_at, request_save_replay,
    request_show_maintenance, theme_updates,
};
pub use clip::{CLIP_BUS_NAME, CLIP_OBJECT_PATH, CLIP_POPUP_BUS_NAME, ClipProxy, ClipService};
pub use hub::{
    HUB_BACKGROUND_BUS_NAME, HUB_BACKGROUND_OBJECT_PATH, HUB_BUS_NAME, HUB_OBJECT_PATH, HUB_WATCH_BUS_NAME,
    HubProxy, HubService,
};
pub use perf::{PERF_BUS_NAME, PERF_OBJECT_PATH, PerfProxy, PerfService};
pub use types::{
    AudioRequest, AudioState, CaptureRequest, ClipRequest, GpuMode, HubRequest, ParseStateError, PerfState,
    PowerProfile, ReplayStatus, SystemStatus, ThemePalette,
};
pub use wall::{WALL_BUS_NAME, WALL_OBJECT_PATH, WallProxy, WallService};

/// Re-exported so dependants can build proxies without a direct `zbus` dependency.
pub use zbus;
