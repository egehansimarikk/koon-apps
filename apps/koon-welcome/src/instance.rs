//! One window per session: a second start brings the first one forward.

use futures::{Stream, StreamExt, stream};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tracing::warn;
use zbus::Connection;
use zbus::fdo::RequestNameFlags;

pub const BUS_NAME: &str = "org.koon.Welcome";
const OBJECT_PATH: &str = "/org/koon/Welcome";

struct Service(UnboundedSender<()>);

#[zbus::interface(name = "org.koon.Welcome")]
impl Service {
    /// Brings the window forward.
    fn activate(&self) {
        let _ = self.0.send(());
    }
}

/// Asks a running window to come forward; `false` if none answered.
pub async fn activate_running() -> bool {
    let Ok(session) = Connection::session().await else { return false };
    session.call_method(Some(BUS_NAME), OBJECT_PATH, Some(BUS_NAME), "Activate", &()).await.is_ok()
}

type Serving = Option<(Connection, UnboundedReceiver<()>)>;

/// Owns the name while the window is open, and yields each request to come
/// forward. Without a session bus it yields nothing.
pub fn serve() -> impl Stream<Item = ()> + Send + 'static {
    stream::once(async {
        let (tx, rx) = unbounded_channel();
        match own(tx).await {
            Ok(connection) => Some((connection, rx)),
            Err(err) => {
                warn!("cannot own {BUS_NAME}: {err}");
                None
            }
        }
    })
    .flat_map(|serving: Serving| {
        stream::unfold(serving, |serving| async move {
            let (connection, mut rx) = serving?;
            rx.recv().await?;
            Some(((), Some((connection, rx))))
        })
    })
}

async fn own(tx: UnboundedSender<()>) -> zbus::Result<Connection> {
    let connection =
        zbus::connection::Builder::session()?.serve_at(OBJECT_PATH, Service(tx))?.build().await?;
    connection.request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into()).await?;
    Ok(connection)
}
