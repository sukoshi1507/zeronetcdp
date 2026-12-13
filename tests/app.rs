//! Host tests: the filter, the relay, the adapters and the screens. Capturing
//! itself needs CAP_NET_RAW and is tried on the device.

use chrono::Utc;
use gh0st_app::testing::Driver;
use netcore::platform::{Adapter, Address, WifiLink};
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use zeronetcdp::capture::{self, Ended, FILTER};
use zeronetcdp::neighbors::Neighbors;
use zeronetcdp::net::{self, Iface, Received};
use zeronetcdp::ui::{self, Home};
use zeronetcdp::wifi_radar::Radar;
use zeronetcdp::{netinfo, tools};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zeronetcdp-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn tlv(kind: u8, value: &[u8]) -> Vec<u8> {
    let head = (u16::from(kind) << 9 | value.len() as u16).to_be_bytes();
    [&head[..], value].concat()
}

fn lldp(name: &str, port: &str, ttl: u16) -> Vec<u8> {
    let mut f = vec![0x01, 0x80, 0xc2, 0, 0, 0x0e, 2, 0, 0, 0, 0, 1, 0x88, 0xcc];
    f.extend(tlv(1, &[4, 2, 0, 0, 0, 0, 1])); // chassis: a MAC
    f.extend(tlv(2, &[&[5u8], port.as_bytes()].concat())); // interface name
    f.extend(tlv(3, &ttl.to_be_bytes()));
    f.extend(tlv(5, name.as_bytes()));
    f.extend(tlv(127, &[0x00, 0x80, 0xc2, 1, 0, 20])); // port VLAN 20
    f.extend(tlv(0, &[]));
    f
}

/// The kernel filter, interpreted: the instructions it uses.
fn accepted(frame: &[u8]) -> bool {
    run_filter(frame, 2) // PACKET_MULTICAST: a received group frame
}

fn run_filter(frame: &[u8], packet_type: u32) -> bool {
    let load = |at: usize, n: usize| -> Option<u32> {
        frame
            .get(at..at + n)
            .map(|b| b.iter().fold(0, |v, &x| v << 8 | u32::from(x)))
    };
    let (mut pc, mut a, mut x) = (0usize, 0u32, 0u32);
    loop {
        let i = FILTER[pc];
        pc += 1;
        match i.code {
            0x20 if i.k == 0xffff_f004 => a = packet_type,
            0x28 | 0x20 | 0x30 | 0x48 => {
                let (at, n) = match i.code {
                    0x20 => (i.k as usize, 4),
                    0x28 => (i.k as usize, 2),
                    0x30 => (i.k as usize, 1),
                    _ => ((x + i.k) as usize, 2),
                };
                match load(at, n) {
                    Some(v) => a = v,
                    None => return false,
                }
            }
            0xb1 => match load(i.k as usize, 1) {
                Some(v) => x = (v & 0xf) * 4,
                None => return false,
            },
            0x45 => pc += usize::from(if a & i.k != 0 { i.jt } else { i.jf }),
            0x15 => pc += usize::from(if a == i.k { i.jt } else { i.jf }),
            0x06 => return i.k > 0,
            other => panic!("unexpected instruction {other:#x}"),
        }
    }
}

#[test]
fn the_filter_lets_through_discovery_only() {
    assert!(accepted(&lldp("sw", "1", 120)));
    let ether = |dst: [u8; 6], kind: u16| {
        let mut f = dst.to_vec();
        f.extend([2, 0, 0, 0, 0, 1]);
        f.extend(kind.to_be_bytes());
        f.extend([0; 46]);
        f
    };
    assert!(accepted(&ether([1, 0, 0x0c, 0xcc, 0xcc, 0xcc], 60)), "CDP");
    assert!(accepted(&ether([0xff; 6], 0x0806)), "ARP");
    assert!(!accepted(&ether([2, 0, 0, 0, 0, 2], 0x0800)), "IPv4");
    assert!(
        !accepted(&ether([1, 0, 0x0c, 0xcc, 0xcc, 0xcd], 60)),
        "PVST"
    );
    assert!(!accepted(&[1, 2, 3]));
    // DHCP passes, any other UDP or a later fragment does not.
    let mut dhcp = capture::discover_frame([2, 0, 0, 0, 0, 9], 7);
    assert!(accepted(&dhcp), "DHCP");
    dhcp[36..38].copy_from_slice(&53u16.to_be_bytes());
    assert!(!accepted(&dhcp), "DNS");
    dhcp[36..38].copy_from_slice(&68u16.to_be_bytes());
    dhcp[21] = 1;
    assert!(!accepted(&dhcp), "fragment");
}

