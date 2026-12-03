//! Turns clipboard changes into history entries.
//!
//! Used by `koon-clip --daemon` and by a popup that runs without a daemon.

use std::time::Duration;

use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use tracing::debug;

use crate::store::{Store, now_unix};
use crate::watcher::{self, Fetched, WatchEvent};

/// Polling period once `wl-paste --watch` is unavailable.
const POLL_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordEvent {
    /// The history was updated; it now has `entries` entries.
    Recorded {
        entries: usize,
    },
    /// Change notifications stopped; the recorder now polls.
    Polling(String),
    Error(String),
}

struct State {
    store: Store,
    watch: Option<BoxStream<'static, WatchEvent>>,
    last_hash: Option<u64>,
    reported_error: bool,
}

/// Records the clipboard until dropped.
pub fn record(store: Store) -> impl Stream<Item = RecordEvent> + Send + 'static {
    let state =
        State { store, watch: Some(watcher::changes().boxed()), last_hash: None, reported_error: false };
    futures::stream::unfold(state, |mut st| async move {
        loop {
            let polling = match st.watch.as_mut() {
                Some(watch) => match watch.next().await {
                    Some(WatchEvent::Changed { sensitive: true, .. }) => {
                        debug!("skipping a selection flagged as sensitive");
                        continue;
                    }
                    Some(WatchEvent::Changed { cleared: true, .. }) => continue,
                    Some(WatchEvent::Changed { .. }) => false,
                    Some(WatchEvent::Ended(reason)) => {
                        st.watch = None;
                        return Some((RecordEvent::Polling(reason), st));
                    }
                    None => {
                        st.watch = None;
                        return Some((RecordEvent::Polling("wl-paste --watch ended".into()), st));
                    }
                },
                None => {
                    tokio::time::sleep(POLL_INTERVAL).await;
                    true
                }
            };
            if let Some(event) = capture(&mut st, polling).await {
                return Some((event, st));
            }
        }
    })
}

async fn capture(st: &mut State, polling: bool) -> Option<RecordEvent> {
    let captured = match watcher::fetch().await {
        Ok(Fetched::Content(c)) => c,
        Ok(Fetched::Sensitive) => {
            debug!("skipping sensitive clipboard content");
            return None;
        }
        Ok(Fetched::Empty | Fetched::Unsupported) => return None,
        Err(err) => {
            // Report once; polling would otherwise repeat it every second.
            if std::mem::replace(&mut st.reported_error, true) {
                return None;
            }
            return Some(RecordEvent::Error(err.to_string()));
        }
    };
    st.reported_error = false;
    let hash = captured.hash();
    // While polling, an unchanged selection is not a new copy.
    if polling && st.last_hash == Some(hash) {
        return None;
    }
    st.last_hash = Some(hash);
    let store = st.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        store.ingest(captured, now_unix()).map(|o| o.map(|_| store.load().len()))
    })
    .await;
    match result {
        Ok(Ok(Some(entries))) => Some(RecordEvent::Recorded { entries }),
        Ok(Ok(None)) => None,
        Ok(Err(err)) => Some(RecordEvent::Error(format!("saving history: {err}"))),
        Err(err) => Some(RecordEvent::Error(err.to_string())),
    }
}
