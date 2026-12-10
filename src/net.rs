//! The helper's socket, the wired adapters and their link changes.

use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub const SOCKET: &str = "/run/zeronetcdp/helper.sock";

/// A wired Ethernet adapter, from sysfs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Iface {
    pub name: String,
    pub index: u32,
    pub mac: String,
    /// A cable with a live link.
    pub carrier: bool,
    pub speed_mbps: Option<u32>,
    pub full_duplex: Option<bool>,
    pub wireless: bool,
}

/// The wired adapters, where CDP and LLDP mean something.
pub fn wired(root: &Path) -> Vec<Iface> {
    let mut out = adapters(root);
    out.retain(|i| !i.wireless);
    out
}

/// Real adapters under `root` (normally `/sys/class/net`) of the Ethernet
/// type: wired and Wi-Fi.
pub fn adapters(root: &Path) -> Vec<Iface> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<Iface> = entries
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            let read = |f: &str| {
                fs::read_to_string(dir.join(f))
                    .ok()
                    .map(|s| s.trim().to_owned())
            };
            let wireless = dir.join("wireless").exists() || dir.join("phy80211").exists();
            if !dir.join("device").exists() || read("type").as_deref() != Some("1") {
                return None;
            }
            let carrier = read("carrier").as_deref() == Some("1");
            Some(Iface {
                name: entry.file_name().to_string_lossy().into_owned(),
                index: read("ifindex")?.parse().ok()?,
                mac: read("address").unwrap_or_default().to_uppercase(),
                carrier,
                // Without a link the speed file holds -1 or cannot be read.
                speed_mbps: read("speed")
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|_| carrier),
                full_duplex: match read("duplex").as_deref() {
                    Some("full") if carrier => Some(true),
                    Some("half") if carrier => Some(false),
                    _ => None,
                },
                wireless,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub(crate) fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn socket(domain: libc::c_int, kind: libc::c_int, protocol: libc::c_int) -> io::Result<OwnedFd> {
    // SAFETY: plain socket creation; the result is checked.
    let fd = check(unsafe { libc::socket(domain, kind | libc::SOCK_CLOEXEC, protocol) })?;
    // SAFETY: a fresh descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn unix_address(path: &Path) -> io::Result<libc::sockaddr_un> {
    // SAFETY: all-zero is a valid sockaddr_un.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let bytes = path.as_os_str().as_bytes();
    // The last byte stays zero.
    if bytes.len() >= address.sun_path.len() {
        return Err(io::Error::other("socket path too long"));
    }
    for (to, from) in address.sun_path.iter_mut().zip(bytes) {
        *to = *from as libc::c_char;
    }
    Ok(address)
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: fcntl on a descriptor the caller owns.
    let flags = check(unsafe { libc::fcntl(fd, libc::F_GETFL) })?;
    // SAFETY: as above.
    check(unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) })?;
    Ok(())
}

/// Connects to the helper; the socket is non-blocking, one frame per message.
pub fn connect(path: &Path) -> io::Result<OwnedFd> {
    let fd = socket(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0)?;
    let address = unix_address(path)?;
    // SAFETY: `address` is a sockaddr_un of the length given.
    check(unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&raw const address).cast(),
            size_of_val(&address) as libc::socklen_t,
        )
    })?;
    set_nonblocking(fd.as_raw_fd())?;
    Ok(fd)
}

/// A listening socket at `path`, for development and tests; on the device
/// systemd creates it.
pub fn listen(path: &Path) -> io::Result<OwnedFd> {
    let _ = fs::remove_file(path);
    let fd = socket(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0)?;
    let address = unix_address(path)?;
    // SAFETY: `address` is a sockaddr_un of the length given.
    check(unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&raw const address).cast(),
            size_of_val(&address) as libc::socklen_t,
        )
    })?;
    // SAFETY: a bound socket.
    check(unsafe { libc::listen(fd.as_raw_fd(), 1) })?;
    Ok(fd)
}

/// Waits for one client.
pub fn accept(listener: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: no address is wanted back.
    let fd = check(unsafe {
        libc::accept4(
            listener,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            libc::SOCK_CLOEXEC,
        )
    })?;
    // SAFETY: a fresh descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// What one read of a non-blocking message socket gave.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    Message(usize),
    Nothing,
    Closed,
}

pub fn receive(fd: RawFd, buffer: &mut [u8]) -> Received {
    // SAFETY: the buffer is writable for its length.
    let n = unsafe {
        libc::recv(
            fd,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            libc::MSG_DONTWAIT,
        )
    };
    match n {
        0 => Received::Closed,
        n if n > 0 => Received::Message(n as usize),
        _ => match io::Error::last_os_error().kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Received::Nothing,
            _ => Received::Closed,
        },
    }
}

/// A socket that becomes readable when a link, an adapter or an IPv4 address
/// changes, so the app never has to poll.
pub fn link_events() -> io::Result<OwnedFd> {
    let fd = socket(libc::AF_NETLINK, libc::SOCK_RAW, libc::NETLINK_ROUTE)?;
    // SAFETY: all-zero is a valid sockaddr_nl.
    let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    address.nl_groups = (libc::RTMGRP_LINK | libc::RTMGRP_IPV4_IFADDR) as u32;
    // SAFETY: `address` is a sockaddr_nl of the length given.
    check(unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&raw const address).cast(),
            size_of_val(&address) as libc::socklen_t,
        )
    })?;
    set_nonblocking(fd.as_raw_fd())?;
    Ok(fd)
}

/// Sends one message, without waiting: a peer that does not read loses it.
pub fn send(fd: RawFd, data: &[u8]) -> io::Result<()> {
    // SAFETY: the buffer is valid for its length.
    let n = unsafe {
        libc::send(
            fd,
            data.as_ptr().cast(),
            data.len(),
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
