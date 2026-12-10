//! The current Wi-Fi association, asked to the kernel over nl80211 (generic
//! netlink). Read-only and needs no privilege: the same two requests `iw dev
//! <name> link` makes. The parsing is separate from the socket so it can be
//! tested without a Wi-Fi adapter.

use super::WifiLink;

const CTRL_ID: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;

const CMD_GET_INTERFACE: u8 = 5;
const CMD_GET_STATION: u8 = 17;
const ATTR_IFINDEX: u16 = 3;
const ATTR_MAC: u16 = 6;
const ATTR_STA_INFO: u16 = 21;
const ATTR_WIPHY_FREQ: u16 = 38;
const ATTR_SSID: u16 = 52;
const STA_SIGNAL: u16 = 7;
const STA_TX_BITRATE: u16 = 8;
const STA_RX_BITRATE: u16 = 14;
const RATE_BITRATE: u16 = 1;
const RATE_MCS: u16 = 2;
const RATE_BITRATE32: u16 = 5;
const RATE_VHT_MCS: u16 = 6;
const RATE_HE_MCS: u16 = 13;
const RATE_EHT_MCS: u16 = 19;

/// The attributes of a netlink payload as (type, value); a malformed length
/// ends the list.
pub fn attributes(mut data: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while data.len() >= 4 {
        let length = usize::from(u16::from_ne_bytes([data[0], data[1]]));
        // The two top bits are flags (nested, network order), not the type.
        let kind = u16::from_ne_bytes([data[2], data[3]]) & 0x3fff;
        if length < 4 || length > data.len() {
            break;
        }
        out.push((kind, &data[4..length]));
        data = &data[length.next_multiple_of(4).min(data.len())..];
    }
    out
}

fn find<'a>(attrs: &[(u16, &'a [u8])], kind: u16) -> Option<&'a [u8]> {
    attrs.iter().find(|(k, _)| *k == kind).map(|(_, v)| *v)
}

fn number(value: &[u8]) -> Option<u32> {
    match value.len() {
        2 => Some(u32::from(u16::from_ne_bytes(value.try_into().ok()?))),
        4 => Some(u32::from_ne_bytes(value.try_into().ok()?)),
        _ => None,
    }
}

/// Channel number of a centre frequency in MHz (2.4, 5 and 6 GHz bands).
pub fn channel(mhz: u32) -> Option<u32> {
    match mhz {
        2484 => Some(14),
        2412..=2472 => Some((mhz - 2407) / 5),
        5160..=5885 => Some((mhz - 5000) / 5),
        5935 => Some(2),
        5955..=7115 => Some((mhz - 5950) / 5),
        _ => None,
    }
}

/// 0 to 100 from dBm, on the usual scale (-100 dBm to -50 dBm).
pub fn signal_percent(dbm: i32) -> u8 {
    (2 * (dbm.clamp(-100, -50) + 100)) as u8
}

/// Megabits per second and, when the rate says it, the Wi-Fi generation.
fn rate(nested: &[u8]) -> (u32, Option<&'static str>) {
    let attrs = attributes(nested);
    // BITRATE32 replaces the 16-bit field, which cannot hold fast rates.
    let tenths = find(&attrs, RATE_BITRATE32)
        .or_else(|| find(&attrs, RATE_BITRATE))
        .and_then(number)
        .unwrap_or(0);
    let standard = [
        (RATE_EHT_MCS, "Wi-Fi 7 (802.11be)"),
        (RATE_HE_MCS, "Wi-Fi 6 (802.11ax)"),
        (RATE_VHT_MCS, "Wi-Fi 5 (802.11ac)"),
        (RATE_MCS, "Wi-Fi 4 (802.11n)"),
    ]
    .into_iter()
    .find(|(kind, _)| find(&attrs, *kind).is_some())
    .map(|(_, name)| name);
    (tenths / 10, standard)
}

/// Fills `link` from the attributes of an interface answer (SSID, frequency).
pub fn read_interface(link: &mut WifiLink, payload: &[u8]) {
    let attrs = attributes(payload);
    if let Some(ssid) = find(&attrs, ATTR_SSID) {
        link.ssid = String::from_utf8_lossy(ssid).into_owned();
    }
    link.channel = find(&attrs, ATTR_WIPHY_FREQ)
        .and_then(number)
        .and_then(channel);
}

/// Fills `link` from a station answer: the access point of a connected client.
/// False when the payload describes no station.
pub fn read_station(link: &mut WifiLink, payload: &[u8]) -> bool {
    let attrs = attributes(payload);
    let (Some(mac), Some(info)) = (find(&attrs, ATTR_MAC), find(&attrs, ATTR_STA_INFO)) else {
        return false;
    };
    let hex: Vec<String> = mac.iter().map(|b| format!("{b:02X}")).collect();
    link.bssid = hex.join("-");
    let info = attributes(info);
    if let Some(&[dbm]) = find(&info, STA_SIGNAL) {
        let dbm = i32::from(dbm as i8);
        link.signal_dbm = Some(dbm);
        link.signal_percent = signal_percent(dbm);
    }
    let (rx, rx_standard) = find(&info, STA_RX_BITRATE).map_or((0, None), rate);
    let (tx, tx_standard) = find(&info, STA_TX_BITRATE).map_or((0, None), rate);
    link.rx_mbps = rx;
    link.tx_mbps = tx;
    // Legacy rates carry no MCS: the generation then stays unnamed.
    link.standard = tx_standard.or(rx_standard).unwrap_or("");
    true
}

