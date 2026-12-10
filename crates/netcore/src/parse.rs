//! CDP and LLDP decoding. Input is untrusted network data: every read is bounds
//! checked and every string is sanitised before it reaches the UI or disk.

use crate::model::{Neighbor, Poe, Protocol, format_mac};
use std::net::{Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// A valid frame that is neither CDP nor LLDP.
    NotDiscovery,
    /// CDP or LLDP that is too damaged to identify a neighbor.
    Malformed,
}

const MAX_TEXT: usize = 1024;
const MAX_ADDRESSES: usize = 16;

pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }

    pub(crate) fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
}

/// Removes control and bidirectional-override characters; keeps line breaks.
fn text(bytes: &[u8]) -> Option<String> {
    let clean: String = String::from_utf8_lossy(bytes)
        .chars()
        .filter(|&c| {
            c == '\n'
                || !(c.is_control()
                    || matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        })
        .take(MAX_TEXT)
        .collect();
    let trimmed = clean.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn ip(bytes: &[u8]) -> Option<String> {
    if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        Some(Ipv4Addr::from(v4).to_string())
    } else if let Ok(v6) = <[u8; 16]>::try_from(bytes) {
        Some(Ipv6Addr::from(v6).to_string())
    } else {
        None
    }
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if list.len() < MAX_ADDRESSES && !list.contains(&value) {
        list.push(value);
    }
}

/// Splits an Ethernet frame into source MAC, EtherType (or 802.3 length) and
/// payload, skipping up to two VLAN tags.
pub(crate) fn ethernet(frame: &[u8]) -> Option<(&[u8], u16, &[u8])> {
    let mut r = Reader(frame);
    r.take(6)?;
    let source = r.take(6)?;
    let mut ethertype = r.u16()?;
    for _ in 0..2 {
        if matches!(ethertype, 0x8100 | 0x88A8) {
            r.take(2)?;
            ethertype = r.u16()?;
        }
    }
    Some((source, ethertype, r.0))
}

/// Parses a complete Ethernet frame (without FCS).
pub fn parse_frame(frame: &[u8]) -> Result<Neighbor, ParseError> {
    let (source, ethertype, rest) = ethernet(frame).ok_or(ParseError::NotDiscovery)?;
    let mut neighbor = if ethertype == 0x88CC {
        parse_lldp(rest)?
    } else if ethertype <= 1500 {
        // 802.3 length field: ignore any padding after the payload.
        let payload = &rest[..rest.len().min(ethertype as usize)];
        // LLC/SNAP, Cisco OUI, protocol 0x2000 = CDP.
        let body = payload
            .strip_prefix(&[0xAA, 0xAA, 0x03, 0x00, 0x00, 0x0C, 0x20, 0x00])
            .ok_or(ParseError::NotDiscovery)?;
        parse_cdp(body)?
    } else {
        return Err(ParseError::NotDiscovery);
    };
    neighbor.source_mac = format_mac(source);
    Ok(neighbor)
}

fn cdp_addresses(value: &[u8], out: &mut Vec<String>) {
    let mut r = Reader(value);
    let Some(count) = r.u32() else { return };
    for _ in 0..count.min(MAX_ADDRESSES as u32) {
        let Some(address) = (|| {
            r.u8()?;
            let proto_len = r.u8()?;
            r.take(proto_len.into())?;
            let len = r.u16()?;
            r.take(len.into())
        })() else {
            return;
        };
        if let Some(a) = ip(address) {
            push_unique(out, a);
        }
    }
}

fn cdp_capabilities(bits: u32) -> Vec<String> {
    const NAMES: [(u32, &str); 8] = [
        (0x01, "Router"),
        (0x02, "Transparent Bridge"),
        (0x04, "Source Route Bridge"),
        (0x08, "Switch"),
        (0x10, "Host"),
        (0x20, "IGMP"),
        (0x40, "Repeater"),
        (0x80, "Phone"),
    ];
    NAMES
        .iter()
        .filter(|(bit, _)| bits & bit != 0)
        .map(|(_, name)| (*name).to_owned())
        .collect()
}

fn parse_cdp(body: &[u8]) -> Result<Neighbor, ParseError> {
    let mut r = Reader(body);
    let bad = ParseError::Malformed;
    let version = r.u8().ok_or(bad)?;
    if !matches!(version, 1 | 2) {
        return Err(bad);
    }
    let mut n = Neighbor {
        protocol: Protocol::Cdp,
        ttl: r.u8().ok_or(bad)?.into(),
        ..Neighbor::default()
    };
    r.u16().ok_or(bad)?; // checksum: the NIC already validated the Ethernet FCS

    let mut addresses = Vec::new();
    while let (Some(kind), Some(len)) = (r.u16(), r.u16()) {
        let Some(value) = (len as usize).checked_sub(4).and_then(|l| r.take(l)) else {
            break;
        };
        match kind {
            0x01 => n.chassis_id = text(value).unwrap_or_default(),
            0x02 => cdp_addresses(value, &mut addresses),
            0x03 => n.port_id = text(value).unwrap_or_default(),
            0x04 => {
                if let Some(bits) = Reader(value).u32() {
                    n.capabilities = cdp_capabilities(bits);
                }
            }
            0x05 => n.software_version = text(value),
            0x06 => n.platform = text(value),
            0x09 => n.vtp_domain = text(value),
            0x0A => n.native_vlan = Reader(value).u16(),
            // VoIP VLAN Reply: one data byte, then the VLAN ID.
            0x0E => {
                let mut v = Reader(value);
                if v.u8().is_some() {
                    n.voice_vlan = v.u16().filter(|&vlan| vlan != 0);
                }
            }
            // Power Consumption of the neighbor, in milliwatts.
            0x10 => {
                if let Some(mw) = Reader(value).u16() {
                    n.poe.get_or_insert_with(Poe::default).requested_mw = Some(mw.into());
                }
            }
            // Power Available: request ID, management ID, milliwatts.
            0x1A => {
                let mut v = Reader(value);
                if v.u16().is_some()
                    && v.u16().is_some()
                    && let Some(mw) = v.u32()
                {
                    n.poe.get_or_insert_with(Poe::default).available_mw = Some(mw);
                }
            }
            0x14 => n.system_name = text(value),
            0x16 => cdp_addresses(value, &mut n.management_ips),
            _ => {}
        }
    }
    if n.chassis_id.is_empty() {
        return Err(bad);
    }
    // Prefer the explicit management address TLV over interface addresses.
    if n.management_ips.is_empty() {
        n.management_ips = addresses;
    }
    if n.system_name.is_none() {
        n.system_name = Some(n.chassis_id.clone());
    }
    Ok(n)
}

/// Chassis ID and Port ID share a "subtype byte + value" layout; only the
/// subtype numbers for MAC and network address differ.
fn lldp_id(value: &[u8], mac_subtype: u8, net_subtype: u8) -> Option<String> {
    let (&subtype, rest) = value.split_first()?;
    if subtype == mac_subtype && rest.len() == 6 {
        Some(format_mac(rest))
    } else if subtype == net_subtype {
        ip(rest.get(1..)?)
    } else {
        text(rest)
    }
}

fn lldp_capabilities(value: &[u8]) -> Vec<String> {
    const NAMES: [&str; 8] = [
        "Other",
        "Repeater",
        "Bridge",
        "WLAN AP",
        "Router",
        "Telephone",
        "DOCSIS",
        "Station",
    ];
    let mut r = Reader(value);
    let (Some(supported), Some(enabled)) = (r.u16(), r.u16()) else {
        return Vec::new();
    };
    let bits = if enabled != 0 { enabled } else { supported };
    NAMES
        .iter()
        .enumerate()
        .filter(|(i, _)| bits & (1 << i) != 0)
        .map(|(_, name)| (*name).to_owned())
        .collect()
}

/// IEEE 802.3 Power via MDI: support bits, pair, class and, for 802.3at
/// devices, requested and allocated power in tenths of a watt.
fn lldp_power_8023(value: &[u8], n: &mut Neighbor) {
    let mut r = Reader(value);
    let (Some(support), Some(_pair), Some(class)) = (r.u8(), r.u8(), r.u8()) else {
        return;
    };
    let poe = n.poe.get_or_insert_with(Poe::default);
    poe.device_type = Some(if support & 0x01 != 0 { "PSE" } else { "PD" }.to_owned());
    poe.supported = Some(support & 0x02 != 0);
    poe.enabled = Some(support & 0x04 != 0);
    // Class 0 to 4 is stored as 0 to 4; larger values are reserved.
    poe.class = (class <= 4).then_some(class);
    if r.u8().is_some() {
        if let Some(requested) = r.u16() {
            poe.requested_mw = Some(u32::from(requested) * 100).filter(|&mw| mw != 0);
        }
        if let Some(allocated) = r.u16() {
            poe.available_mw = Some(u32::from(allocated) * 100).filter(|&mw| mw != 0);
        }
    }
}

/// LLDP-MED network policy. Only voice (1) and voice signalling (2) matter;
/// a policy marked unknown (`U`) carries no VLAN.
fn lldp_med_policy(value: &[u8], n: &mut Neighbor) {
    let [application, a, b, c, ..] = *value else {
        return;
    };
    let bits = u32::from_be_bytes([0, a, b, c]);
    let unknown = bits & (1 << 23) != 0;
    let tagged = bits & (1 << 22) != 0;
    let vlan = ((bits >> 9) & 0x0FFF) as u16;
    if matches!(application, 1 | 2) && !unknown && tagged && vlan != 0 {
        n.voice_vlan.get_or_insert(vlan);
    }
}

/// LLDP-MED extended power: type, source and priority, then tenths of a watt.
fn lldp_med_power(value: &[u8], n: &mut Neighbor) {
    let mut r = Reader(value);
    let (Some(flags), Some(tenths)) = (r.u8(), r.u16()) else {
        return;
    };
    let poe = n.poe.get_or_insert_with(Poe::default);
    let milliwatts = u32::from(tenths) * 100;
    match flags >> 6 {
        0 => {
            poe.device_type.get_or_insert_with(|| "PSE".to_owned());
            poe.available_mw.get_or_insert(milliwatts);
        }
        1 => {
            poe.device_type.get_or_insert_with(|| "PD".to_owned());
            poe.requested_mw.get_or_insert(milliwatts);
        }
        _ => {}
    }
}

fn parse_lldp(body: &[u8]) -> Result<Neighbor, ParseError> {
    let mut r = Reader(body);
    let mut n = Neighbor {
        protocol: Protocol::Lldp,
        ..Neighbor::default()
    };
    let mut ttl = None;
    while let Some(header) = r.u16() {
        let kind = header >> 9;
        let Some(value) = r.take((header & 0x01FF).into()) else {
            break;
        };
        match kind {
            0 => break,
            1 => n.chassis_id = lldp_id(value, 4, 5).unwrap_or_default(),
            2 => n.port_id = lldp_id(value, 3, 4).unwrap_or_default(),
            3 => ttl = Reader(value).u16(),
            4 => n.port_description = text(value),
            5 => n.system_name = text(value),
            6 => n.system_description = text(value),
            7 => n.capabilities = lldp_capabilities(value),
            8 => {
                // length (subtype + address), subtype, address, ...
                let mut m = Reader(value);
                if let Some(len) = m.u8()
                    && let Some(block) = m.take(len.into())
                    && let Some(a) = block.get(1..).and_then(ip)
                {
                    push_unique(&mut n.management_ips, a);
                }
            }
            127 => match value {
                // IEEE 802.1 Port VLAN ID.
                [0x00, 0x80, 0xC2, 1, hi, lo, ..] => {
                    let vlan = u16::from_be_bytes([*hi, *lo]);
                    n.native_vlan = (vlan != 0).then_some(vlan);
                }
                // TIA LLDP-MED inventory: software revision and model name.
                // IEEE 802.3 MAC/PHY: auto-negotiation, advertised and operational MAU type.
                [0x00, 0x12, 0x0F, 1, _, _, _, hi, lo, ..] => {
                    if let Some((name, duplex)) = mau_type(u16::from_be_bytes([*hi, *lo])) {
                        n.link_type = Some(name);
                        n.link_full_duplex = duplex;
                    }
                }
                // IEEE 802.3 Power via MDI.
                [0x00, 0x12, 0x0F, 2, rest @ ..] => lldp_power_8023(rest, &mut n),
                // TIA LLDP-MED network policy: voice and voice signalling.
                [0x00, 0x12, 0xBB, 2, policy @ ..] => lldp_med_policy(policy, &mut n),
                // TIA LLDP-MED extended power via MDI.
                [0x00, 0x12, 0xBB, 4, power @ ..] => lldp_med_power(power, &mut n),
                [0x00, 0x12, 0xBB, 7, version @ ..] => n.software_version = text(version),
                [0x00, 0x12, 0xBB, 10, model @ ..] => n.platform = text(model),
                _ => {}
            },
            _ => {}
        }
    }
    match ttl {
        Some(ttl) if !n.chassis_id.is_empty() && !n.port_id.is_empty() => {
            n.ttl = ttl;
            Ok(n)
        }
        _ => Err(ParseError::Malformed),
    }
}

/// Name and duplex of an IANA `dot3MauType` value, as announced by LLDP.
/// Types without a duplex in their name (10GBASE and up) give `None`.
fn mau_type(code: u16) -> Option<(String, Option<bool>)> {
    let (name, duplex): (&str, Option<bool>) = match code {
        0 => return None,
        1 => ("AUI", None),
        2 => ("10BASE5", None),
        3 => ("FOIRL", None),
        4 => ("10BASE2", None),
        5 => ("10BASE-T", None),
        6 => ("10BASE-FP", None),
        7 => ("10BASE-FB", None),
        8 => ("10BASE-FL", None),
        9 => ("10BROAD36", None),
        10 => ("10BASE-T", Some(false)),
        11 => ("10BASE-T", Some(true)),
        12 => ("10BASE-FL", Some(false)),
        13 => ("10BASE-FL", Some(true)),
        14 => ("100BASE-T4", None),
        15 => ("100BASE-TX", Some(false)),
        16 => ("100BASE-TX", Some(true)),
        17 => ("100BASE-FX", Some(false)),
        18 => ("100BASE-FX", Some(true)),
        19 => ("100BASE-T2", Some(false)),
        20 => ("100BASE-T2", Some(true)),
        21 => ("1000BASE-X", Some(false)),
        22 => ("1000BASE-X", Some(true)),
        23 => ("1000BASE-LX", Some(false)),
        24 => ("1000BASE-LX", Some(true)),
        25 => ("1000BASE-SX", Some(false)),
        26 => ("1000BASE-SX", Some(true)),
        27 => ("1000BASE-CX", Some(false)),
        28 => ("1000BASE-CX", Some(true)),
        29 => ("1000BASE-T", Some(false)),
        30 => ("1000BASE-T", Some(true)),
        31 => ("10GBASE-X", None),
        32 => ("10GBASE-LX4", None),
        33 => ("10GBASE-R", None),
        34 => ("10GBASE-ER", None),
        35 => ("10GBASE-LR", None),
        36 => ("10GBASE-SR", None),
        37 => ("10GBASE-W", None),
        38 => ("10GBASE-EW", None),
        39 => ("10GBASE-LW", None),
        40 => ("10GBASE-SW", None),
        41 => ("10GBASE-CX4", None),
        42 => ("10GBASE-LRM", None),
        43 => ("10GBASE-T", None),
        other => return Some((format!("MAU {other}"), None)),
    };
    Some((name.to_owned(), duplex))
}