fn pair() -> (OwnedFd, OwnedFd) {
    let mut fds = [0; 2];
    // SAFETY: two descriptors are written to a valid array.
    let result =
        unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, fds.as_mut_ptr()) };
    assert_eq!(result, 0);
    // SAFETY: fresh descriptors.
    unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
}

fn send(fd: &OwnedFd, data: &[u8]) {
    // SAFETY: the buffer is valid for its length.
    let n = unsafe { libc::send(fd.as_raw_fd(), data.as_ptr().cast(), data.len(), 0) };
    assert_eq!(n, data.len() as isize);
}

#[test]
fn the_relay_forwards_frames_ignores_the_client_and_ends_with_it() {
    let (capture_in, capture_out) = pair();
    let (client, app) = pair();
    send(&capture_in, b"first");
    send(&capture_in, b"second");
    // What the app says is dropped, not echoed or acted on.
    send(&app, b"do something");
    let sources = [(capture_out.as_raw_fd(), 7)];
    let ran = capture::relay(&sources, client.as_raw_fd(), 100).unwrap();
    assert_eq!(ran, Ended::Timeout);
    let mut buffer = [0; 64];
    for frame in [&b"first"[..], b"second"] {
        let expected = capture::tagged(7, frame);
        assert_eq!(
            net::receive(app.as_raw_fd(), &mut buffer),
            Received::Message(expected.len())
        );
        assert_eq!(
            capture::untagged(&buffer[..expected.len()]),
            Some((7, frame))
        );
    }
    assert_eq!(
        net::receive(app.as_raw_fd(), &mut buffer),
        Received::Nothing
    );
    drop(app);
    let ran = capture::relay(&sources, client.as_raw_fd(), 5_000).unwrap();
    assert_eq!(ran, Ended::ClientGone);
}

fn fake_sys(name: &str) -> PathBuf {
    let sys = scratch(name);
    let adapter = |name: &str, files: &[(&str, &str)], wireless: bool, real: bool| {
        let dir = sys.join(name);
        fs::create_dir_all(&dir).unwrap();
        if real {
            fs::create_dir_all(dir.join("device")).unwrap();
        }
        if wireless {
            fs::create_dir_all(dir.join("wireless")).unwrap();
        }
        for (file, value) in files {
            fs::write(dir.join(file), format!("{value}\n")).unwrap();
        }
    };
    let eth = [
        ("type", "1"),
        ("ifindex", "3"),
        ("address", "aa:bb:cc:00:00:01"),
        ("carrier", "1"),
        ("speed", "100"),
        ("duplex", "full"),
    ];
    adapter("eth0", &eth, false, true);
    let mut wlan = eth;
    wlan[1] = ("ifindex", "4");
    wlan[2] = ("address", "aa:bb:cc:00:00:02");
    adapter("wlan0", &wlan, true, true);
    adapter("zt0", &eth, false, false);
    sys
}

#[test]
fn only_wired_adapters_are_listed() {
    let found = net::wired(&fake_sys("sys"));
    assert_eq!(
        found,
        [Iface {
            name: "eth0".into(),
            index: 3,
            mac: "AA:BB:CC:00:00:01".into(),
            carrier: true,
            speed_mbps: Some(100),
            full_duplex: Some(true),
            wireless: false,
        }]
    );
}

