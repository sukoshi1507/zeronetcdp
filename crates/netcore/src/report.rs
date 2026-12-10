//! The segmentation report: what was observed on one adapter, for how long, and
//! what remains unknown. Written as Markdown for support tickets.

use crate::i18n::{tr, trf};
use crate::model::Record;
use crate::netwatch::Segment;
use crate::platform::{Adapter, format_speed, subnet_mask};
use chrono::{DateTime, Local, Utc};
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assessment {
    NoAddress,
    HostOnly,
    SharedSubnet(u8),
}

pub fn assess(adapter: &Adapter) -> Assessment {
    match adapter.ipv4.iter().find(|a| !a.ip.starts_with("169.254.")) {
        None => Assessment::NoAddress,
        Some(a) if a.prefix == 32 => Assessment::HostOnly,
        Some(a) => Assessment::SharedSubnet(a.prefix),
    }
}

impl Assessment {
    pub fn text(self) -> String {
        match self {
            Assessment::NoAddress => tr("No IPv4 address to assess.").to_owned(),
            Assessment::HostOnly => tr(
                "Host-only mask (/32): consistent with per-device segmentation, where all traffic goes through the gateway.",
            )
            .to_owned(),
            Assessment::SharedSubnet(prefix) => trf(
                "Mask /{}: other hosts in this subnet are treated as directly reachable. Per-device segmentation would normally assign /32.",
                &[&prefix],
            ),
        }
    }
}

pub struct Input<'a> {
    pub generated: DateTime<Utc>,
    pub adapter: &'a Adapter,
    /// Start of the current capture; `None` when nothing is listening.
    pub listening_since: Option<DateTime<Utc>>,
    pub capture_status: String,
    pub segment: Option<&'a Segment>,
    /// CDP/LLDP neighbors currently held for this adapter.
    pub neighbors: Vec<&'a Record>,
    pub simulated: bool,
}

