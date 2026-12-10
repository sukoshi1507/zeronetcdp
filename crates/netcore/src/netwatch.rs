//! Passive DHCP and ARP decoding, used to describe network segmentation (for
//! example behind a zero-trust gateway).

use crate::model::format_mac;
use crate::parse::{Reader, ethernet};
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dhcp {
    /// "Discover", "Offer", "Request", "ACK" and so on.
    pub message: &'static str,
    pub from_server: bool,
    /// Ethernet source of the frame: the server or the nearest relay.
    pub source_mac: String,
    pub client_mac: String,
    pub offered_ip: Option<Ipv4Addr>,
    pub server_id: Option<Ipv4Addr>,
    pub relay: Option<Ipv4Addr>,
    pub subnet_mask: Option<Ipv4Addr>,
    pub routers: Vec<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub domain: Option<String>,
    pub lease_seconds: Option<u32>,
    /// Transaction ID, to pair an Offer with the Discover that caused it.
    pub xid: u32,
    /// Renewal (T1) and rebinding (T2) times in seconds.
    pub renewal_seconds: Option<u32>,
    pub rebinding_seconds: Option<u32>,
    /// Other options worth showing: NTP, TFTP, WPAD, routes and so on.
    pub options: Vec<(&'static str, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arp {
    pub reply: bool,
    pub sender_mac: String,
    pub sender_ip: Ipv4Addr,
    pub target_ip: Ipv4Addr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation {
    Dhcp(Dhcp),
    Arp(Arp),
}

/// What DHCP and ARP have revealed on one adapter. Kept in memory only.
#[derive(Debug, Default)]
pub struct Segment {
    /// Latest Offer or ACK from a server.
    pub dhcp: Option<(DateTime<Utc>, Dhcp)>,
    /// ARP senders other than this adapter: IP to (MAC, last seen).
    pub hosts: BTreeMap<Ipv4Addr, (String, DateTime<Utc>)>,
}

pub fn parse(frame: &[u8]) -> Option<Observation> {
    let (source, ethertype, payload) = ethernet(frame)?;
    match ethertype {
        0x0806 => arp(payload).map(Observation::Arp),
        0x0800 => dhcp(source, payload).map(Observation::Dhcp),
        _ => None,
    }
}

fn address(r: &mut Reader) -> Option<Ipv4Addr> {
    Some(Ipv4Addr::from(r.u32()?))
}

fn arp(payload: &[u8]) -> Option<Arp> {
    let mut r = Reader(payload);
    // Ethernet/IPv4 only.
    if r.take(6)? != [0, 1, 8, 0, 6, 4] {
        return None;
    }
    let operation = r.u16()?;
    if !matches!(operation, 1 | 2) {
        return None;
    }
    let sender_mac = format_mac(r.take(6)?);
    let sender_ip = address(&mut r)?;
    r.take(6)?;
    let target_ip = address(&mut r)?;
    Some(Arp {
        reply: operation == 2,
        sender_mac,
        sender_ip,
        target_ip,
    })
}

fn addresses(value: &[u8]) -> Vec<Ipv4Addr> {
    let (chunks, _) = value.as_chunks::<4>();
    chunks.iter().take(8).copied().map(Ipv4Addr::from).collect()
}

const MAX_OPTIONS: usize = 16;

fn printable(value: &[u8]) -> String {
    String::from_utf8_lossy(value)
        .chars()
        .filter(char::is_ascii_graphic)
        .take(128)
        .collect()
}

fn list(addresses: &[Ipv4Addr]) -> String {
    addresses
        .iter()
        .map(Ipv4Addr::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Classless static routes (option 121): prefix length, significant octets of
/// the destination, then the router.
fn classless_routes(value: &[u8]) -> String {
    let mut r = Reader(value);
    let mut routes = Vec::new();
    while let Some(prefix) = r.u8() {
        let octets = usize::from(prefix.min(32)).div_ceil(8);
        let (Some(dest), Some(router)) = (r.take(octets), r.take(4)) else {
            break;
        };
        let mut full = [0u8; 4];
        full[..octets].copy_from_slice(dest);
        routes.push(format!(
            "{}/{} via {}",
            Ipv4Addr::from(full),
            prefix,
            Ipv4Addr::new(router[0], router[1], router[2], router[3])
        ));
        if routes.len() >= 8 {
            break;
        }
    }
    routes.join(", ")
}

/// Names and decodes the options that help diagnose a network.
fn describe_option(code: u8, value: &[u8]) -> Option<(&'static str, String)> {
    let text = match code {
        12 => ("Hostname", printable(value)),
        26 => ("Interface MTU", Reader(value).u16()?.to_string()),
        28 => ("Broadcast address", list(&addresses(value))),
        42 => ("NTP servers", list(&addresses(value))),
        43 => ("Vendor-specific", format!("{} bytes", value.len())),
        66 => ("TFTP server", printable(value)),
        67 => ("Boot file", printable(value)),
        119 => ("Domain search", printable(value)),
        121 => ("Classless routes", classless_routes(value)),
        150 => ("TFTP address", list(&addresses(value))),
        252 => ("WPAD URL", printable(value)),
        _ => return None,
    };
    (!text.1.is_empty()).then_some(text)
}

fn dhcp(source: &[u8], packet: &[u8]) -> Option<Dhcp> {
    let header_len = usize::from(packet.first()? & 0x0F) * 4;
    // UDP, not a later fragment.
    let fragment = u16::from_be_bytes([*packet.get(6)?, *packet.get(7)?]) & 0x1FFF;
    if header_len < 20 || *packet.get(9)? != 17 || fragment != 0 {
        return None;
    }
    let mut r = Reader(packet.get(header_len..)?);
    let (from, to) = (r.u16()?, r.u16()?);
    if !matches!((from, to), (67, 67 | 68) | (68, 67)) {
        return None;
    }
    r.take(4)?; // UDP length and checksum
    let operation = r.u8()?;
    r.take(3)?; // htype, hlen, hops
    let xid = r.u32()?;
    r.take(4)?; // secs, flags
    address(&mut r)?; // ciaddr
    let offered = address(&mut r)?;
    address(&mut r)?; // siaddr
    let relay = address(&mut r)?;
    let client = r.take(6)?;
    r.take(10 + 64 + 128)?;
    if r.u32()? != 0x6382_5363 {
        return None;
    }
    let mut d = Dhcp {
        xid,
        from_server: operation == 2,
        source_mac: format_mac(source),
        client_mac: format_mac(client),
        offered_ip: (!offered.is_unspecified()).then_some(offered),
        relay: (!relay.is_unspecified()).then_some(relay),
        ..Dhcp::default()
    };
    while let Some(code) = r.u8() {
        match code {
            0 => continue,
            255 => break,
            _ => {}
        }
        let Some(value) = r.u8().and_then(|len| r.take(len.into())) else {
            break;
        };
        match code {
            1 => d.subnet_mask = addresses(value).first().copied(),
            3 => d.routers = addresses(value),
            6 => d.dns = addresses(value),
            15 => {
                let name: String = String::from_utf8_lossy(value)
                    .chars()
                    .filter(char::is_ascii_graphic)
                    .collect();
                d.domain = (!name.is_empty()).then_some(name);
            }
            51 => d.lease_seconds = Reader(value).u32(),
            58 => d.renewal_seconds = Reader(value).u32(),
            59 => d.rebinding_seconds = Reader(value).u32(),

            53 => {
                d.message = match value.first() {
                    Some(1) => "Discover",
                    Some(2) => "Offer",
                    Some(3) => "Request",
                    Some(4) => "Decline",
                    Some(5) => "ACK",
                    Some(6) => "NAK",
                    Some(7) => "Release",
                    Some(8) => "Inform",
                    _ => "",
                }
            }
            54 => d.server_id = addresses(value).first().copied(),
            _ if d.options.len() < MAX_OPTIONS => {
                if let Some(option) = describe_option(code, value) {
                    d.options.push(option);
                }
            }
            _ => {}
        }
    }
    (!d.message.is_empty()).then_some(d)
}
