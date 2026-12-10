//! A single DNS A query sent to a chosen server, with its response time.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const MAX_NAME: usize = 253;

#[derive(Debug, Clone, PartialEq)]
pub struct DnsResult {
    pub ms: f64,
    /// 0 = no error, 3 = name does not exist, and so on.
    pub rcode: u8,
    pub addresses: Vec<Ipv4Addr>,
    pub truncated: bool,
}

impl DnsResult {
    pub fn rcode_text(&self) -> &'static str {
        match self.rcode {
            0 => "No error",
            1 => "Format error",
            2 => "Server failure",
            3 => "Name does not exist",
            5 => "Refused",
            _ => "Other error",
        }
    }
}

pub fn build_query(id: u16, name: &str) -> Result<Vec<u8>, String> {
    build_query_type(id, name, 1)
}

/// A query for `qtype` (1 = A, 12 = PTR) of the class IN.
pub fn build_query_type(id: u16, name: &str, qtype: u16) -> Result<Vec<u8>, String> {
    let name = name.trim().trim_end_matches('.');
    if name.is_empty() || name.len() > MAX_NAME {
        return Err("Enter a valid name.".to_owned());
    }
    let mut q = Vec::with_capacity(name.len() + 18);
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]); // recursion desired, 1 question
    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 || !label.is_ascii() {
            return Err("Enter a valid name.".to_owned());
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&qtype.to_be_bytes());
    q.extend_from_slice(&[0, 1]); // class IN
    Ok(q)
}

/// Skips a possibly compressed name and returns the offset after it.
fn skip_name(packet: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = *packet.get(at)?;
        match len {
            0 => return Some(at + 1),
            l if l & 0xC0 == 0xC0 => return Some(at + 2),
            l if l & 0xC0 == 0 => at += 1 + usize::from(l),
            _ => return None,
        }
    }
}

/// Reads a name that may use compression pointers. The jump count is limited,
/// so a loop in a hostile packet ends.
pub fn read_name(packet: &[u8], mut at: usize) -> Option<String> {
    let mut name = String::new();
    for _ in 0..32 {
        let len = *packet.get(at)?;
        match len {
            0 => return Some(name),
            l if l & 0xC0 == 0xC0 => {
                at = usize::from(l & 0x3F) << 8 | usize::from(*packet.get(at + 1)?);
            }
            l if l & 0xC0 == 0 => {
                let label = packet.get(at + 1..at + 1 + usize::from(l))?;
                if !name.is_empty() {
                    name.push('.');
                }
                name.extend(
                    label
                        .iter()
                        .filter(|b| b.is_ascii_graphic())
                        .map(|&b| char::from(b)),
                );
                if name.len() > MAX_NAME {
                    return None;
                }
                at += 1 + usize::from(l);
            }
            _ => return None,
        }
    }
    None
}

struct Record {
    kind: u16,
    /// Offset and length of the record data inside the packet.
    start: usize,
    len: usize,
}

struct Answers {
    rcode: u8,
    truncated: bool,
    records: Vec<Record>,
}

fn answers(packet: &[u8], id: u16) -> Option<Answers> {
    if packet.len() < 12
        || u16::from_be_bytes([packet[0], packet[1]]) != id
        || packet[2] & 0x80 == 0
    {
        return None;
    }
    let questions = u16::from_be_bytes([packet[4], packet[5]]);
    let count = u16::from_be_bytes([packet[6], packet[7]]);
    let mut at = 12;
    for _ in 0..questions {
        at = skip_name(packet, at)? + 4;
    }
    let mut records = Vec::new();
    for _ in 0..count.min(64) {
        at = skip_name(packet, at)?;
        let header = packet.get(at..at + 10)?;
        let kind = u16::from_be_bytes([header[0], header[1]]);
        let len = usize::from(u16::from_be_bytes([header[8], header[9]]));
        packet.get(at + 10..at + 10 + len)?;
        records.push(Record {
            kind,
            start: at + 10,
            len,
        });
        at += 10 + len;
    }
    Some(Answers {
        rcode: packet[3] & 0x0F,
        truncated: packet[2] & 0x02 != 0,
        records,
    })
}

