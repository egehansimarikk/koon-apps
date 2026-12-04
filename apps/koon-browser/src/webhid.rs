//! WebHID devices the user cannot open.
//!
//! Chromium's chooser lists every HID device, but opening one fails with
//! `NotAllowedError` when the user has no read and write access to its
//! `/dev/hidraw*` node. Kōon OS grants access to common keyboards and mice
//! with udev rules; for any other device, Kōon Hub adds a rule after asking.
//!
//! 1. Renderer: [`inject`] wraps `HIDDevice.prototype.open` in each new
//!    JavaScript context, before page scripts run. A `NotAllowedError`
//!    sends [`MESSAGE`] with the device's vendor and product ID.
//! 2. Browser: [`denied`] trusts nothing in that message. It checks that a
//!    device with those IDs is connected and that its nodes are not
//!    accessible, then shows a notification (at most once per device per
//!    [`QUIET_PERIOD`]) whose button starts `koon-hub --webhid-access`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use cef::*;
use koon_sys::hidraw::{self, DeviceId};

use crate::paths::APP_ID;

/// The process message from renderer to browser: two ints, vendor and product.
pub const MESSAGE: &str = "koon.webhid.denied";

/// How long one device stays quiet after its notification.
const QUIET_PERIOD: Duration = Duration::from_secs(10 * 60);

/// The temporary global through which the injected script gets the reporter.
const REPORTER: &str = "__koonHidDenied";

/// Takes the reporter off the global object at once, so pages never see it.
/// Chromium adds secure-context interfaces such as `HIDDevice` only after
/// `on_context_created`, so the wrapping waits for a microtask; that still
/// runs before the page's first script. Wrapping keeps `open`'s result and
/// errors.
const INJECT_JS: &str = r#"(() => {
  const report = globalThis.__koonHidDenied;
  delete globalThis.__koonHidDenied;
  if (typeof report !== 'function') return;
  const wrap = () => {
    if (typeof HIDDevice === 'undefined') return false;
    const nativeOpen = HIDDevice.prototype.open;
    Object.defineProperty(HIDDevice.prototype, 'open', {
      value: async function open() {
        try {
          return await nativeOpen.call(this);
        } catch (e) {
          if (e && e.name === 'NotAllowedError') report(this.vendorId, this.productId);
          throw e;
        }
      },
      writable: true,
      configurable: true,
    });
    return true;
  };
  queueMicrotask(() => wrap() || setTimeout(wrap, 0));
})();"#;

// --- Renderer process ---

wrap_render_process_handler! {
    pub struct KoonRenderProcess;

    impl RenderProcessHandler {
        fn on_context_created(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            context: Option<&mut V8Context>,
        ) {
            if let Some(context) = context {
                inject(context);
            }
        }
    }
}

/// Wraps `HIDDevice.prototype.open` in `context`. Contexts without WebHID
/// (insecure origins, for example) are left as they are.
fn inject(context: &mut V8Context) {
    let Some(global) = context.global() else { return };
    let mut handler = HidDeniedHandler::new();
    let Some(mut function) = v8_value_create_function(Some(&CefString::from(REPORTER)), Some(&mut handler))
    else {
        return;
    };
    let hidden = V8Propertyattribute::from(sys::cef_v8_propertyattribute_t::V8_PROPERTY_ATTRIBUTE_DONTENUM);
    if global.set_value_bykey(Some(&CefString::from(REPORTER)), Some(&mut function), hidden) != 1 {
        return;
    }
    let mut result = None;
    let mut exception = None;
    let ok = context.eval(
        Some(&CefString::from(INJECT_JS)),
        Some(&CefString::from("koon://webhid.js")),
        1,
        Some(&mut result),
        Some(&mut exception),
    );
    if ok != 1 {
        // The script deletes the global first; make sure it is gone anyway.
        global.delete_value_bykey(Some(&CefString::from(REPORTER)));
    }
}

wrap_v8_handler! {
    struct HidDeniedHandler;

    impl V8Handler {
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> i32 {
            let id = arguments.and_then(|args| match args {
                [Some(vendor), Some(product)] => Some(DeviceId::new(as_u16(vendor)?, as_u16(product)?)),
                _ => None,
            });
            if let Some(id) = id {
                send_denied(id);
            }
            1
        }
    }
}

fn as_u16(value: &V8Value) -> Option<u16> {
    (value.is_int() == 1).then(|| u16::try_from(value.int_value()).ok()).flatten()
}

fn send_denied(id: DeviceId) {
    let Some(frame) = v8_context_get_current_context().and_then(|c| c.frame()) else { return };
    let Some(mut message) = process_message_create(Some(&CefString::from(MESSAGE))) else { return };
    let Some(args) = message.argument_list() else { return };
    args.set_int(0, i32::from(id.vendor));
    args.set_int(1, i32::from(id.product));
    frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
}

// --- Browser process ---

/// Reads [`MESSAGE`]'s arguments. Anything else is `None`.
pub fn parse_message(message: &ProcessMessage) -> Option<DeviceId> {
    if CefString::from(&message.name()).to_string() != MESSAGE {
        return None;
    }
    let args = message.argument_list()?;
    if args.size() != 2 {
        return None;
    }
    let part = |i| u16::try_from(args.int(i)).ok();
    Some(DeviceId::new(part(0)?, part(1)?))
}

