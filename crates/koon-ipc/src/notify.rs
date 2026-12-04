//! Desktop notifications through `org.freedesktop.Notifications`, which every
//! supported desktop provides. Talking to it directly avoids depending on
//! `notify-send` being installed.

use std::collections::HashMap;

use zbus::zvariant::Value;
use zbus::{Connection, proxy};

#[proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
}

/// Urgency level `critical`: desktops keep these until dismissed.
const URGENCY_CRITICAL: u8 = 2;

/// Notification servers may interpret markup in the body.
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Shows a critical error notification and returns its id.
pub async fn notify_error(app_id: &str, summary: &str, body: &str) -> zbus::Result<u32> {
    let conn = Connection::session().await?;
    let hints =
        HashMap::from([("urgency", Value::from(URGENCY_CRITICAL)), ("desktop-entry", Value::from(app_id))]);
    NotificationsProxy::new(&conn)
        .await?
        .notify("Kōon Hub", 0, "dialog-error", summary, &escape_markup(body), &[], hints, 0)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_escaped() {
        assert_eq!(escape_markup("a <b> & c"), "a &lt;b&gt; &amp; c");
    }
}
