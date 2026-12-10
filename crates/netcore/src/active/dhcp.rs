//! A DHCP Discover probe. It asks the servers what they would offer but never
//! sends a Request, so no lease is taken and the adapter keeps its address.
//! The Offer is heard by the passive capture, which is how its delay is timed.

use crate::netwatch::Dhcp;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

/// Options asked for, so the Offer carries what a diagnosis needs.
const REQUESTED: [u8; 14] = [1, 3, 6, 12, 15, 26, 28, 42, 43, 51, 66, 67, 119, 121];

/// A broadcast Discover for `mac`. The broadcast flag makes the server answer
/// to everyone, which the capture can see even though no socket is bound to
/// port 68.
pub fn discover(mac: [u8; 6], xid: u32) -> Vec<u8> {
    let mut p = vec![0u8; 236];
    p[0] = 1; // BOOTREQUEST
    p[1] = 1; // Ethernet
    p[2] = 6;
    p[4..8].copy_from_slice(&xid.to_be_bytes());
    p[10] = 0x80; // broadcast flag
    p[28..34].copy_from_slice(&mac);
    p.extend_from_slice(&[0x63, 0x82, 0x53, 0x63]);
    p.extend_from_slice(&[53, 1, 1]); // Discover
    p.extend_from_slice(&[61, 7, 1]); // client identifier: hardware type + MAC
    p.extend_from_slice(&mac);
    p.push(55);
    p.push(REQUESTED.len() as u8);
    p.extend_from_slice(&REQUESTED);
    p.push(255);
    p
}

/// Sends the Discover from `local` (the adapter's address, when it has one) to
/// the limited broadcast address.
pub fn send(local: Option<Ipv4Addr>, packet: &[u8]) -> Result<(), String> {
    let socket = UdpSocket::bind(SocketAddr::from((
        local.unwrap_or(Ipv4Addr::UNSPECIFIED),
        0,
    )))
    .map_err(|e| e.to_string())?;
    socket.set_broadcast(true).map_err(|e| e.to_string())?;
    socket
        .send_to(packet, (Ipv4Addr::BROADCAST, 67))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// A transaction ID that differs from one run to the next.
pub fn transaction_id() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.subsec_nanos());
    nanos ^ std::process::id().rotate_left(13) ^ 0x5eed_c0de
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProbeResult {
    Offer {
        /// Discover sent to Offer seen, in milliseconds.
        ms: f64,
        offer: Box<Dhcp>,
    },
    NoOffer,
    /// An English sentence; the interface translates the known ones.
    Failed(String),
}
