//! The helper's job: hear CDP, LLDP, ARP and DHCP on the wired and Wi-Fi
//! adapters and hand each frame to the one client, after the index of the
//! adapter it was heard on. It sends one thing only: a DHCP
//! Discover that it builds itself, when the client says [`PROBE`]. Nothing else
//! the client writes is acted on.

use crate::net::{self, Iface, Received, check};
use netcore::active::dhcp;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::time::{Duration, Instant};

/// The one thing the client may say, followed by an adapter's index.
pub const PROBE: &[u8] = b"dhcp-discover";
/// Whoever asks, no more than one probe in this time.
const PROBE_EVERY: Duration = Duration::from_secs(5);

const fn op(code: u16, jt: u8, jf: u8, k: u32) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

const LOAD_HALF: u16 = 0x28;
const LOAD_WORD: u16 = 0x20;
const LOAD_BYTE: u16 = 0x30;
/// Half word at X + k.
const LOAD_HALF_AT_X: u16 = 0x48;
/// X = the length of the IPv4 header.
const LOAD_IP_LENGTH: u16 = 0xb1;
const JUMP_SET: u16 = 0x45;
const JUMP_EQUAL: u16 = 0x15;
const RETURN: u16 = 0x06;
/// The kernel's "packet type" of the frame (SKF_AD_OFF + SKF_AD_PKTTYPE).
const PACKET_TYPE: u32 = 0xffff_f004;
/// PACKET_OUTGOING: a frame this machine sends, which a packet socket also sees.
const OUTGOING: u32 = 4;

/// Kernel filter: LLDP (ethertype 88cc), the Cisco address 01:00:0c:cc:cc:cc
/// that carries CDP, ARP, and DHCP (UDP to port 67 or 68, first fragment). No
/// other traffic ever reaches the helper. Frames the device sends itself are
/// dropped: with an LLDP daemon running, it would otherwise show up as its own
/// neighbor.
pub const FILTER: [libc::sock_filter; 20] = [
    op(LOAD_WORD, 0, 0, PACKET_TYPE),
    op(JUMP_EQUAL, 17, 0, OUTGOING),
    op(LOAD_HALF, 0, 0, 12),
    op(JUMP_EQUAL, 14, 0, 0x88cc),
    op(JUMP_EQUAL, 13, 0, 0x0806),
    op(JUMP_EQUAL, 0, 8, 0x0800),
    // IPv4: UDP, not a later fragment, to a DHCP port.
    op(LOAD_BYTE, 0, 0, 23),
    op(JUMP_EQUAL, 0, 11, 17),
    op(LOAD_HALF, 0, 0, 20),
    op(JUMP_SET, 9, 0, 0x1fff),
    op(LOAD_IP_LENGTH, 0, 0, 14),
    op(LOAD_HALF_AT_X, 0, 0, 16),
    op(JUMP_EQUAL, 5, 0, 67),
    op(JUMP_EQUAL, 4, 5, 68),
    // CDP's group address.
    op(LOAD_WORD, 0, 0, 0),
    op(JUMP_EQUAL, 0, 3, 0x0100_0ccc),
    op(LOAD_HALF, 0, 0, 4),
    op(JUMP_EQUAL, 0, 1, 0xcccc),
    op(RETURN, 0, 0, 0xffff),
    op(RETURN, 0, 0, 0),
];

/// Group addresses the adapter must accept: the three of LLDP and CDP's.
const GROUPS: [[u8; 6]; 4] = [
    [0x01, 0x80, 0xc2, 0x00, 0x00, 0x0e],
    [0x01, 0x80, 0xc2, 0x00, 0x00, 0x03],
    [0x01, 0x80, 0xc2, 0x00, 0x00, 0x00],
    [0x01, 0x00, 0x0c, 0xcc, 0xcc, 0xcc],
];

fn set_option<T>(fd: RawFd, level: libc::c_int, name: libc::c_int, value: &T) -> io::Result<()> {
    // SAFETY: the option value is a `T` of the size given.
    check(unsafe {
        libc::setsockopt(
            fd,
            level,
            name,
            std::ptr::from_ref(value).cast(),
            size_of::<T>() as libc::socklen_t,
        )
    })?;
    Ok(())
}