#[test]
fn neighbors_are_kept_once_expire_and_survive_a_restart() {
    let path = scratch("history").join("history.jsonl");
    let mut n = Neighbors::open(path.clone());
    let now = Instant::now();
    let frame = lldp("sw-core", "Gi1/0/12", 120);
    assert!(n.ingest(None, &frame, now, Utc::now()));
    // The same advertisement 30 s later is not a new line.
    assert!(!n.ingest(None, &frame, now + Duration::from_secs(30), Utc::now()));
    assert_eq!((n.live.len(), n.history.records().len()), (1, 1));
    assert!(!n.expire(now + Duration::from_secs(149)));
    assert!(n.expire(now + Duration::from_secs(151)));
    // A zero time to live withdraws the port.
    n.ingest(None, &frame, now, Utc::now());
    assert!(n.ingest(None, &lldp("sw-core", "Gi1/0/12", 0), now, Utc::now()));
    assert!(n.live.is_empty());
    assert!(!n.ingest(None, b"not a frame", now, Utc::now()));
    let reopened = Neighbors::open(path);
    assert_eq!(reopened.history.records().len(), 2);
    assert!(reopened.live.is_empty() && reopened.problem.is_none());
}

#[test]
fn a_record_gives_only_the_announced_fields() {
    let mut n = Neighbors::open(scratch("fields").join("h.jsonl"));
    n.ingest(
        None,
        &lldp("sw-core", "Gi1/0/12", 120),
        Instant::now(),
        Utc::now(),
    );
    let shown = ui::fields(true, &n.live[0].record);
    let value = |label| {
        shown
            .iter()
            .find(|(l, _)| *l == label)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(value("Switch"), Some("sw-core"));
    assert_eq!(value("Port"), Some("Gi1/0/12"));
    assert_eq!(value("VLAN"), Some("20"));
    assert_eq!(value("PoE"), None);
}

#[test]
fn the_screens_show_a_neighbor_its_detail_and_the_history() {
    let dir = scratch("screens");
    let socket = dir.join("helper.sock");
    let listener = net::listen(&socket).unwrap();
    let home = Home::new(socket, fake_sys("screens-sys"))
        .with_data_dir(dir.clone())
        .silent()
        .with_adapters(adapters);
    let mut d = Driver::new(home);
    let helper = net::accept(listener.as_raw_fd()).unwrap();
    let save = |d: &mut Driver, name: &str| {
        assert!(d.lint().is_empty(), "{name}: {:?}", d.lint());
        d.save(&dir.join(format!("{name}.png"))).unwrap();
    };
    d.wait(120);
    save(&mut d, "menu-arriving");
    d.wait(1_000);
    save(&mut d, "menu");
    // The menu moves for a moment, then lets the processor sleep.
    d.wait(5_000);
    assert!(d.idle_wakes(1_000) <= 1);
    let frame = lldp("switch-etage-2.example", "GigabitEthernet1/0/12", 120);
    send(&helper, &capture::tagged(3, &frame));
    d.pump(300);
    d.wait(1_000);
    save(&mut d, "menu-neighbor");
    d.keys("enter");
    assert_eq!(d.title(), "Port");
    save(&mut d, "neighbor");
    d.keys("down\nenter");
    assert_eq!(d.title(), "switch-etage-2.example");
    save(&mut d, "detail");
    d.keys("esc");
    assert_eq!(d.title(), "Port");
    d.keys("esc");
    assert_eq!(d.title(), "ZeroNetCDP");
    d.keys("j");
    assert_eq!(d.title(), "History");
    save(&mut d, "history");
    // The helper going away is said, not hidden.
    drop(helper);
    drop(listener);
    d.keys("esc");
    d.pump(300);
    d.keys("p");
    save(&mut d, "no-helper");
    println!("screens in {}", dir.display());
}

#[test]
fn long_interface_names_are_shortened() {
    assert_eq!(ui::short_port("GigabitEthernet1/0/12"), "Gi1/0/12");
    assert_eq!(ui::short_port("TenGigabitEthernet1/1/1"), "Te1/1/1");
    assert_eq!(ui::short_port("Ethernet 7"), "Ethernet 7");
    assert_eq!(ui::short_port("Port 12"), "Port 12");
}

#[test]
fn the_device_does_not_hear_itself() {
    let frame = lldp("zero", "eth0", 120);
    assert!(!run_filter(&frame, 4), "outgoing");
    assert!(run_filter(&frame, 0), "addressed to us");
    // And if one got through, its source address gives it away.
    let mine = Iface {
        mac: "02:00:00:00:00:01".into(),
        ..Iface::default()
    };
    let mut n = Neighbors::open(scratch("self").join("h.jsonl"));
    assert!(!n.ingest(Some(&mine), &frame, Instant::now(), Utc::now()));
    assert!(n.live.is_empty() && n.history.records().is_empty());
}

fn adapters() -> Result<Vec<Adapter>, String> {
    let base = |name: &str, ip: &str, wireless| Adapter {
        id: name.into(),
        name: name.into(),
        description: "r8152".into(),
        mac: "02:00:00:00:00:09".into(),
        up: true,
        hardware: true,
        link_speed_bps: Some(100_000_000),
        ipv4: vec![Address {
            ip: ip.into(),
            prefix: 24,
        }],
        dns_servers: vec!["127.0.0.1".into()],
        gateways: vec!["127.0.0.1".into()],
        full_duplex: Some(true),
        wireless,
        ..Adapter::default()
    };
    let mut wifi = base("wlan0", "192.0.2.20", true);
    wifi.wifi = Some(WifiLink {
        ssid: "Atelier".into(),
        signal_percent: 60,
        signal_dbm: Some(-70),
        channel: Some(11),
        ..WifiLink::default()
    });
    let mut idle = base("usb9", "192.0.2.9", false);
    idle.hardware = false;
    idle.ipv4.clear();
    Ok(vec![wifi, idle, base("eth0", "192.0.2.10", false)])
}

#[test]
fn the_wired_adapter_comes_first_and_its_fields_are_complete() {
    let all = adapters().unwrap();
    let shown = netinfo::shown(&all);
    let names: Vec<&str> = shown.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["eth0", "wlan0"]);
    assert_eq!(netinfo::primary(&all).unwrap().name, "eth0");
    let fields = netinfo::fields(true, &shown[1]);
    let value = |label| {
        fields
            .iter()
            .find(|(l, _)| *l == label)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(value("Masque"), Some("255.255.255.0"));
    assert_eq!(value("Passerelle"), Some("127.0.0.1"));
    assert_eq!(value("SSID"), Some("Atelier"));
    assert_eq!(value("Signal"), Some("60 % (-70 dBm)"));
    assert_eq!(value("Domaine"), None);
}

#[test]
fn a_test_prints_its_result_and_is_journalled() {
    let dir = scratch("tools");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let number = port.local_addr().unwrap().port().to_string();
    let args: Vec<String> = ["port", "127.0.0.1", &number].map(String::from).to_vec();
    let test = tools::parse(&args).unwrap();
    let mut lines = Vec::new();
    assert!(tools::run(&test, false, &dir, &mut |l| lines.push(l)));
    assert!(lines[0].starts_with("Open"), "{lines:?}");
    let log = fs::read_to_string(dir.join("active.log")).unwrap();
    assert!(log.contains("tcp-port") && log.contains(&number), "{log}");
    assert!(tools::parse(&["port".into(), "x".into(), "0".into()]).is_none());
    assert!(tools::parse(&["format".into()]).is_none());
    // Nothing runs when it cannot be recorded.
    let blocked = dir.join("file");
    fs::write(&blocked, "").unwrap();
    lines.clear();
    assert!(!tools::run(&test, false, &blocked, &mut |l| lines.push(l)));
    assert!(
        lines.len() == 1 && lines[0].starts_with("Failed"),
        "{lines:?}"
    );
}

#[test]
fn the_network_and_tools_screens_run_a_ping_after_asking() {
    let dir = scratch("net-screens");
    let home = Home::new(dir.join("absent.sock"), fake_sys("net-screens-sys"))
        .with_data_dir(dir.clone())
        .silent()
        .with_adapters(adapters)
        .with_program(env!("CARGO_BIN_EXE_zeronetcdp").into());
    let mut d = Driver::new(home);
    let save = |d: &mut Driver, name: &str| {
        assert!(d.lint().is_empty(), "{name}: {:?}", d.lint());
        d.save(&dir.join(format!("{name}.png"))).unwrap();
    };
    d.keys("wait 100");
    save(&mut d, "home");
    d.keys("n\nwait 100");
    assert_eq!(d.title(), "Network");
    save(&mut d, "network");
    d.keys("enter\nwait 100");
    assert_eq!(d.title(), "eth0");
    save(&mut d, "adapter");
    d.keys("esc\nesc\nt\nwait 100");
    assert_eq!(d.title(), "Tools");
    save(&mut d, "tools");
    // Ping the gateway: nothing is sent before the confirmation.
    d.keys("enter\nwait 100");
    assert!(d.dialog().is_some() && !dir.join("active.log").exists());
    save(&mut d, "confirm");
    d.keys("enter\nwait 100");
    d.jobs(15_000);
    assert!(dir.join("active.log").exists());
    save(&mut d, "ping");
    println!("net screens in {}", dir.display());
}

#[test]
fn the_help_demo_turns_its_pages_and_stays_readable() {
    let dir = scratch("help");
    let home = Home::new(dir.join("absent.sock"), fake_sys("help-sys"))
        .with_data_dir(dir.clone())
        .silent();
    let mut d = Driver::new(home);
    d.keys("h").wait(1500);
    assert_eq!(d.title(), "Help");
    for page in 0..zeronetcdp::help::PAGES {
        assert!(d.lint().is_empty(), "page {page}: {:?}", d.lint());
        d.save(&dir.join(format!("help-{page}.png"))).unwrap();
        d.keys("right").wait(2600);
    }
    // It animates while shown: two moments of a page differ.
    let (a, b) = (dir.join("moving-a.png"), dir.join("moving-b.png"));
    d.save(&a).unwrap();
    d.wait(500);
    d.save(&b).unwrap();
    assert_ne!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    d.keys("esc").wait(200);
    assert_eq!(d.title(), "ZeroNetCDP");
    // Closed, it wakes nothing any more.
    assert!(d.idle_wakes(1_000) <= 1);
    println!("help screens in {}", dir.display());
}

/// What a server answers to the probe in `discover`.
fn offer(discover: &[u8], server: u8) -> Vec<u8> {
    let mut f = discover[..14 + 20 + 8 + 236].to_vec();
    f[6..12].copy_from_slice(&[2, 0, 0, 0, 0, server]);
    f[34..36].copy_from_slice(&67u16.to_be_bytes());
    f[36..38].copy_from_slice(&68u16.to_be_bytes());
    let bootp = 42;
    f[bootp] = 2; // a reply
    f[bootp + 16..bootp + 20].copy_from_slice(&[192, 0, 2, 50]);
    f.extend([0x63, 0x82, 0x53, 0x63, 53, 1, 2]);
    f.extend([54, 4, 192, 0, 2, server]);
    f.extend([
        1, 4, 255, 255, 255, 0, 3, 4, 192, 0, 2, 1, 6, 4, 192, 0, 2, 53,
    ]);
    f.extend([51, 4, 0, 0, 0x0e, 0x10, 255]);
    let udp = (f.len() - 34) as u16;
    f[38..40].copy_from_slice(&udp.to_be_bytes());
    f[16..18].copy_from_slice(&(udp + 20).to_be_bytes());
    f
}

fn arp_from(last: u8) -> Vec<u8> {
    let mut f = vec![0xff; 6];
    f.extend([2, 0, 0, 0, 1, last, 0x08, 0x06, 0, 1, 8, 0, 6, 4, 0, 1]);
    f.extend([2, 0, 0, 0, 1, last, 192, 0, 2, last]);
    f.extend([0; 6]);
    f.extend([192, 0, 2, 1]);
    f
}

#[test]
fn the_probe_is_asked_for_then_shows_each_server_that_offers() {
    let dir = scratch("segment");
    let socket = dir.join("helper.sock");
    let listener = net::listen(&socket).unwrap();
    let home = Home::new(socket, fake_sys("segment-sys"))
        .with_data_dir(dir.clone())
        .silent()
        .with_adapters(adapters);
    let mut d = Driver::new(home);
    let helper = net::accept(listener.as_raw_fd()).unwrap();
    let save = |d: &mut Driver, name: &str| {
        assert!(d.lint().is_empty(), "{name}: {:?}", d.lint());
        d.save(&dir.join(format!("{name}.png"))).unwrap();
    };
    let said = || {
        let mut buffer = [0; 64];
        match net::receive(helper.as_raw_fd(), &mut buffer) {
            Received::Message(n) => Some(buffer[..n].to_vec()),
            _ => None,
        }
    };
    d.keys("s");
    assert_eq!(d.title(), "Segment");
    save(&mut d, "segment");
    // Nothing is asked of the helper before the confirmation.
    d.keys("down\ndown\nenter");
    assert!(d.dialog().is_some() && said().is_none());
    d.keys("enter");
    assert_eq!(said(), Some(capture::probe_request(3)));
    save(&mut d, "waiting");
    // The helper echoes what it sent; two servers answer.
    let discover = capture::discover_frame([0xaa, 0xbb, 0xcc, 0, 0, 1], 0x1234);
    send(&helper, &capture::tagged(3, &discover));
    send(&helper, &capture::tagged(3, &offer(&discover, 1)));
    send(&helper, &capture::tagged(3, &offer(&discover, 66)));
    send(&helper, &capture::tagged(3, &arp_from(7)));
    send(&helper, &capture::tagged(3, &arp_from(8)));
    d.pump(300);
    d.wait(6_000);
    save(&mut d, "offers");
    d.keys("down\ndown\nenter");
    assert_eq!(d.title(), "DHCP 192.0.2.1");
    save(&mut d, "server");
    d.keys("esc");
    // The last row writes the report.
    for _ in 0..8 {
        d.keys("down");
    }
    d.keys("enter");
    save(&mut d, "saved");
    let report = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|x| x == "md"))
        .expect("a report");
    let text = fs::read_to_string(report).unwrap();
    assert!(
        text.contains("192.0.2.7") && text.contains("192.0.2.50"),
        "{text}"
    );
    d.keys("esc");
    d.wait(1_000);
    save(&mut d, "menu");
    println!("segment screens in {}", dir.display());
}

