//! `org.koon.Perf`: power profile and GPU mode, served by `koon-perf`.

use zbus::object_server::SignalEmitter;
use zbus::{interface, proxy};

use crate::types::{GpuMode, PerfState, PowerProfile};

pub const PERF_BUS_NAME: &str = "org.koon.Perf";
pub const PERF_OBJECT_PATH: &str = "/org/koon/Perf";

/// Server-side object exported by `koon-perf`.
#[derive(Debug, Default)]
pub struct PerfService {
    pub(crate) state: PerfState,
}

impl PerfService {
    pub fn new(state: PerfState) -> Self {
        Self { state }
    }
}

#[interface(name = "org.koon.Perf")]
impl PerfService {
    /// Returns the full state in one round-trip.
    async fn get_state(&self) -> PerfState {
        self.state
    }

    #[zbus(property)]
    async fn active_profile(&self) -> PowerProfile {
        self.state.profile
    }

    #[zbus(property)]
    async fn gpu_mode(&self) -> GpuMode {
        self.state.gpu_mode
    }

    /// `true` when a GPU mode switch needs a logout/reboot to take effect.
    #[zbus(property)]
    async fn action_required(&self) -> bool {
        self.state.action_required
    }

    #[zbus(signal)]
    pub async fn profile_changed(emitter: &SignalEmitter<'_>, profile: PowerProfile) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn gpu_mode_switched(
        emitter: &SignalEmitter<'_>,
        mode: GpuMode,
        action_required: bool,
    ) -> zbus::Result<()>;
}

/// Client proxy, e.g. for `koon-panel`.
#[proxy(interface = "org.koon.Perf", default_service = "org.koon.Perf", default_path = "/org/koon/Perf")]
pub trait Perf {
    fn get_state(&self) -> zbus::Result<PerfState>;

    #[zbus(property)]
    fn active_profile(&self) -> zbus::Result<PowerProfile>;

    #[zbus(property)]
    fn gpu_mode(&self) -> zbus::Result<GpuMode>;

    #[zbus(property)]
    fn action_required(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn profile_changed(&self, profile: PowerProfile) -> zbus::Result<()>;

    #[zbus(signal)]
    fn gpu_mode_switched(&self, mode: GpuMode, action_required: bool) -> zbus::Result<()>;
}
