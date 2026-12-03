//! `koon-clip --daemon`: records clipboard history and owns `org.koon.Clip`,
//! opening and closing the popup on `Toggle` / `Show` / `Hide`.

use std::time::{Duration, Instant};

use futures::StreamExt;
use koon_ipc::{CLIP_BUS_NAME, CLIP_POPUP_BUS_NAME, ClipHandle, ClipRequest};
use tokio::signal::unix::{SignalKind, signal};
use tracing::{error, info, warn};

use crate::recorder::{self, RecordEvent};
use crate::store::Store;
use crate::watcher;

/// A popup spawned this recently counts as open even before it registered
/// its bus name, so a double-tapped hotkey does not open two windows.
const SPAWN_GRACE: Duration = Duration::from_millis(1500);

/// Starts the popup window as a separate process.
pub fn spawn_popup() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate koon-clip: {e}"))?;
    let exe = exe.to_str().ok_or("koon-clip path is not valid UTF-8")?;
    koon_sys::spawn_detached(exe, &[]).map(|_| ()).map_err(|e| e.to_string())
}

#[derive(Default)]
struct Popup {
    spawned_at: Option<Instant>,
}

impl Popup {
    async fn is_open(&self) -> bool {
        koon_ipc::name_has_owner(CLIP_POPUP_BUS_NAME).await
            || self.spawned_at.is_some_and(|t| t.elapsed() < SPAWN_GRACE)
    }

    async fn handle(&mut self, request: ClipRequest) {
        let open = self.is_open().await;
        let result = match (request, open) {
            (ClipRequest::Toggle | ClipRequest::Hide, true) => {
                self.spawned_at = None;
                koon_ipc::request_clip_at(CLIP_POPUP_BUS_NAME, ClipRequest::Hide)
                    .await
                    .map_err(|e| e.to_string())
            }
            (ClipRequest::Show, true) => koon_ipc::request_clip_at(CLIP_POPUP_BUS_NAME, ClipRequest::Show)
                .await
                .map_err(|e| e.to_string()),
            (ClipRequest::Toggle | ClipRequest::Show, false) => {
                self.spawned_at = Some(Instant::now());
                spawn_popup()
            }
            (ClipRequest::Hide, false) => Ok(()),
        };
        if let Err(err) = result {
            // The popup may have closed in between; that is fine.
            warn!("popup {request:?}: {err}");
        }
    }
}

/// Runs until SIGINT/SIGTERM. Returns the process exit code.
pub async fn run() -> i32 {
    if koon_ipc::name_has_owner(CLIP_BUS_NAME).await {
        eprintln!("koon-clip: the clipboard daemon (or a popup recording history) is already running");
        return 0;
    }
    if !watcher::available() {
        eprintln!("koon-clip: wl-clipboard is not installed (needs wl-paste and wl-copy)");
        return 1;
    }

    let store = Store::open_default();
    let (ipc, mut requests) = ClipHandle::serve(store.load().len() as u32).await;
    if !ipc.is_active() {
        warn!("org.koon.Clip is unavailable; `koon-clip --toggle` will open the popup directly");
    }
    let mut ipc_open = ipc.is_active();
    let mut popup = Popup::default();
    let mut records = Box::pin(recorder::record(store.clone()));
    info!("recording clipboard history to {}", store.dir().display());

    let (Ok(mut sigterm), Ok(mut sigint)) =
        (signal(SignalKind::terminate()), signal(SignalKind::interrupt()))
    else {
        eprintln!("koon-clip: cannot install signal handlers");
        return 1;
    };

    loop {
        tokio::select! {
            event = records.next() => match event {
                Some(RecordEvent::Recorded { entries }) => ipc.publish_changed(entries as u32).await,
                Some(RecordEvent::Polling(reason)) => {
                    warn!("{reason}; polling the clipboard every second instead");
                }
                Some(RecordEvent::Error(err)) => error!("clipboard: {err}"),
                None => break,
            },
            req = requests.recv(), if ipc_open => match req {
                Some(request) => popup.handle(request).await,
                None => ipc_open = false,
            },
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        }
    }
    0
}
