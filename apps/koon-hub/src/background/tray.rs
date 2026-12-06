//! The system tray icon: a StatusNotifierItem with a `com.canonical.dbusmenu`
//! menu, spoken directly over D-Bus. KDE, XFCE, Cinnamon, COSMIC and others
//! show it; GNOME needs its AppIndicator extension, and without a tray host
//! the notifications still work.

use std::collections::HashMap;

use futures::StreamExt;
use koon_i18n::Lang;
use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};
use zbus::fdo::DBusProxy;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, StructureBuilder, Value};
use zbus::{self, Connection, interface, proxy};

use super::Command;

const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ICON: &str = "org.koon.Hub";
const ATTENTION_ICON: &str = "software-update-available";

/// `(icon name, icon pixmaps, title, text)`.
type ToolTip = (String, Vec<(i32, i32, Vec<u8>)>, String, String);

const ID_INFO: i32 = 1;
const ID_OPEN: i32 = 2;
const ID_CHECK: i32 = 3;
const ID_SEPARATOR: i32 = 4;
const ID_QUIT: i32 = 5;

#[proxy(
    interface = "org.kde.StatusNotifierWatcher",
    default_service = "org.kde.StatusNotifierWatcher",
    default_path = "/StatusNotifierWatcher"
)]
trait Watcher {
    fn register_status_notifier_item(&self, service: &str) -> zbus::Result<()>;
}

/// The menu and tooltip text.
#[derive(Debug, Clone)]
pub struct Labels {
    open: &'static str,
    check: &'static str,
    quit: &'static str,
}

impl Labels {
    pub fn new(lang: Lang) -> Self {
        Self {
            open: lang.t("hub.background.tray_open"),
            check: lang.t("hub.background.tray_check"),
            quit: lang.t("hub.background.tray_quit"),
        }
    }
}

fn value<'a>(v: impl Into<Value<'a>>) -> OwnedValue {
    OwnedValue::try_from(v.into()).expect("plain values hold no file descriptors")
}

fn props(pairs: &[(&str, OwnedValue)]) -> HashMap<String, OwnedValue> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.try_clone().expect("plain value"))).collect()
}

struct Item {
    commands: UnboundedSender<Command>,
    /// Pending updates (OS + Flatpak) and the text that says so.
    pending: u32,
    tooltip: String,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn category(&self) -> &str {
        "SystemServices"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "org.koon.Hub"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "Kōon Hub"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        if self.pending > 0 { "NeedsAttention" } else { "Active" }
    }

    #[zbus(property)]
    fn window_id(&self) -> u32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ICON
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ATTENTION_ICON
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'_> {
        ObjectPath::from_static_str_unchecked(MENU_PATH)
    }

    #[zbus(property)]
    fn tool_tip(&self) -> ToolTip {
        (ICON.to_owned(), Vec::new(), "Kōon Hub".to_owned(), self.tooltip.clone())
    }

    /// A click on the icon.
    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.commands.send(Command::Open);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.commands.send(Command::Open);
    }

    /// The host draws the menu from `Menu`.
    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// `(id, properties, children)`.
type Node = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

struct Menu {
    commands: UnboundedSender<Command>,
    labels: Labels,
    /// The disabled first line ("3 updates"), while updates are pending.
    info: Option<String>,
    revision: u32,
}

impl Menu {
    fn entry(&self, id: i32) -> Option<HashMap<String, OwnedValue>> {
        let label = |text: &str| props(&[("label", value(text)), ("enabled", value(true))]);
        match id {
            ID_INFO => {
                self.info.as_deref().map(|text| props(&[("label", value(text)), ("enabled", value(false))]))
            }
            ID_OPEN => Some(label(self.labels.open)),
            ID_CHECK => Some(label(self.labels.check)),
            ID_SEPARATOR => Some(props(&[("type", value("separator"))])),
            ID_QUIT => Some(label(self.labels.quit)),
            _ => None,
        }
    }

    fn ids(&self) -> Vec<i32> {
        [ID_INFO, ID_OPEN, ID_CHECK, ID_SEPARATOR, ID_QUIT]
            .into_iter()
            .filter(|id| *id != ID_INFO || self.info.is_some())
            .collect()
    }

    fn layout(&self) -> Node {
        let children = self
            .ids()
            .into_iter()
            .filter_map(|id| {
                let leaf = StructureBuilder::new()
                    .add_field(id)
                    .add_field(self.entry(id)?)
                    .add_field(Vec::<OwnedValue>::new())
                    .build()
                    .ok()?;
                Some(value(Value::Structure(leaf)))
            })
            .collect();
        (0, props(&[("children-display", value("submenu"))]), children)
    }
}

#[interface(name = "com.canonical.dbusmenu")]
impl Menu {
    fn get_layout(&self, parent_id: i32, _depth: i32, _names: Vec<String>) -> (u32, Node) {
        if parent_id == 0 {
            (self.revision, self.layout())
        } else {
            (self.revision, (parent_id, self.entry(parent_id).unwrap_or_default(), Vec::new()))
        }
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let ids = if ids.is_empty() { self.ids() } else { ids };
        ids.into_iter().filter_map(|id| Some((id, self.entry(id)?))).collect()
    }