/// A packet socket on one adapter, filtered before it is bound so that no
/// other frame is ever queued. Needs CAP_NET_RAW.
pub fn open(index: u32) -> io::Result<OwnedFd> {
    // Protocol 0: nothing is received until the bind below.
    // SAFETY: plain socket creation; the result is checked.
    let fd = check(unsafe {
        libc::socket(
            libc::AF_PACKET,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        )
    })?;
    // SAFETY: a fresh descriptor that nothing else owns.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    let program = libc::sock_fprog {
        len: FILTER.len() as u16,
        filter: FILTER.as_ptr().cast_mut(),
    };
    set_option(fd, libc::SOL_SOCKET, libc::SO_ATTACH_FILTER, &program)?;
    // SAFETY: all-zero is a valid sockaddr_ll.
    let mut address: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    address.sll_family = libc::AF_PACKET as u16;
    address.sll_protocol = (libc::ETH_P_ALL as u16).to_be();
    address.sll_ifindex = index as i32;
    // SAFETY: `address` is a sockaddr_ll of the length given.
    check(unsafe {
        libc::bind(
            fd,
            (&raw const address).cast(),
            size_of_val(&address) as libc::socklen_t,
        )
    })?;
    for group in GROUPS {
        // SAFETY: all-zero is a valid packet_mreq.
        let mut request: libc::packet_mreq = unsafe { std::mem::zeroed() };
        request.mr_ifindex = index as i32;
        request.mr_type = libc::PACKET_MR_MULTICAST as u16;
        request.mr_alen = 6;
        request.mr_address[..6].copy_from_slice(&group);
        set_option(fd, libc::SOL_PACKET, libc::PACKET_ADD_MEMBERSHIP, &request)?;
    }
    Ok(socket)
}

/// Why `relay` came back.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    /// The client closed its side.
    ClientGone,
    /// The time given passed: the caller may look for new adapters.
    Timeout,
    /// The client asked for a DHCP probe on this adapter.
    Probe(u32),
}

/// The message asking for a probe on adapter `index`.
pub fn probe_request(index: u32) -> Vec<u8> {
    [PROBE, &index.to_be_bytes()].concat()
}

/// A frame as the client receives it: the adapter's index, then the frame.
pub fn tagged(index: u32, frame: &[u8]) -> Vec<u8> {
    [&index.to_be_bytes()[..], frame].concat()
}

/// The two parts of such a message.
pub fn untagged(message: &[u8]) -> Option<(u32, &[u8])> {
    let (index, frame) = message.split_first_chunk::<4>()?;
    Some((u32::from_be_bytes(*index), frame))
}

/// Forwards frames from `sources` (each with its adapter's index) to `client`,
/// one message per frame, until the client leaves or `timeout_ms` passes
/// without anything to do.
pub fn relay(sources: &[(RawFd, u32)], client: RawFd, timeout_ms: i32) -> io::Result<Ended> {
    let watch = |fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let mut fds: Vec<libc::pollfd> = std::iter::once(client)
        .chain(sources.iter().map(|&(fd, _)| fd))
        .map(watch)
        .collect();
    let mut buffer = [0u8; 2048];
    loop {
        // SAFETY: `fds` is valid for its length.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if ready == 0 {
            return Ok(Ended::Timeout);
        }
        // Apart from the probe, what the client says is read and thrown away.
        if fds[0].revents != 0 {
            match net::receive(client, &mut buffer) {
                Received::Closed => return Ok(Ended::ClientGone),
                Received::Message(n) => {
                    if let Some(index) = buffer[..n]
                        .strip_prefix(PROBE)
                        .and_then(|rest| rest.try_into().ok())
                    {
                        return Ok(Ended::Probe(u32::from_be_bytes(index)));
                    }
                }
                Received::Nothing => {}
            }
        }
        for (source, &(_, index)) in fds.iter_mut().skip(1).zip(sources) {
            if source.revents == 0 {
                continue;
            }
            match net::receive(source.fd, &mut buffer) {
                Received::Message(n) => {
                    // A client that does not read loses frames; it never
                    // stalls the helper.
                    if let Err(e) = net::send(client, &tagged(index, &buffer[..n]))
                        && e.kind() != io::ErrorKind::WouldBlock
                    {
                        return Ok(Ended::ClientGone);
                    }
                }
                // An adapter that went away: stop watching it until the
                // adapters are listed again.
                Received::Closed if source.revents & (libc::POLLHUP | libc::POLLNVAL) != 0 => {
                    source.fd = -1;
                }
                Received::Nothing | Received::Closed => {}
            }
        }
    }
}

