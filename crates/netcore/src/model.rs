//! Data types shared by the parser, storage and UI.

use crate::i18n::{tr, trf};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Protocol {
    #[default]
    Cdp,
    Lldp,
}

impl Protocol {
    pub fn label(self) -> &'static str {
        match self {
            Protocol::Cdp => "CDP",
            Protocol::Lldp => "LLDP",
        }
    }
}

/// One advertisement received from a neighbor.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Neighbor {
    pub protocol: Protocol,
    pub source_mac: String,
    pub system_name: Option<String>,
    /// LLDP chassis ID or CDP device ID.
    pub chassis_id: String,
    pub port_id: String,
    pub port_description: Option<String>,
    pub native_vlan: Option<u16>,
    /// Voice VLAN announced for IP phones (CDP VoIP VLAN, LLDP-MED policy).
    pub voice_vlan: Option<u16>,
    /// Power over Ethernet details, when the neighbor advertises any.
    pub poe: Option<Poe>,
    /// Medium and speed of the port, from the LLDP 802.3 MAC/PHY TLV: "1000BASE-T".
    pub link_type: Option<String>,
    /// Duplex announced with the link type, when the type says so.
    pub link_full_duplex: Option<bool>,
    pub management_ips: Vec<String>,
    pub platform: Option<String>,
    pub software_version: Option<String>,
    pub system_description: Option<String>,
    pub vtp_domain: Option<String>,
    pub capabilities: Vec<String>,
    /// Seconds the advertisement stays valid. Zero announces a shutdown.
    pub ttl: u16,
}

/// Power over Ethernet as advertised by the neighbor. Powers are in milliwatts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Poe {
    /// "PSE" (power source, a switch) or "PD" (powered device).
    pub device_type: Option<String>,
    /// PSE MDI power supported on the port.
    pub supported: Option<bool>,
    /// PSE MDI power enabled on the port.
    pub enabled: Option<bool>,
    /// IEEE 802.3 power class, 0 to 4.
    pub class: Option<u8>,
    /// Power the switch makes available or has allocated.
    pub available_mw: Option<u32>,
    /// Power the powered device asks for or draws.
    pub requested_mw: Option<u32>,
}

impl Poe {
    /// One line such as `PSE · enabled · class 4 · 30.0 W available`.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(kind) = &self.device_type {
            parts.push(kind.clone());
        }
        match (self.supported, self.enabled) {
            (_, Some(true)) => parts.push(tr("enabled").to_owned()),
            (_, Some(false)) => parts.push(tr("disabled").to_owned()),
            (Some(false), None) => parts.push(tr("not supported").to_owned()),
            _ => {}
        }
        if let Some(class) = self.class {
            parts.push(trf("class {}", &[&class]));
        }
        if let Some(mw) = self.available_mw {
            parts.push(trf("{} W available", &[&watts(mw)]));
        }
        if let Some(mw) = self.requested_mw {
            parts.push(trf("{} W requested", &[&watts(mw)]));
        }
        parts.join(" · ")
    }
}

fn watts(milliwatts: u32) -> String {
    format!("{:.1}", f64::from(milliwatts) / 1000.0)
}

impl Neighbor {
    /// Speed of the announced link type in bits per second: `1000BASE-T` is
    /// one gigabit, `10GBASE-T` ten. `None` when the type names no speed.
    pub fn link_speed_bps(&self) -> Option<u64> {
        let kind = self.link_type.as_deref()?;
        let digits = kind.chars().take_while(char::is_ascii_digit).count();
        let n: u64 = kind[..digits].parse().ok()?;
        match &kind[digits..] {
            rest if rest.starts_with("GBASE") => Some(n * 1_000_000_000),
            rest if rest.starts_with("BASE") => Some(n * 1_000_000),
            _ => None,
        }
    }

    /// "1000BASE-T · full duplex", empty when the neighbor said nothing.
    pub fn link_text(&self) -> String {
        let Some(kind) = &self.link_type else {
            return String::new();
        };
        match self.link_full_duplex {
            Some(true) => format!("{kind} · {}", tr("full duplex")),
            Some(false) => format!("{kind} · {}", tr("half duplex")),
            None => kind.clone(),
        }
    }

    pub fn display_name(&self) -> &str {
        self.system_name.as_deref().unwrap_or(&self.chassis_id)
    }

    /// Platform, or the first line of the system description.
    pub fn platform_summary(&self) -> Option<&str> {
        self.platform
            .as_deref()
            .or_else(|| self.system_description.as_deref()?.lines().next())
    }

    pub fn management_ip_text(&self) -> String {
        self.management_ips.join(", ")
    }
}

/// A neighbor advertisement as stored in history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub timestamp: DateTime<Utc>,
    pub adapter_id: String,
    pub adapter_name: String,
    pub adapter_mac: String,
    /// True for replayed sample traffic.
    #[serde(default)]
    pub simulated: bool,
    pub neighbor: Neighbor,
    /// The received frame in hexadecimal, as the original evidence.
    #[serde(default)]
    pub raw_frame: String,
}

impl Record {
    pub fn local_time(&self) -> String {
        self.timestamp
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    }

    /// Local time followed by the UTC offset.
    pub fn local_time_with_offset(&self) -> String {
        self.timestamp
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M:%S UTC%:z")
            .to_string()
    }
}

pub fn format_mac(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