/// A network-supplied value as inline code, so it cannot add Markdown.
pub(crate) fn code(value: &str) -> String {
    if value.is_empty() {
        return "—".to_owned();
    }
    let clean: String = value
        .chars()
        .map(|c| match c {
            '`' => '\'',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    format!("`{clean}`")
}

fn local(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M:%S UTC%:z")
        .to_string()
}

fn list<T: ToString>(values: &[T]) -> String {
    values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn markdown(input: &Input) -> String {
    let a = input.adapter;
    let mut out = String::new();
    let item = |out: &mut String, label: &str, value: &str| {
        let _ = writeln!(out, "- {label} : {}", code(value));
    };
    let _ = writeln!(out, "# {}\n", tr("Segmentation report"));
    let _ = writeln!(
        out,
        "{} — {} {}",
        local(input.generated),
        crate::APP_NAME,
        env!("CARGO_PKG_VERSION")
    );
    if input.simulated {
        let _ = writeln!(out, "\n**{}**", tr("SIMULATED SAMPLE DATA"));
    }

    let _ = writeln!(out, "\n## {}\n", tr("Assessment"));
    let _ = writeln!(out, "{}", assess(a).text());

    let _ = writeln!(out, "\n## {}\n", tr("This device"));
    item(&mut out, tr("Adapter"), &a.name);
    item(&mut out, tr("MAC"), &a.mac);
    item(&mut out, tr("Link rate"), &format_speed(a.link_speed_bps));
    for v4 in &a.ipv4 {
        let value = format!("{} / {}", v4.ip, subnet_mask(v4.prefix));
        item(&mut out, tr("Address / mask"), &value);
    }
    item(&mut out, tr("Default gateway"), &list(&a.gateways));
    let addressing = if a.dhcp { "DHCP" } else { tr("Static") };
    item(&mut out, tr("Addressing"), addressing);
    item(
        &mut out,
        tr("DHCP server"),
        a.dhcp_server.as_deref().unwrap_or(""),
    );
    item(&mut out, tr("DNS servers"), &list(&a.dns_servers));

    let _ = writeln!(out, "\n## {}\n", tr("Switch port (CDP/LLDP)"));
    if input.neighbors.is_empty() {
        let _ = writeln!(out, "{}", tr("No CDP or LLDP advertisement is held."));
    }
    for r in &input.neighbors {
        let n = &r.neighbor;
        let vlan = n.native_vlan.map(|v| v.to_string()).unwrap_or_default();
        let _ = writeln!(
            out,
            "- {} : {} · {} {} · VLAN {} · {}",
            n.protocol.label(),
            code(n.display_name()),
            tr("port"),
            code(&n.port_id),
            code(&vlan),
            code(&n.management_ip_text()),
        );
        if let Some(voice) = n.voice_vlan {
            let _ = writeln!(
                out,
                "  - {} : {}",
                tr("Voice VLAN"),
                code(&voice.to_string())
            );
        }
        if let Some(poe) = &n.poe {
            let _ = writeln!(out, "  - {} : {}", tr("PoE"), code(&poe.summary()));
        }
    }

    let _ = writeln!(out, "\n## {}\n", tr("Observation"));
    match input.listening_since {
        Some(since) => {
            let seconds = (input.generated - since).num_seconds().max(0);
            let _ = writeln!(
                out,
                "{}",
                trf(
                    "Listening since {} ({} min {} s).",
                    &[&local(since), &(seconds / 60), &(seconds % 60)]
                )
            );
        }
        None => {
            let _ = writeln!(
                out,
                "**{}** ({})",
                tr("Capture is not running on this adapter: DHCP and ARP are not being observed."),
                input.capture_status
            );
        }
    }

    let _ = writeln!(out, "\n## {}\n", tr("Last DHCP answer to this device"));
    match input.segment.and_then(|s| s.dhcp.as_ref()) {
        None => {
            let _ = writeln!(out, "{}", tr("None observed."));
        }
        Some((at, d)) => {
            let ip = |v: Option<std::net::Ipv4Addr>| v.map(|v| v.to_string()).unwrap_or_default();
            item(&mut out, tr("Message"), d.message);
            item(&mut out, tr("Seen"), &local(*at));
            item(&mut out, tr("Server"), &ip(d.server_id));
            item(&mut out, tr("Frame source MAC"), &d.source_mac);
            item(&mut out, tr("Relay"), &ip(d.relay));
            item(&mut out, tr("Offered address"), &ip(d.offered_ip));
            item(&mut out, tr("Subnet mask"), &ip(d.subnet_mask));
            item(&mut out, tr("Router"), &list(&d.routers));
            item(&mut out, "DNS", &list(&d.dns));
            item(&mut out, tr("Domain"), d.domain.as_deref().unwrap_or(""));
        }
    }

    let _ = writeln!(out, "\n## {}\n", tr("ARP senders visible on this port"));
    match input.segment.filter(|s| !s.hosts.is_empty()) {
        None => {
            let _ = writeln!(out, "{}", tr("None observed."));
        }
        Some(segment) => {
            for (ip, (mac, seen)) in &segment.hosts {
                let gateway = if a.gateways.contains(&ip.to_string()) {
                    format!(" ({})", tr("gateway"))
                } else {
                    String::new()
                };
                let _ = writeln!(
                    out,
                    "- {} · {} · {}{gateway}",
                    code(&ip.to_string()),
                    code(mac),
                    local(*seen)
                );
            }
        }
    }

    let _ = writeln!(out, "\n## {}\n", tr("Not established by this report"));
    for limit in [
        tr("Which product or policy, if any, enforces segmentation."),
        tr("That hosts which stayed silent are isolated."),
        tr("Unicast traffic between other hosts, which this port does not receive."),
        tr("DHCP details when no lease renewal happened during the observation."),
    ] {
        let _ = writeln!(out, "- {limit}");
    }
    let _ = writeln!(
        out,
        "\n_{}_",
        tr("Contains network identifiers: review before sharing.")
    );
    out
}