pub fn parse_response(packet: &[u8], id: u16) -> Option<DnsResult> {
    let a = answers(packet, id)?;
    let addresses = a
        .records
        .iter()
        .filter(|r| r.kind == 1)
        .filter_map(|r| <[u8; 4]>::try_from(&packet[r.start..r.start + r.len]).ok())
        .map(Ipv4Addr::from)
        .collect();
    Some(DnsResult {
        ms: 0.0,
        rcode: a.rcode,
        addresses,
        truncated: a.truncated,
    })
}

/// The `in-addr.arpa` or `ip6.arpa` name that holds the PTR record of `ip`.
pub fn reverse_name(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            format!("{}.{}.{}.{}.in-addr.arpa", o[3], o[2], o[1], o[0])
        }
        IpAddr::V6(v6) => {
            let mut name = String::new();
            for byte in v6.octets().iter().rev() {
                name.push_str(&format!("{:x}.{:x}.", byte & 0x0F, byte >> 4));
            }
            name.push_str("ip6.arpa");
            name
        }
    }
}

/// The first PTR name in a response.
pub fn parse_ptr(packet: &[u8], id: u16) -> Option<Option<String>> {
    let a = answers(packet, id)?;
    Some(
        a.records
            .iter()
            .filter(|r| r.kind == 12)
            .find_map(|r| read_name(packet, r.start))
            .filter(|n| !n.is_empty()),
    )
}

/// A transaction ID that is hard to guess without needing a random-number crate.
fn transaction_id() -> u16 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    (nanos ^ (nanos >> 16) ^ std::process::id().rotate_left(7)) as u16
}

/// Sends `packet` to `server` and returns the first well-formed answer.
fn exchange(
    server: SocketAddr,
    packet: &[u8],
    timeout: Duration,
) -> Result<(Vec<u8>, f64), String> {
    let bind = if server.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = UdpSocket::bind(bind).map_err(|e| e.to_string())?;
    let started = Instant::now();
    socket.send_to(packet, server).map_err(|e| e.to_string())?;
    let mut buffer = [0u8; 1500];
    loop {
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err("The DNS server did not answer in time.".to_owned());
        }
        socket
            .set_read_timeout(Some(remaining))
            .map_err(|e| e.to_string())?;
        match socket.recv_from(&mut buffer) {
            // Only the server asked may answer.
            Ok((n, from)) if from.ip() == server.ip() => {
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                return Ok((buffer[..n].to_vec(), ms));
            }
            Ok(_) => {}
            Err(_) => return Err("The DNS server did not answer in time.".to_owned()),
        }
    }
}

pub fn query(server: SocketAddr, name: &str, timeout: Duration) -> Result<DnsResult, String> {
    let id = transaction_id();
    let packet = build_query(id, name)?;
    // An answer with another ID is ignored by waiting for the right one.
    let started = Instant::now();
    loop {
        let remaining = timeout.saturating_sub(started.elapsed());
        let (data, ms) = exchange(server, &packet, remaining)?;
        if let Some(mut result) = parse_response(&data, id) {
            result.ms = ms;
            return Ok(result);
        }
        if started.elapsed() >= timeout {
            return Err("The DNS server did not answer in time.".to_owned());
        }
    }
}

/// The name registered for `ip`, if any. `Ok(None)` means the server answered
/// that there is none.
pub fn reverse(
    server: SocketAddr,
    ip: IpAddr,
    timeout: Duration,
) -> Result<Option<String>, String> {
    let id = transaction_id();
    let packet = build_query_type(id, &reverse_name(ip), 12)?;
    let (data, _) = exchange(server, &packet, timeout)?;
    parse_ptr(&data, id).ok_or_else(|| "The DNS server did not answer in time.".to_owned())
}