#[test]
fn without_a_cable_the_probe_goes_over_wifi() {
    let dir = scratch("wifi");
    let socket = dir.join("helper.sock");
    let listener = net::listen(&socket).unwrap();
    let sys = fake_sys("wifi-sys");
    fs::write(sys.join("eth0/carrier"), "0\n").unwrap();
    let home = Home::new(socket, sys)
        .with_data_dir(dir.clone())
        .silent()
        .with_adapters(adapters);
    let mut d = Driver::new(home);
    let helper = net::accept(listener.as_raw_fd()).unwrap();
    d.keys("s");
    assert!(d.lint().is_empty(), "{:?}", d.lint());
    d.save(&dir.join("wifi.png")).unwrap();
    d.keys("down\ndown\nenter");
    d.keys("enter");
    let mut buffer = [0; 64];
    let Received::Message(n) = net::receive(helper.as_raw_fd(), &mut buffer) else {
        panic!("no probe");
    };
    assert_eq!(buffer[..n], capture::probe_request(4));
    // A cable's neighbors are not read from Wi-Fi.
    let frame = lldp("ap", "wlan", 120);
    send(&helper, &capture::tagged(4, &frame));
    let discover = capture::discover_frame([0xaa, 0xbb, 0xcc, 0, 0, 2], 5);
    send(&helper, &capture::tagged(4, &discover));
    send(&helper, &capture::tagged(4, &offer(&discover, 1)));
    d.pump(300);
    d.save(&dir.join("wifi-offer.png")).unwrap();
    assert!(!dir.join("history.jsonl").exists());
    d.keys("down\nenter");
    assert_eq!(d.title(), "DHCP 192.0.2.1");
    println!("wifi screens in {}", dir.display());
}

