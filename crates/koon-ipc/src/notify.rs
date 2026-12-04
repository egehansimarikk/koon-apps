//! Desktop notifications through `org.freedesktop.Notifications`, which every
//! supported desktop provides. Talking to it directly avoids depending on
//! `notify-send` being installed.

use std::collections::HashMap;

use futures::StreamExt;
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

/// A notification with buttons, for [`notify_and_wait`].
#[derive(Debug, Clone, Copy)]
pub struct Notice<'a> {
    /// The name shown as the sender.
    pub app_name: &'a str,
    /// Desktop file id (`org.koon.X`), so the desktop shows the app's icon.
    pub app_id: &'a str,
    pub icon: &'a str,
    pub summary: &'a str,
    /// Plain text; markup is escaped.
    pub body: &'a str,
    /// `(key, label)` per button.
    pub actions: &'a [(&'a str, &'a str)],
    /// Milliseconds; `-1` lets the server decide, `0` never expires.
    pub timeout_ms: i32,
}

/// Shows `notice` and waits until one of its buttons is pressed (its key) or
/// it is closed (`None`). Some notification servers do not show buttons:
/// offer the same action somewhere else too.
pub async fn notify_and_wait(notice: &Notice<'_>) -> zbus::Result<Option<String>> {
    send_and_wait(notice, None).await
}

/// [`notify_and_wait`] with critical urgency: desktops keep it on screen, even
/// over a full-screen program, until it is dismissed.
pub async fn notify_critical_and_wait(notice: &Notice<'_>) -> zbus::Result<Option<String>> {
    send_and_wait(notice, Some(URGENCY_CRITICAL)).await
}

async fn send_and_wait(notice: &Notice<'_>, urgency: Option<u8>) -> zbus::Result<Option<String>> {
    let conn = Connection::session().await?;
    let proxy = NotificationsProxy::new(&conn).await?;
    // One stream for both signals, so they arrive in the order sent: a
    // button press sends ActionInvoked, then NotificationClosed at once.
    // Subscribe before sending, so a quick click is not missed.
    let mut signals = proxy.inner().receive_all_signals().await?;

    let actions: Vec<&str> = notice.actions.iter().flat_map(|(key, label)| [*key, *label]).collect();
    let mut hints = HashMap::from([("desktop-entry", Value::from(notice.app_id))]);
    if let Some(urgency) = urgency {
        hints.insert("urgency", Value::from(urgency));
    }
    let id = proxy
        .notify(
            notice.app_name,
            0,
            notice.icon,
            notice.summary,
            &escape_markup(notice.body),
            &actions,
            hints,
            notice.timeout_ms,
        )
        .await?;

    while let Some(message) = signals.next().await {
        let header = message.header();
        match header.member().map(|m| m.as_str()) {
            Some("ActionInvoked") => {
                if let Ok((event_id, key)) = message.body().deserialize::<(u32, String)>()
                    && event_id == id
                {
                    return Ok(Some(key));
                }
            }
            Some("NotificationClosed") => {
                if let Ok((event_id, _reason)) = message.body().deserialize::<(u32, u32)>()
                    && event_id == id
                {
                    return Ok(None);
                }
            }
            _ => {}
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_escaped() {
        assert_eq!(escape_markup("a <b> & c"), "a &lt;b&gt; &amp; c");
    }
}
