//! Received bytes of the network interfaces that carry the traffic, for a
//! live download speed. Reads `/proc/net` and `/sys/class/net` only.

use std::collections::BTreeSet;
use std::path::Path;

const CLASS_NET: &str = "/sys/class/net";
const NO_GATEWAY_V6: &str = "00000000000000000000000000000000";
/// `RTF_REJECT`: the kernel's own "unreachable" default route.
const RTF_REJECT: u32 = 0x0200;

/// Interfaces with an IPv4 default route, from `/proc/net/route`.
fn default_v4(table: &str) -> BTreeSet<String> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            (fields.get(1) == Some(&"00000000") && fields.get(7) == Some(&"00000000"))
                .then(|| fields[0].to_owned())
        })
        .collect()
}

/// Interfaces with an IPv6 default route, from `/proc/net/ipv6_route`.
fn default_v6(table: &str) -> BTreeSet<String> {
    table
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let flags = u32::from_str_radix(fields.get(8)?, 16).ok()?;
            (fields.first() == Some(&NO_GATEWAY_V6)
                && fields.get(1) == Some(&"00")
                && flags & RTF_REJECT == 0
                && fields.get(9) != Some(&"lo"))
            .then(|| fields.get(9).map(|f| (*f).to_owned()))?
        })
        .collect()
}

/// Hardware interfaces: they have a `device` link, unlike bridges and tunnels.
fn physical(class_net: &Path) -> BTreeSet<String> {
    let Ok(entries) = std::fs::read_dir(class_net) else { return BTreeSet::new() };
    entries
        .filter_map(Result::ok)
        .filter(|e| e.path().join("device").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

fn rx_bytes(class_net: &Path, interface: &str) -> Option<u64> {
    std::fs::read_to_string(class_net.join(interface).join("statistics/rx_bytes")).ok()?.trim().parse().ok()
}

/// A tunnel's traffic also passes through the hardware interface below it, so
/// hardware interfaces are preferred and nothing is counted twice.
fn select(defaults: BTreeSet<String>, physical: BTreeSet<String>) -> BTreeSet<String> {
    let both: BTreeSet<String> = defaults.intersection(&physical).cloned().collect();
    match (both.is_empty(), physical.is_empty()) {
        (false, _) => both,
        (true, false) => physical,
        (true, true) => defaults,
    }
}

/// Bytes received since boot on the active interfaces; `None` if there are
/// none. Interfaces come and go, so a later value can be smaller.
pub fn received_bytes() -> Option<u64> {
    let class_net = Path::new(CLASS_NET);
    let mut defaults = default_v4(&std::fs::read_to_string("/proc/net/route").unwrap_or_default());
    defaults.extend(default_v6(&std::fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default()));
    let counters: Vec<u64> = select(defaults, physical(class_net))
        .iter()
        .filter_map(|interface| rx_bytes(class_net, interface))
        .collect();
    (!counters.is_empty()).then(|| counters.iter().sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn default_routes() {
        let v4 = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
                  wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                  wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n";
        assert_eq!(default_v4(v4), set(&["wlan0"]));
        let zero = NO_GATEWAY_V6;
        let v6 = format!(
            "{zero} 00 {zero} 00 fe800000000000000000000000000001 00000400 00000001 00000000 00000003 eth0\n\
             {zero} 00 {zero} 00 {zero} ffffffff 00000001 00000000 00200200 lo\n\
             fe800000000000000000000000000000 40 {zero} 00 {zero} 00000400 00000001 00000000 00000001 eth1\n"
        );
        assert_eq!(default_v6(&v6), set(&["eth0"]));
    }

    #[test]
    fn tunnels_are_not_counted_twice() {
        assert_eq!(select(set(&["tun0", "eth0"]), set(&["eth0", "wlan0"])), set(&["eth0"]));
        assert_eq!(select(set(&["tun0"]), set(&["eth0"])), set(&["eth0"]));
        assert_eq!(select(set(&["veth0"]), set(&[])), set(&["veth0"]));
    }
}
