//! `koon-capture --daemon`: headless replay-buffer owner exporting `org.koon.Capture`.

use std::time::Duration;

use koon_ipc::{CaptureHandle, CaptureRequest, ReplayStatus};
use tokio::signal::unix::{SignalKind, signal};
use tracing::{error, info, warn};

use crate::cli::REPLAY_LENGTHS;
use crate::replay::{self, Backend, Recorder, ReplayConfig};
use crate::shot::{self, Tools};

const HEALTH_INTERVAL: Duration = Duration::from_secs(2);

struct Daemon {
    ipc: CaptureHandle,
    backend: Option<Backend>,
    recorder: Option<Recorder>,
    status: ReplayStatus,
    tools: Tools,
}

impl Daemon {
    async fn publish(&self) {
        self.ipc.publish_status(self.status.clone()).await;
    }

    async fn start(&mut self, seconds: u32) -> Result<(), String> {
        if !REPLAY_LENGTHS.contains(&seconds) {
            return Err(format!("unsupported replay length {seconds}s"));
        }
        let backend =
            self.backend.ok_or("no replay backend: install gpu-screen-recorder (or wf-recorder + ffmpeg)")?;
        if let Some(rec) = self.recorder.as_mut()
            && rec.alive()
            && rec.cfg.seconds == seconds
        {
            return Ok(());
        }
        if let Some(old) = self.recorder.take() {
            old.stop().await;
        }
        let result = Recorder::start(backend, ReplayConfig::new(seconds)).await;
        match result {
            Ok(rec) => {
                info!("replay buffer running: {} s via {}", seconds, backend.name());
                self.recorder = Some(rec);
                self.status.active = true;
                self.status.seconds = seconds;
                self.publish().await;
                Ok(())
            }
            Err(err) => {
                self.status.active = false;
                self.publish().await;
                Err(err)
            }
        }
    }

    async fn stop(&mut self) {
        if let Some(rec) = self.recorder.take() {
            rec.stop().await;
            info!("replay buffer stopped");
        }
        self.status.active = false;
        self.publish().await;
    }

    async fn save(&mut self) {
        let Some(rec) = &self.recorder else {
            warn!("save requested but the replay buffer is not running");
            return;
        };
        match rec.save().await {
            Ok(path) => {
                let path = path.to_string_lossy().into_owned();
                info!("replay saved to {path}");
                self.status.last_clip = path.clone();
                self.ipc.publish_saved(&path).await;
                shot::notify(self.tools, "Replay saved", &path).await;
            }
            Err(err) => {
                error!("saving replay failed: {err}");
                shot::notify(self.tools, "Saving replay failed", &err).await;
            }
        }
    }

    async fn check_health(&mut self) {
        if let Some(rec) = self.recorder.as_mut()
            && !rec.alive()
        {
            warn!("{} exited unexpectedly", rec.backend.name());
            self.recorder = None;
            self.status.active = false;
            self.publish().await;
            shot::notify(self.tools, "Replay buffer stopped", "The recorder exited unexpectedly.").await;
        }
    }
}

/// Runs until SIGINT/SIGTERM. Returns the process exit code.
pub async fn run(initial: Option<u32>) -> i32 {
    if replay::status().await.is_some() {
        // Another daemon owns the service; hand the request over.
        if let Some(seconds) = initial
            && let Err(err) = replay::control(CaptureRequest::StartReplay(seconds)).await
        {
            eprintln!("koon-capture: {err}");
            return 1;
        }
        eprintln!("koon-capture: the replay daemon is already running");
        return 0;
    }

    let backend = Backend::detect();
    let status = ReplayStatus {
        backend: backend.map(|b| b.name().to_owned()).unwrap_or_default(),
        ..ReplayStatus::default()
    };
    let (ipc, mut requests) = CaptureHandle::serve(status.clone()).await;
    if !ipc.is_active() {
        warn!("org.koon.Capture is unavailable; only SIGUSR1 can save replays");
    }
    let mut ipc_open = ipc.is_active();
    let mut daemon = Daemon { ipc, backend, recorder: None, status, tools: Tools::detect() };

    if let Some(seconds) = initial
        && let Err(err) = daemon.start(seconds).await
    {
        eprintln!("koon-capture: {err}");
        shot::notify(daemon.tools, "Replay buffer failed to start", &err).await;
        if !ipc_open {
            return 1;
        }
    }

    let (Ok(mut sigterm), Ok(mut sigint), Ok(mut sigusr1)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::user_defined1()),
    ) else {
        eprintln!("koon-capture: cannot install signal handlers");
        return 1;
    };
    let mut health = tokio::time::interval(HEALTH_INTERVAL);

    loop {
        tokio::select! {
            req = requests.recv(), if ipc_open => match req {
                Some(CaptureRequest::SaveReplay) => daemon.save().await,
                Some(CaptureRequest::StartReplay(seconds)) => {
                    if let Err(err) = daemon.start(seconds).await {
                        error!("{err}");
                        shot::notify(daemon.tools, "Replay buffer failed to start", &err).await;
                    }
                }
                Some(CaptureRequest::StopReplay) => daemon.stop().await,
                None => ipc_open = false,
            },
            _ = sigusr1.recv() => daemon.save().await,
            _ = health.tick() => daemon.check_health().await,
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        }
    }
    daemon.stop().await;
    0
}
