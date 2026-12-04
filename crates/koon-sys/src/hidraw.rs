//! hidraw devices, which WebHID opens, and the udev rule that gives the
//! logged-in user access to one of them.
//!
//! Kōon OS ships vendor rules for common configurable keyboards and mice
//! (`/etc/udev/rules.d/99-webhid.rules`). For any other device, Kōon Hub adds
//! one line per device to [`USER_RULES_FILE`], after the user confirms.

use std::fmt;
use std::path::{Path, PathBuf};

/// Rules added by Kōon Hub. Numbered below systemd's `73-seat-late.rules`,
/// which applies the `uaccess` tag (an ACL for the active session's user).
/// `/etc` is kept across OS image updates.
pub const USER_RULES_FILE: &str = "/etc/udev/rules.d/70-koon-webhid-user.rules";

/// Where the kernel lists hidraw devices.
pub const SYS_CLASS_HIDRAW: &str = "/sys/class/hidraw";

const RULES_HEADER: &str = "\
# Kōon OS: WebHID access granted with Kōon Hub (koon-hub --webhid-access).
# One line per device. The active session's user gets read and write access
# to its hidraw nodes, so programs in that session can read and reconfigure it.
# Remove a line and run 'udevadm control --reload' to take access back.
";

/// A USB or Bluetooth vendor and product ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId {
    pub vendor: u16,
    pub product: u16,
}

impl DeviceId {
    pub const fn new(vendor: u16, product: u16) -> Self {
        Self { vendor, product }
    }

    /// Parses exactly `VVVV:PPPP` (four hex digits each, any case). This is
    /// the form a privileged helper accepts, so nothing looser is allowed.
    pub fn parse(s: &str) -> Option<Self> {
        let (vendor, product) = s.split_once(':')?;
        let hex4 = |p: &str| {
            (p.len() == 4 && p.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| u16::from_str_radix(p, 16).ok())
                .flatten()
        };
        Some(Self { vendor: hex4(vendor)?, product: hex4(product)? })
    }
}

/// `vvvv:pppp`, as `lsusb` prints it.
impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04x}:{:04x}", self.vendor, self.product)
    }
}

/// One `/dev/hidrawN` node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidrawNode {
    pub node: PathBuf,
    pub id: DeviceId,
    /// The name the device reports (`HID_NAME`), possibly empty.
    pub name: String,
}

/// Parses a hidraw parent's `uevent`: `HID_ID=BBBB:VVVVVVVV:PPPPPPPP` and
/// `HID_NAME=...`.
pub fn parse_uevent(text: &str) -> Option<(DeviceId, String)> {
    let mut id = None;
    let mut name = String::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("HID_ID=") {
            let mut parts = value.split(':').skip(1).map(|p| u32::from_str_radix(p, 16).ok());
            let (vendor, product) = (parts.next()??, parts.next()??);
            id = Some(DeviceId::new(u16::try_from(vendor).ok()?, u16::try_from(product).ok()?));
        } else if let Some(value) = line.strip_prefix("HID_NAME=") {
            name = value.trim().to_owned();
        }
    }
    id.map(|id| (id, name))
}

/// The hidraw nodes under `sys_class` (normally [`SYS_CLASS_HIDRAW`]),
/// sorted by node.
pub fn scan(sys_class: &Path) -> Vec<HidrawNode> {
    let Ok(entries) = std::fs::read_dir(sys_class) else {
        return Vec::new();
    };
    let mut nodes: Vec<HidrawNode> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let uevent = std::fs::read_to_string(entry.path().join("device/uevent")).ok()?;
            let (id, name) = parse_uevent(&uevent)?;
            Some(HidrawNode { node: Path::new("/dev").join(entry.file_name()), id, name })
        })
        .collect();
    nodes.sort_by(|a, b| a.node.cmp(&b.node));
    nodes
}

