//! Active tests: ping, DNS, port and ARP scan, and the DHCP probe. Unlike the
//! rest of the program these transmit, so they run only after the user has
//! confirmed they are allowed to, one at a time, and every run is journalled.

pub mod arp;
pub mod dhcp;
pub mod dns;
pub mod icmp;
pub mod journal;
pub mod scope;
pub mod stats;
pub mod tcp;

use crate::i18n::tr;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const PING_INTERVAL: Duration = Duration::from_millis(500);
const DNS_TIMEOUT: Duration = Duration::from_millis(3000);

#[derive(Debug, Clone, PartialEq)]
pub enum Test {
    Ping {
        target: String,
        count: u32,
    },
    TcpPing {
        target: String,
        port: u16,
        count: u32,
    },
    Dns {
        server: String,
        name: String,
    },
    Port {
        target: String,
        port: u16,
    },
    ArpScan {
        ip: Ipv4Addr,
        prefix: u8,
    },
}

impl Test {
    pub fn tool(&self) -> &'static str {
        match self {
            Test::Ping { .. } => "icmp-ping",
            Test::TcpPing { .. } => "tcp-ping",
            Test::Dns { .. } => "dns",
            Test::Port { .. } => "tcp-port",
            Test::ArpScan { .. } => "arp-scan",
        }
    }

    /// Interface name of the tool.
    pub fn label(&self) -> &'static str {
        match self {
            Test::Ping { .. } => tr("Ping (ICMP)"),
            Test::TcpPing { .. } => tr("Ping (TCP)"),
            Test::Dns { .. } => tr("DNS"),
            Test::Port { .. } => tr("Test port"),
            Test::ArpScan { .. } => tr("Scan hosts (ARP)"),
        }
    }

    pub fn target(&self) -> String {
        match self {
            Test::Ping { target, .. } => target.clone(),
            Test::TcpPing { target, port, .. } | Test::Port { target, port } => {
                format!("{target}:{port}")
            }
            Test::Dns { server, name } => format!("{name} @ {server}"),
            Test::ArpScan { ip, prefix } => format!("{ip}/{prefix}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ping(stats::PingStats),
    Dns(dns::DnsResult),
    Port(tcp::PortResult),
    Arp {
        scanned: usize,
        found: Vec<(Ipv4Addr, String)>,
    },
    /// An English sentence; the interface translates the known ones.
    Failed(String),
}

fn server_address(server: &str) -> Result<SocketAddr, String> {
    let ip = tcp::resolve_v4(server)?;
    Ok(SocketAddr::from((ip, 53)))
}

/// Runs a test to the end or until `cancel` is set. Blocking: call it from a
/// worker thread.
pub fn run(test: &Test, cancel: &AtomicBool) -> Outcome {
    let result = (|| -> Result<Outcome, String> {
        match test {
            Test::Ping { target, count } => {
                let ip = tcp::resolve_v4(target)?;
                let count = (*count).clamp(1, scope::MAX_PING_COUNT);
                icmp::ping(ip, count, PING_INTERVAL, cancel).map(Outcome::Ping)
            }
            Test::TcpPing {
                target,
                port,
                count,
            } => {
                let ip = tcp::resolve_v4(target)?;
                let count = (*count).clamp(1, scope::MAX_PING_COUNT);
                Ok(Outcome::Ping(tcp::ping(
                    ip,
                    *port,
                    count,
                    PING_INTERVAL,
                    cancel,
                )))
            }
            Test::Dns { server, name } => {
                dns::query(server_address(server)?, name, DNS_TIMEOUT).map(Outcome::Dns)
            }
            Test::Port { target, port } => {
                let ip = tcp::resolve_v4(target)?;
                Ok(Outcome::Port(tcp::probe(ip, *port, tcp::TIMEOUT)))
            }
            Test::ArpScan { ip, prefix } => {
                if !arp::supported() {
                    return Err("The ARP scan is not available here.".to_owned());
                }
                let targets = scope::scan_targets(*ip, *prefix)?;
                let found = arp::scan(*ip, &targets, cancel);
                Ok(Outcome::Arp {
                    scanned: targets.len(),
                    found,
                })
            }
        }
    })();
    result.unwrap_or_else(Outcome::Failed)
}

/// Interface name for a tool as written in the journal.
pub fn tool_label(tool: &str) -> String {
    match tool {
        "icmp-ping" => tr("Ping (ICMP)"),
        "tcp-ping" => tr("Ping (TCP)"),
        "dns" => tr("DNS"),
        "tcp-port" => tr("Test port"),
        "arp-scan" => tr("Scan hosts (ARP)"),
        "dhcp-probe" => tr("Probe DHCP"),
        other => return other.to_owned(),
    }
    .to_owned()
}
