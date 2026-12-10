//! TCP connection timing: a connect-based ping and the open-port test. A full
//! handshake is used, so the time measured is the SYN to SYN/ACK round trip.

use super::stats::PingStats;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Some systems report a refused connection only after retrying the SYN, about two
/// seconds on a closed port. A shorter limit would show a closed port as
/// filtered.
pub const TIMEOUT: Duration = Duration::from_millis(3500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortState {
    /// The handshake completed.
    Open,
    /// The host answered with a reset.
    Closed,
    /// No answer: a firewall drops it, or the host is down.
    Filtered,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortResult {
    pub state: PortState,
    pub ms: Option<f64>,
}

/// First IPv4 address of a name or literal.
pub fn resolve_v4(host: &str) -> Result<Ipv4Addr, String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("Enter a target.".to_owned());
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(ip);
    }
    (host, 0)
        .to_socket_addrs()
        .map_err(|_| "The name could not be resolved.".to_owned())?
        .find_map(|a| match a {
            SocketAddr::V4(v4) => Some(*v4.ip()),
            SocketAddr::V6(_) => None,
        })
        .ok_or_else(|| "The name has no IPv4 address.".to_owned())
}

pub fn probe(ip: Ipv4Addr, port: u16, timeout: Duration) -> PortResult {
    let started = Instant::now();
    let result = TcpStream::connect_timeout(&SocketAddr::V4(SocketAddrV4::new(ip, port)), timeout);
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok(_) => PortResult {
            state: PortState::Open,
            ms: Some(ms),
        },
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => PortResult {
            state: PortState::Closed,
            ms: Some(ms),
        },
        Err(_) => PortResult {
            state: PortState::Filtered,
            ms: None,
        },
    }
}

/// Repeated connections. An open port and a reset both prove the host answered;
/// resets are counted separately.
pub fn ping(
    ip: Ipv4Addr,
    port: u16,
    count: u32,
    interval: Duration,
    cancel: &AtomicBool,
) -> PingStats {
    let mut samples = Vec::new();
    let (mut sent, mut refused) = (0, 0);
    for i in 0..count {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if i > 0 {
            std::thread::sleep(interval);
        }
        sent += 1;
        let r = probe(ip, port, TIMEOUT);
        if let Some(ms) = r.ms {
            samples.push(ms);
            if r.state == PortState::Closed {
                refused += 1;
            }
        }
    }
    PingStats::from_samples(sent, refused, &samples)
}
