//! Limits on what the active tools may touch.

use std::net::Ipv4Addr;

/// Largest subnet that may be scanned: a /22 is 1,022 hosts.
pub const MIN_SCAN_PREFIX: u8 = 22;
pub const MAX_PING_COUNT: u32 = 100;

/// Host addresses of the subnet of `ip`/`prefix`, without the network and
/// broadcast addresses and without `ip` itself.
pub fn scan_targets(ip: Ipv4Addr, prefix: u8) -> Result<Vec<Ipv4Addr>, String> {
    if prefix >= 31 {
        return Err("This address has no other host to scan (/31 or /32).".to_owned());
    }
    if prefix < MIN_SCAN_PREFIX {
        return Err("The subnet is too large to scan (limit /22).".to_owned());
    }
    let mask = u32::MAX << (32 - u32::from(prefix));
    let network = u32::from(ip) & mask;
    let broadcast = network | !mask;
    Ok((network + 1..broadcast)
        .filter(|&a| a != u32::from(ip))
        .map(Ipv4Addr::from)
        .collect())
}