#[test]
fn the_radar_has_a_tile_on_the_home_screen() {
    let dir = scratch("radar-tile");
    let home = Home::new(dir.join("absent.sock"), fake_sys("radar-tile-sys"))
        .with_data_dir(dir.clone())
        .silent();
    let mut d = Driver::new(home);
    d.wait(1_200);
    d.save(&dir.join("menu.png")).unwrap();
    assert!(d.lint().is_empty(), "{:?}", d.lint());
    d.keys("l\nwait 1200");
    d.save(&dir.join("menu-fr.png")).unwrap();
    d.keys("l\nwait 1200");
    // Second row, third tile.
    d.keys("down\nright\nright\nenter\nwait 300");
    assert_eq!(d.title(), "Radar");
    println!("radar tile in {}", dir.display());
}

#[test]
fn the_radar_is_in_the_menu() {
    // The device's own radar only lists what is heard: no hunt, no scan.
    let dir = scratch("radar");
    let home = Home::new(dir.join("absent.sock"), fake_sys("radar-sys"))
        .with_data_dir(dir.clone())
        .silent();
    let mut d = Driver::new(home);
    d.keys("w\nwait 300");
    assert_eq!(d.title(), "Radar");
    assert!(d.dialog().is_none());
    assert!(d.lint().is_empty(), "{:?}", d.lint());
    d.keys("esc\nwait 200");
    assert_eq!(d.title(), "ZeroNetCDP");
}

