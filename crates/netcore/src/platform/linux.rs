//! Network adapters on Linux: the kernel's `/sys/class/net`, `getifaddrs` for
//! addresses, `/proc/net/route` for gateways and `/etc/resolv.conf` for DNS.

use super::{Adapter, Address, Counters, WifiLink};
use std::collections::{BTreeMap, HashMap};
use std::ffi::CStr;
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;

fn read(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn number(path: impl AsRef<Path>) -> Option<i64> {
    read(path)?.parse().ok()
}

/// Gateways by interface name, from the contents of `/proc/net/route`: the
/// rows whose destination is 0.0.0.0, with the gateway in little-endian hex.
pub fn parse_routes(text: &str) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [name, destination, gateway, flags, ..] = f[..] else {
            continue;
        };
        // RTF_UP (1) and RTF_GATEWAY (2) must both be set.
        let usable = u32::from_str_radix(flags, 16).is_ok_and(|v| v & 3 == 3);
        if destination == "00000000"
            && usable
            && let Ok(raw) = u32::from_str_radix(gateway, 16)
        {
            let ip = Ipv4Addr::from(raw.swap_bytes()).to_string();
            let list = out.entry(name.to_owned()).or_default();
            if !list.contains(&ip) {
                list.push(ip);
            }
        }
    }
    out
}

/// Name servers and the search domain of a `resolv.conf`.
pub fn parse_resolv(text: &str) -> (Vec<String>, String) {
    let mut servers = Vec::new();
    let mut suffix = String::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("nameserver") => {
                if let Some(ip) = words.next()
                    && !servers.iter().any(|s| s == ip)
                {
                    // A scope such as fe80::1%eth0 is dropped.
                    servers.push(ip.split('%').next().unwrap_or(ip).to_owned());
                }
            }
            Some("search" | "domain") if suffix.is_empty() => {
                suffix = words.next().unwrap_or("").to_owned();
            }
            _ => {}
        }
    }
    (servers, suffix)
}

/// Addresses of each interface, by name.
fn addresses() -> BTreeMap<String, (Vec<Address>, Vec<Address>)> {
    let mut out: BTreeMap<String, (Vec<Address>, Vec<Address>)> = BTreeMap::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `head` with a list that freeifaddrs releases;
    // every pointer read below is checked for null and belongs to that list.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cursor = head;
        while !cursor.is_null() {
            let entry = &*cursor;
            cursor = entry.ifa_next;
            if entry.ifa_addr.is_null() || entry.ifa_name.is_null() {
                continue;
            }
            let name = CStr::from_ptr(entry.ifa_name)
                .to_string_lossy()
                .into_owned();
            let family = i32::from((*entry.ifa_addr).sa_family);
            let prefix_of =
                |bytes: &[u8]| -> u8 { bytes.iter().map(|b| b.count_ones() as u8).sum() };
            if family == libc::AF_INET {
                let ip = Ipv4Addr::from(u32::from_be(
                    (*entry.ifa_addr.cast::<libc::sockaddr_in>())
                        .sin_addr
                        .s_addr,
                ));
                let prefix = if entry.ifa_netmask.is_null() {
                    32
                } else {
                    prefix_of(
                        &(*entry.ifa_netmask.cast::<libc::sockaddr_in>())
                            .sin_addr
                            .s_addr
                            .to_ne_bytes(),
                    )
                };
                out.entry(name).or_default().0.push(Address {
                    ip: ip.to_string(),
                    prefix,
                });
            } else if family == libc::AF_INET6 {
                let ip = Ipv6Addr::from(
                    (*entry.ifa_addr.cast::<libc::sockaddr_in6>())
                        .sin6_addr
                        .s6_addr,
                );
                let prefix = if entry.ifa_netmask.is_null() {
                    128
                } else {
                    prefix_of(
                        &(*entry.ifa_netmask.cast::<libc::sockaddr_in6>())
                            .sin6_addr
                            .s6_addr,
                    )
                };
                out.entry(name).or_default().1.push(Address {
                    ip: ip.to_string(),
                    prefix,
                });
            }
        }
        libc::freeifaddrs(head);
    }
    out
}