/// The Ethernet frame of a DHCP Discover for `mac`: from 0.0.0.0 to everyone,
/// so the adapter needs no address.
pub fn discover_frame(mac: [u8; 6], xid: u32) -> Vec<u8> {
    let mut payload = dhcp::discover(mac, xid);
    // The BOOTP minimum, which some servers insist on.
    payload.resize(payload.len().max(300), 0);
    let udp = 8 + payload.len() as u16;
    let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0];
    ip[2..4].copy_from_slice(&(20 + udp).to_be_bytes());
    ip.extend([0, 0, 0, 0, 255, 255, 255, 255]);
    let mut sum: u32 = ip
        .chunks(2)
        .map(|p| u32::from(u16::from_be_bytes([p[0], p[1]])))
        .sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    ip[10..12].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    let mut frame = vec![0xff; 6];
    frame.extend(mac);
    frame.extend([0x08, 0x00]);
    frame.extend(ip);
    frame.extend(68u16.to_be_bytes());
    frame.extend(67u16.to_be_bytes());
    frame.extend(udp.to_be_bytes());
    // No UDP checksum: IPv4 allows it.
    frame.extend([0, 0]);
    frame.extend(payload);
    frame
}

fn mac_bytes(text: &str) -> Option<[u8; 6]> {
    let mut out = [0; 6];
    let mut parts = text.split(':');
    for byte in &mut out {
        *byte = u8::from_str_radix(parts.next()?, 16).ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// Sends the probe on one adapter, if it is one of ours and has a link, and
/// tells the client what was sent, so it can match the offers to it.
fn probe(captures: &[OwnedFd], ifaces: &[Iface], index: u32, client: RawFd) {
    for (socket, iface) in captures.iter().zip(ifaces) {
        let wanted = iface.index == index && iface.carrier;
        let Some(mac) = mac_bytes(&iface.mac).filter(|_| wanted) else {
            continue;
        };
        let frame = discover_frame(mac, dhcp::transaction_id());
        // The client is told first: an offer can come back at once.
        let _ = net::send(client, &tagged(index, &frame));
        if let Err(e) = net::send(socket.as_raw_fd(), &frame) {
            eprintln!("zeronetcdp-helper: probe on {}: {e}", iface.name);
        }
    }
}

/// Serves one client until it leaves, following adapters that appear and
/// disappear (a USB adapter plugged in later).
pub fn serve(client: &OwnedFd, sys: &Path) -> io::Result<()> {
    let mut listed: Vec<u32> = Vec::new();
    let mut captures: Vec<OwnedFd> = Vec::new();
    let mut probed: Option<Instant> = None;
    loop {
        let ifaces = net::adapters(sys);
        let now: Vec<u32> = ifaces.iter().map(|i| i.index).collect();
        if now != listed {
            captures = now.iter().map(|&i| open(i)).collect::<io::Result<_>>()?;
            listed = now;
        }
        let sources: Vec<(RawFd, u32)> = captures
            .iter()
            .zip(&listed)
            .map(|(socket, &index)| (socket.as_raw_fd(), index))
            .collect();
        match relay(&sources, client.as_raw_fd(), 5_000)? {
            Ended::ClientGone => return Ok(()),
            Ended::Probe(index) if probed.is_none_or(|at| at.elapsed() >= PROBE_EVERY) => {
                probed = Some(Instant::now());
                probe(&captures, &net::adapters(sys), index, client.as_raw_fd());
            }
            Ended::Probe(_) | Ended::Timeout => {}
        }
    }
}