#[test]
fn the_radar_hunts_passively_and_asks_before_scanning() {
    let mut d = Driver::new(Radar::demo(false));
    let dir = scratch("radar-demo");
    let save = |d: &mut Driver, name: &str| {
        assert!(d.lint().is_empty(), "{name}: {:?}", d.lint());
        d.save(&dir.join(format!("{name}.png"))).unwrap();
    };
    d.keys("wait 100");
    save(&mut d, "radar-list");
    d.keys("enter\nwait 100");
    save(&mut d, "radar-ready");
    d.keys("enter\nwait 2500");
    save(&mut d, "radar-hunting");
    // Asking for scans is confirmed first; Esc keeps them off.
    d.keys("a\nwait 100");
    assert!(d.dialog().is_some());
    save(&mut d, "radar-ask-scans");
    d.keys("esc\nwait 100");
    assert!(d.dialog().is_none());
    d.keys("v\nwait 100");
    save(&mut d, "radar-revealed");
    // Esc steps back to the list and stops the hunt; the list is still there.
    d.keys("esc\nwait 200");
    assert_eq!(d.title(), "Radar");
    assert!(d.dialog().is_none());
    save(&mut d, "radar-back");
    println!("radar screens in {}", dir.display());
}

#[test]
fn asking_for_scans_is_confirmed_each_time_and_switched_off_without_a_question() {
    let mut d = Driver::new(Radar::demo(false));
    d.keys("wait 100\nenter\nwait 100\nenter\nwait 300");
    d.keys("a\nwait 100");
    assert!(d.dialog().is_some());
    d.keys("enter\nwait 100");
    assert!(d.dialog().is_none());
    // Off again: no question, and nothing is remembered for the next hunt.
    d.keys("a\nwait 100");
    assert!(d.dialog().is_none());
    d.keys("esc\nwait 100");
    d.keys("enter\nwait 100\nenter\nwait 300");
    d.keys("a\nwait 100");
    assert!(d.dialog().is_some());
}