thread_local! {
    /// When each device last got a notification (browser UI thread only).
    static LAST_NOTICE: RefCell<HashMap<DeviceId, Instant>> = RefCell::new(HashMap::new());
}

fn is_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.duration_since(last) >= QUIET_PERIOD)
}

/// A page failed to open `id`. Called on the browser UI thread.
pub fn denied(id: DeviceId) {
    let now = Instant::now();
    let due = LAST_NOTICE.with_borrow_mut(|last| {
        let due = is_due(last.get(&id).copied(), now);
        if due {
            last.insert(id, now);
        }
        due
    });
    if !due {
        return;
    }
    // sysfs reads and D-Bus stay off the UI thread.
    let spawned = std::thread::Builder::new().name("koon-webhid".into()).spawn(move || offer_access(id));
    if let Err(err) = spawned {
        tracing::warn!("could not start the WebHID notification thread: {err}");
    }
}

/// Notifies when `id` is connected but not accessible, and starts Kōon Hub
/// when the user presses the button.
fn offer_access(id: DeviceId) {
    let nodes = hidraw::nodes_of(id);
    if nodes.is_empty() || nodes.iter().any(|n| hidraw::is_accessible(&n.node)) {
        // Not connected, or the error had another cause (another program
        // holds it, the device refused): nothing a udev rule fixes.
        tracing::info!("WebHID: {id} was refused, but there is no access problem to fix");
        return;
    }
    let name = nodes.iter().map(|n| n.name.as_str()).find(|n| !n.is_empty()).unwrap_or("");
    let text = Text::detect();
    let body = text.body(name, id);
    let actions = [(GRANT_ACTION, text.grant)];
    let notice = koon_ipc::notify::Notice {
        app_name: text.app_name,
        app_id: APP_ID,
        icon: "input-keyboard",
        summary: text.summary,
        body: &body,
        actions: &actions,
        // Stays until clicked or dismissed. An expired notification counts
        // as closed, which ends the wait, so its button would do nothing.
        timeout_ms: 0,
    };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => return tracing::warn!("WebHID: no async runtime: {err}"),
    };
    tracing::info!("WebHID: no access to {id}; offering to grant it");
    match runtime.block_on(koon_ipc::notify::notify_and_wait(&notice)) {
        Ok(Some(action)) if action == GRANT_ACTION => {
            let arg = id.to_string();
            match koon_sys::spawn_detached("koon-hub", &["--webhid-access", &arg]) {
                Ok(_) => tracing::info!("WebHID: started koon-hub --webhid-access {id}"),
                Err(err) => tracing::warn!("WebHID: could not start Kōon Hub: {err}"),
            }
        }
        Ok(_) => tracing::info!("WebHID: the notification for {id} was dismissed"),
        Err(err) => tracing::warn!("WebHID: notification failed: {err}"),
    }
}

const GRANT_ACTION: &str = "grant";

/// Notification text, English or Turkish until the shared catalogs land.
struct Text {
    app_name: &'static str,
    summary: &'static str,
    grant: &'static str,
    turkish: bool,
}

impl Text {
    fn detect() -> Self {
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
        let turkish = locale.as_deref().and_then(|l| l.split(['_', '.', '@', '-']).next()) == Some("tr");
        Self::new(turkish)
    }

    fn new(turkish: bool) -> Self {
        if turkish {
            Self {
                app_name: "Kōon Tarayıcı",
                summary: "Cihaza erişim izni yok",
                grant: "Erişim ver",
                turkish,
            }
        } else {
            Self {
                app_name: "Kōon Browser",
                summary: "No permission to use this device",
                grant: "Grant access",
                turkish,
            }
        }
    }

    fn body(&self, name: &str, id: DeviceId) -> String {
        let device = if name.is_empty() { id.to_string() } else { format!("{name} ({id})") };
        if self.turkish {
            format!(
                "Bir site {device} cihazını açmak istedi, ancak oturumunuzun bu cihaza erişimi yok. Erişim verdikten sonra sitede tekrar bağlanın."
            )
        } else {
            format!(
                "A site tried to open {device}, but your session has no access to it. After granting access, connect again in the site."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit() {
        let now = Instant::now();
        assert!(is_due(None, now));
        assert!(!is_due(Some(now), now + Duration::from_secs(60)));
        assert!(is_due(Some(now), now + QUIET_PERIOD));
    }

    #[test]
    fn notification_text() {
        let id = DeviceId::new(0x2808, 0x0102);
        assert!(Text::new(false).body("", id).contains("open 2808:0102,"));
        assert!(Text::new(false).body("Pad", id).contains("open Pad (2808:0102),"));
        assert!(Text::new(true).body("Pad", id).contains("Pad (2808:0102) cihazını"));
    }

    #[test]
    fn script_hides_the_reporter() {
        assert!(INJECT_JS.contains(&format!("delete globalThis.{REPORTER}")));
    }
}