    fn get_property(&self, id: i32, name: &str) -> zbus::fdo::Result<OwnedValue> {
        let found = self.entry(id).and_then(|mut p| p.remove(name));
        found.ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no property {name} on item {id}")))
    }

    fn event(&self, id: i32, event_id: &str, _data: Value<'_>, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        let command = match id {
            ID_OPEN => Command::Open,
            ID_CHECK => Command::Check,
            ID_QUIT => Command::Quit,
            _ => return,
        };
        let _ = self.commands.send(command);
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(signal)]
    async fn layout_updated(emitter: &SignalEmitter<'_>, revision: u32, parent: i32) -> zbus::Result<()>;
}

/// The tray icon, once it is exported.
pub struct Tray {
    conn: Connection,
}

impl Tray {
    /// Exports the item and its menu and registers them with the tray host,
    /// now and whenever a host starts later.
    pub async fn start(
        conn: &Connection,
        commands: UnboundedSender<Command>,
        labels: Labels,
    ) -> zbus::Result<Self> {
        let server = conn.object_server();
        server.at(ITEM_PATH, Item { commands: commands.clone(), pending: 0, tooltip: String::new() }).await?;
        server.at(MENU_PATH, Menu { commands, labels, info: None, revision: 1 }).await?;

        let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        conn.request_name(name.as_str()).await?;

        let conn = conn.clone();
        let tray = Self { conn: conn.clone() };
        tokio::spawn(async move {
            if let Err(err) = keep_registered(&conn, &name).await {
                warn!("no system tray: {err}");
            }
        });
        Ok(tray)
    }

    /// Shows the pending-update state: an attention icon, a tooltip and an
    /// info line in the menu.
    pub async fn show_pending(&self, pending: u32, tooltip: String, info: Option<String>, labels: Labels) {
        if let Err(err) = self.try_show_pending(pending, tooltip, info, labels).await {
            warn!("cannot update the tray icon: {err}");
        }
    }

    async fn try_show_pending(
        &self,
        pending: u32,
        tooltip: String,
        info: Option<String>,
        labels: Labels,
    ) -> zbus::Result<()> {
        let server = self.conn.object_server();
        let item = server.interface::<_, Item>(ITEM_PATH).await?;
        {
            let mut item = item.get_mut().await;
            item.pending = pending;
            item.tooltip = tooltip;
        }
        let status = if pending > 0 { "NeedsAttention" } else { "Active" };
        Item::new_status(item.signal_emitter(), status).await?;
        Item::new_tool_tip(item.signal_emitter()).await?;

        let menu = server.interface::<_, Menu>(MENU_PATH).await?;
        let revision = {
            let mut menu = menu.get_mut().await;
            menu.info = info;
            menu.labels = labels;
            menu.revision += 1;
            menu.revision
        };
        Menu::layout_updated(menu.signal_emitter(), revision, 0).await
    }
}

/// Registers with the watcher, and again each time a new one appears (the
/// panel restarted).
async fn keep_registered(conn: &Connection, name: &str) -> zbus::Result<()> {
    let bus = DBusProxy::new(conn).await?;
    let mut owners = bus.receive_name_owner_changed_with_args(&[(0, WATCHER)]).await?;
    let register = || async {
        let watcher = WatcherProxy::new(conn).await?;
        watcher.register_status_notifier_item(name).await
    };
    match register().await {
        Ok(()) => info!("tray icon registered"),
        Err(err) => info!("no tray host yet ({err}); notifications still work"),
    }
    while let Some(change) = owners.next().await {
        if change.args().is_ok_and(|a| a.new_owner().is_some()) {
            match register().await {
                Ok(()) => info!("tray icon registered with the new tray host"),
                Err(err) => warn!("cannot register the tray icon: {err}"),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(info: Option<&str>) -> Menu {
        let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
        Menu { commands, labels: Labels::new(Lang::En), info: info.map(str::to_owned), revision: 1 }
    }

    #[test]
    fn menu_lists_the_three_actions() {
        let (_, root) = menu(None).get_layout(0, -1, Vec::new());
        assert_eq!(root.2.len(), 4, "open, check, separator, quit");
        let with_info = menu(Some("2 updates")).layout();
        assert_eq!(with_info.2.len(), 5);
        assert_eq!(menu(None).ids(), [ID_OPEN, ID_CHECK, ID_SEPARATOR, ID_QUIT]);
        assert!(menu(None).entry(ID_INFO).is_none());
    }

    #[test]
    fn clicks_become_commands() {
        let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let menu = Menu { commands, labels: Labels::new(Lang::En), info: None, revision: 1 };
        let none = Value::from(0_i32);
        menu.event(ID_OPEN, "clicked", none.clone(), 0);
        menu.event(ID_CHECK, "hovered", none.clone(), 0);
        menu.event(ID_CHECK, "clicked", none.clone(), 0);
        menu.event(ID_QUIT, "clicked", none, 0);
        assert_eq!(rx.try_recv().ok(), Some(Command::Open));
        assert_eq!(rx.try_recv().ok(), Some(Command::Check));
        assert_eq!(rx.try_recv().ok(), Some(Command::Quit));
        assert!(rx.try_recv().is_err());
    }
}
