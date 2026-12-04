//! Change notifications for systemd units, on either the system or the user
//! manager. Callers read the actual state themselves; this only says "one of
//! these units changed".

use std::collections::HashSet;

use futures::{Stream, StreamExt};
use zbus::message::Type;
use zbus::{Connection, MatchRule, MessageStream, proxy};

const UNIT_PATH_PREFIX: &str = "/org/freedesktop/systemd1/unit";

#[proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1"
)]
trait SystemdManager {
    /// Without a subscriber systemd does not emit unit signals.
    fn subscribe(&self) -> zbus::Result<()>;
}

/// The D-Bus object path of a unit (`sd_bus_path_encode` escaping).
pub fn unit_object_path(unit: &str) -> String {
    let mut path = format!("{UNIT_PATH_PREFIX}/");
    for (i, byte) in unit.bytes().enumerate() {
        if byte.is_ascii_alphabetic() || (i > 0 && byte.is_ascii_digit()) {
            path.push(char::from(byte));
        } else {
            path.push_str(&format!("_{byte:02x}"));
        }
    }
    path
}

/// Yields once for every property change of one of `units` on `conn`'s
/// systemd manager.
pub async fn unit_changes(
    conn: &Connection,
    units: &[String],
) -> zbus::Result<impl Stream<Item = ()> + Send + Unpin + 'static> {
    SystemdManagerProxy::new(conn).await?.subscribe().await?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface("org.freedesktop.DBus.Properties")?
        .member("PropertiesChanged")?
        .path_namespace(UNIT_PATH_PREFIX)?
        .build();
    let stream = MessageStream::for_match_rule(rule, conn, None).await?;
    let wanted: HashSet<String> = units.iter().map(|u| unit_object_path(u)).collect();
    Ok(Box::pin(stream.filter_map(move |message| {
        let hit =
            message.ok().is_some_and(|m| m.header().path().is_some_and(|p| wanted.contains(p.as_str())));
        std::future::ready(hit.then_some(()))
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_paths_are_escaped_like_systemd() {
        assert_eq!(
            unit_object_path("bluetooth.service"),
            "/org/freedesktop/systemd1/unit/bluetooth_2eservice"
        );
        assert_eq!(
            unit_object_path("pipewire-pulse.service"),
            "/org/freedesktop/systemd1/unit/pipewire_2dpulse_2eservice"
        );
        assert_eq!(unit_object_path("1a.service"), "/org/freedesktop/systemd1/unit/_31a_2eservice");
    }
}