/// The DHCP server and address of a systemd-networkd lease, when there is one.
fn networkd_lease(ifindex: i64) -> Option<String> {
    let text = read(format!("/run/systemd/netif/leases/{ifindex}"))?;
    text.lines()
        .find_map(|l| l.strip_prefix("SERVER_ADDRESS="))
        .map(str::to_owned)
}

#[cfg(target_os = "linux")]
fn wifi_link(ifindex: u32) -> Option<WifiLink> {
    super::nl80211::link(ifindex)
}

#[cfg(not(target_os = "linux"))]
fn wifi_link(_: u32) -> Option<WifiLink> {
    None
}

pub fn adapters() -> Result<Vec<Adapter>, String> {
    let entries =
        fs::read_dir("/sys/class/net").map_err(|e| format!("cannot list the interfaces: {e}"))?;
    let mut by_name = addresses();
    let routes = read("/proc/net/route")
        .map(|t| parse_routes(&t))
        .unwrap_or_default();
    let (dns_servers, dns_suffix) = read("/etc/resolv.conf")
        .map(|t| parse_resolv(&t))
        .unwrap_or_default();
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "lo" {
            continue;
        }
        let dir = entry.path();
        let (ipv4, ipv6) = by_name.remove(&name).unwrap_or_default();
        let wireless = dir.join("wireless").exists() || dir.join("phy80211").exists();
        // A bound driver means a real device; bridges, tunnels and veth pairs have none.
        let driver = fs::read_link(dir.join("device/driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        let up = read(dir.join("operstate")).is_some_and(|s| s == "up")
            || (number(dir.join("carrier")) == Some(1)
                && ipv4.iter().chain(&ipv6).next().is_some());
        let speed = number(dir.join("speed"))
            .filter(|s| *s > 0)
            .map(|s| s as u64 * 1_000_000);
        let full_duplex = match read(dir.join("duplex")).as_deref() {
            Some("full") => Some(true),
            Some("half") => Some(false),
            _ => None,
        };
        let lease = number(dir.join("ifindex")).and_then(networkd_lease);
        let stat = |f: &str| number(dir.join("statistics").join(f)).map_or(0, |v| v.max(0) as u64);
        out.push(Adapter {
            id: name.clone(),
            name: name.clone(),
            description: driver.clone().unwrap_or_else(|| "virtual".to_owned()),
            mac: read(dir.join("address")).unwrap_or_default().to_uppercase(),
            up,
            hardware: driver.is_some(),
            link_speed_bps: speed,
            ipv4,
            ipv6,
            dhcp: lease.is_some(),
            dhcp_server: lease,
            lease_obtained: None,
            lease_expires: None,
            dns_servers: dns_servers.clone(),
            dns_suffix: dns_suffix.clone(),
            gateways: routes.get(&name).cloned().unwrap_or_default(),
            full_duplex,
            wireless,
            wifi: wireless
                .then(|| number(dir.join("ifindex")))
                .flatten()
                .and_then(|i| u32::try_from(i).ok())
                .and_then(wifi_link),
            counters: Some(Counters {
                rx_frames: stat("rx_packets"),
                tx_frames: stat("tx_packets"),
                rx_errors: stat("rx_errors"),
                rx_discards: stat("rx_dropped"),
            }),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Duplex by upper-cased interface name, the way the caller looks it up.
pub fn duplex() -> BTreeMap<String, bool> {
    adapters()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|a| Some((a.id.to_uppercase(), a.full_duplex?)))
        .collect()
}

/// True when the session's language is French.
pub fn prefers_french() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.is_empty())
        .is_some_and(|v| v.to_lowercase().starts_with("fr"))
}