/// A generic netlink socket.
struct Socket(libc::c_int);

impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: the descriptor is owned by this value and closed once.
        unsafe { libc::close(self.0) };
    }
}

impl Socket {
    fn open() -> Option<Socket> {
        // SAFETY: plain socket creation; the result is checked.
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                libc::NETLINK_GENERIC,
            )
        };
        if fd < 0 {
            return None;
        }
        let socket = Socket(fd);
        let timeout = libc::timeval {
            tv_sec: 0,
            tv_usec: 500_000,
        };
        // SAFETY: the option value is a timeval of the size given.
        let set = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&raw const timeout).cast(),
                size_of_val(&timeout) as libc::socklen_t,
            )
        };
        (set == 0).then_some(socket)
    }

    /// Sends one request and returns the attribute payload of every answer.
    /// `None` when the kernel answers with an error or not at all.
    fn request(
        &self,
        family: u16,
        command: u8,
        dump: bool,
        attr: (u16, &[u8]),
    ) -> Option<Vec<Vec<u8>>> {
        let attr_length = 4 + attr.1.len();
        let total = 16 + 4 + attr_length.next_multiple_of(4);
        let mut flags = libc::NLM_F_REQUEST as u16;
        // A dump ends with NLMSG_DONE; a single request with an acknowledgement.
        flags |= if dump {
            libc::NLM_F_DUMP
        } else {
            libc::NLM_F_ACK
        } as u16;
        let mut message = Vec::with_capacity(total);
        message.extend_from_slice(&(total as u32).to_ne_bytes());
        message.extend_from_slice(&family.to_ne_bytes());
        message.extend_from_slice(&flags.to_ne_bytes());
        message.extend_from_slice(&1u32.to_ne_bytes()); // sequence
        message.extend_from_slice(&0u32.to_ne_bytes()); // port: the kernel fills it
        message.extend_from_slice(&[command, 1, 0, 0]);
        message.extend_from_slice(&(attr_length as u16).to_ne_bytes());
        message.extend_from_slice(&attr.0.to_ne_bytes());
        message.extend_from_slice(attr.1);
        message.resize(total, 0);
        // SAFETY: the buffer is valid for its length; an unconnected netlink
        // socket sends to the kernel.
        let sent = unsafe { libc::send(self.0, message.as_ptr().cast(), message.len(), 0) };
        if sent != message.len() as isize {
            return None;
        }

        let mut out = Vec::new();
        let mut buffer = vec![0u8; 32 * 1024];
        // Bounded so that a confused answer cannot loop for ever.
        for _ in 0..64 {
            // SAFETY: the buffer is writable for its length.
            let n = unsafe { libc::recv(self.0, buffer.as_mut_ptr().cast(), buffer.len(), 0) };
            if n < 16 {
                return None;
            }
            let mut data = &buffer[..n as usize];
            while data.len() >= 16 {
                let length = u32::from_ne_bytes(data[0..4].try_into().ok()?) as usize;
                let kind = u16::from_ne_bytes(data[4..6].try_into().ok()?);
                if length < 16 || length > data.len() {
                    return None;
                }
                if i32::from(kind) == libc::NLMSG_DONE {
                    return Some(out);
                }
                if i32::from(kind) == libc::NLMSG_ERROR {
                    // Error code 0 is the acknowledgement.
                    let code = data.get(16..20)?;
                    return (code == [0; 4]).then_some(out);
                }
                if length >= 20 {
                    out.push(data[20..length].to_vec());
                }
                data = &data[length.next_multiple_of(4).min(data.len())..];
            }
        }
        None
    }
}

/// The association of the interface with this index, when it is a connected
/// Wi-Fi client.
pub fn link(ifindex: u32) -> Option<WifiLink> {
    let socket = Socket::open()?;
    let answer = socket.request(
        CTRL_ID,
        CTRL_CMD_GETFAMILY,
        false,
        (CTRL_ATTR_FAMILY_NAME, b"nl80211\0"),
    )?;
    let family = answer.iter().find_map(|payload| {
        let id = find(&attributes(payload), CTRL_ATTR_FAMILY_ID)?;
        Some(u16::from_ne_bytes(id.try_into().ok()?))
    })?;
    let index = ifindex.to_ne_bytes();
    let mut link = WifiLink::default();
    let station = socket.request(family, CMD_GET_STATION, true, (ATTR_IFINDEX, &index))?;
    if !station.iter().any(|p| read_station(&mut link, p)) {
        return None;
    }
    // Optional: without it the SSID and channel stay empty.
    if let Some(answers) = socket.request(family, CMD_GET_INTERFACE, false, (ATTR_IFINDEX, &index))
    {
        for payload in &answers {
            read_interface(&mut link, payload);
        }
    }
    Some(link)
}