#[test]
fn the_radar_demo_hides_the_target_name_by_default() {
    let mut d = Driver::new(Radar::demo(true));
    d.wait(100);
    assert!(d.lint().is_empty(), "list: {:?}", d.lint());
    d.keys("enter\nwait 100\nenter\nwait 1500");
    assert!(d.lint().is_empty(), "hunt: {:?}", d.lint());
    d.save(&std::env::temp_dir().join("zeronetcdp-radar-fr.png"))
        .unwrap();
    // No dialog is open: nothing was asked, nothing was sent.
    assert!(d.dialog().is_none());
    d.keys("enter\nwait 100");
    assert!(d.lint().is_empty());
}

#[test]
fn the_radar_turns_to_bluetooth_and_asks_before_it_scans() {
    let mut d = Driver::new(Radar::demo(false));
    let dir = scratch("radar-bluetooth");
    let save = |d: &mut Driver, name: &str| {
        assert!(d.lint().is_empty(), "{name}: {:?}", d.lint());
        d.save(&dir.join(format!("{name}.png"))).unwrap();
    };
    d.keys("wait 100\nb\nwait 100");
    assert_eq!(d.title(), "Radar BT");
    assert!(d.dialog().is_some(), "scanning transmits: it asks");
    save(&mut d, "bt-ask");
    d.keys("esc\nwait 100");
    assert!(d.dialog().is_none());
    save(&mut d, "bt-list");
    d.keys("enter\nwait 100\nenter\nwait 1500");
    save(&mut d, "bt-hunt");
    // Back to the list, then to Wi-Fi: no question there.
    d.keys("esc\nwait 100\nb\nwait 100");
    assert_eq!(d.title(), "Radar");
    assert!(d.dialog().is_none());
    println!("bluetooth screens in {}", dir.display());
}
