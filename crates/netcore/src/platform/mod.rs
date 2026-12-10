//! Operating-system information: adapters, counters, accessibility and
//! installation details.

pub mod linux;
pub mod nl80211;

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub rx_errors: u64,
    pub rx_discards: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub ip: String,
    pub prefix: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Adapter {
    /// The interface identifier.
    pub id: String,
    pub name: String,
    pub description: String,
    pub mac: String,
    pub up: bool,
    pub hardware: bool,
    pub link_speed_bps: Option<u64>,
    pub ipv4: Vec<Address>,
    pub ipv6: Vec<Address>,
    pub dhcp: bool,
    pub dhcp_server: Option<String>,
    /// Unix seconds. A start without an end is an infinite lease.
    pub lease_obtained: Option<i64>,
    pub lease_expires: Option<i64>,
    pub dns_servers: Vec<String>,
    pub dns_suffix: String,
    pub gateways: Vec<String>,
    pub full_duplex: Option<bool>,
    /// An 802.11 (Wi-Fi) adapter. CDP and LLDP rarely reach wireless clients,
    /// and duplex does not apply.
    pub wireless: bool,
    /// The current Wi-Fi association, when the adapter is connected.
    pub wifi: Option<WifiLink>,
    pub counters: Option<Counters>,
}

/// What the system reports about a connected Wi-Fi adapter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifiLink {
    /// Empty when the system does not report it.
    pub ssid: String,
    pub bssid: String,
    /// 0 to 100, from dBm.
    pub signal_percent: u8,
    /// The raw level, where the system gives it.
    pub signal_dbm: Option<i32>,
    pub rx_mbps: u32,
    pub tx_mbps: u32,
    pub channel: Option<u32>,
    pub standard: &'static str,
}

impl Adapter {
    pub fn duplex_text(&self) -> &'static str {
        match self.full_duplex {
            Some(true) => "Full",
            Some(false) => "Half",
            None if self.wireless => "Not applicable (Wi-Fi)",
            None => "Not reported",
        }
    }
}

/// Dotted subnet mask for an IPv4 prefix length.
pub fn subnet_mask(prefix: u8) -> String {
    let bits = u32::MAX
        .checked_shl(32 - u32::from(prefix.min(32)))
        .unwrap_or(0);
    std::net::Ipv4Addr::from(bits).to_string()
}

/// Adapters of a Linux host.
pub fn adapters() -> Result<Vec<Adapter>, String> {
    linux::adapters()
}

pub fn duplex() -> BTreeMap<String, bool> {
    linux::duplex()
}

pub fn prefers_french() -> bool {
    linux::prefers_french()
}

pub fn format_speed(bps: Option<u64>) -> String {
    match bps {
        None => "Unknown".to_owned(),
        Some(b) if b >= 1_000_000_000 => format!("{} Gbps", trim(b as f64 / 1e9)),
        Some(b) => format!("{} Mbps", trim(b as f64 / 1e6)),
    }
}

fn trim(value: f64) -> String {
    let s = format!("{value:.1}");
    s.strip_suffix(".0").unwrap_or(&s).to_owned()
}