/// The connected device's nodes.
pub fn nodes_of(id: DeviceId) -> Vec<HidrawNode> {
    scan(Path::new(SYS_CLASS_HIDRAW)).into_iter().filter(|n| n.id == id).collect()
}

/// Whether this process can open `node` for reading and writing, as WebHID
/// does. Opening a hidraw node sends nothing to the device.
pub fn is_accessible(node: &Path) -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open(node).is_ok()
}

/// The udev rule line for `id`. `KERNELS` matches the HID parent device,
/// named `BUS:VVVV:PPPP.N` with upper-case hex, over USB and Bluetooth.
pub fn rule_line(id: DeviceId) -> String {
    format!(r#"SUBSYSTEM=="hidraw", KERNELS=="*:{:04X}:{:04X}.*", TAG+="uaccess""#, id.vendor, id.product)
}

/// The rules file with `id` added, or `None` when it is already there.
pub fn add_rule(existing: &str, id: DeviceId) -> Option<String> {
    let line = rule_line(id);
    if existing.lines().any(|l| l.trim() == line) {
        return None;
    }
    let mut out = if existing.trim().is_empty() { RULES_HEADER.to_owned() } else { existing.to_owned() };
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&line);
    out.push('\n');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_parsing_is_strict() {
        assert_eq!(DeviceId::parse("28e9:3256"), Some(DeviceId::new(0x28e9, 0x3256)));
        assert_eq!(DeviceId::parse("373B:1085"), Some(DeviceId::new(0x373b, 0x1085)));
        for bad in
            ["28e9:325", "28e9-3256", "28e9:3256:1", " 28e9:3256", "+8e9:3256", "", "zzzz:0000", "28e9:"]
        {
            assert_eq!(DeviceId::parse(bad), None, "{bad:?}");
        }
        assert_eq!(DeviceId::new(0x373b, 0x1085).to_string(), "373b:1085");
    }

    #[test]
    fn uevent_parsing() {
        let text =
            "DRIVER=hid-generic\nHID_ID=0003:000028E9:00003256\nHID_NAME=I-CHIP MAD 60 V2\nHID_UNIQ=x\n";
        assert_eq!(parse_uevent(text), Some((DeviceId::new(0x28e9, 0x3256), "I-CHIP MAD 60 V2".into())));
        assert_eq!(
            parse_uevent("HID_ID=0018:00002808:00000102\n"),
            Some((DeviceId::new(0x2808, 0x0102), String::new()))
        );
        assert_eq!(parse_uevent("HID_ID=0003:FFFFFFFF:00000001\n"), None);
        assert_eq!(parse_uevent("HID_NAME=x\n"), None);
    }

    #[test]
    fn scan_reads_sysfs() {
        let root = std::env::temp_dir().join(format!("koon-hidraw-{}", std::process::id()));
        let dev = root.join("hidraw3/device");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("uevent"), "HID_ID=0003:0000373B:00001085\nHID_NAME=Mouse\n").unwrap();
        std::fs::create_dir_all(root.join("hidraw9")).unwrap(); // no uevent: skipped
        let nodes = scan(&root);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            nodes,
            vec![HidrawNode {
                node: "/dev/hidraw3".into(),
                id: DeviceId::new(0x373b, 0x1085),
                name: "Mouse".into()
            }]
        );
        assert!(scan(Path::new("/nonexistent")).is_empty());
    }

    #[test]
    fn rules_file() {
        let id = DeviceId::new(0x28e9, 0x3256);
        assert_eq!(rule_line(id), r#"SUBSYSTEM=="hidraw", KERNELS=="*:28E9:3256.*", TAG+="uaccess""#);
        let first = add_rule("", id).unwrap();
        assert!(first.starts_with("# Kōon OS") && first.ends_with(&format!("{}\n", rule_line(id))));
        assert_eq!(add_rule(&first, id), None);
        let second = add_rule(first.trim_end(), DeviceId::new(1, 2)).unwrap();
        assert_eq!(second.lines().filter(|l| l.starts_with("SUBSYSTEM")).count(), 2);
    }
}
