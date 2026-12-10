//! ICMP echo through a datagram socket, which needs no raw socket and
//! no privileges.

use super::stats::PingStats;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const TIMEOUT: Duration = Duration::from_millis(2000);

/// ICMP echo through an unprivileged ICMP datagram socket. The kernel fills
/// in the identifier and the checksum; it needs the user's group to be inside
/// `net.ipv4.ping_group_range`, which most distributions allow.
fn echo(ip: Ipv4Addr, timeout: Duration) -> Result<Option<f64>, String> {
    use std::time::Instant;
    // SAFETY: plain socket calls on a descriptor closed on every path; the
    // buffers are as large as the lengths passed with them.
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, libc::IPPROTO_ICMP);
        if fd < 0 {
            return Err(
                "Could not open an ICMP socket: the system does not allow it (see net.ipv4.ping_group_range).".to_owned(),
            );
        }
        let wait = libc::timeval {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_usec: timeout.subsec_micros() as libc::suseconds_t,
        };
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const wait).cast(),
            size_of::<libc::timeval>() as libc::socklen_t,
        );
        // Echo request: type 8, code 0, checksum and id left to the kernel, sequence 1.
        let mut packet = [0u8; 40];
        packet[0] = 8;
        packet[7] = 1;
        packet[8..].copy_from_slice(b"abcdefghijklmnopqrstuvwabcdefghi");
        let mut to: libc::sockaddr_in = std::mem::zeroed();
        to.sin_family = libc::AF_INET as libc::sa_family_t;
        to.sin_addr.s_addr = u32::from_ne_bytes(ip.octets());
        let started = Instant::now();
        let sent = libc::sendto(
            fd,
            packet.as_ptr().cast(),
            packet.len(),
            0,
            (&raw const to).cast(),
            size_of::<libc::sockaddr_in>() as libc::socklen_t,
        );
        if sent < 0 {
            libc::close(fd);
            // An unreachable network is a lost ping, not a broken service.
            return Ok(None);
        }
        let mut reply = [0u8; 128];
        let mut result = None;
        // Other ICMP traffic can arrive first, so read until the deadline.
        while started.elapsed() < timeout {
            let got = libc::recv(fd, reply.as_mut_ptr().cast(), reply.len(), 0);
            if got < 8 {
                break;
            }
            // Type 0 is an echo reply; anything else is an error report.
            if reply[0] == 0 {
                result = Some(started.elapsed().as_secs_f64() * 1000.0);
                break;
            }
            if reply[0] == 3 || reply[0] == 11 {
                break;
            }
        }
        libc::close(fd);
        Ok(result)
    }
}

pub fn ping(
    ip: Ipv4Addr,
    count: u32,
    interval: Duration,
    cancel: &AtomicBool,
) -> Result<PingStats, String> {
    let mut samples = Vec::new();
    let mut sent = 0;
    for i in 0..count {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if i > 0 {
            std::thread::sleep(interval);
        }
        sent += 1;
        if let Some(ms) = echo(ip, TIMEOUT)? {
            samples.push(ms);
        }
    }
    Ok(PingStats::from_samples(sent, 0, &samples))
}
