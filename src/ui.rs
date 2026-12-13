//! The screens. The first page holds the capture and shows it three ways: the
//! tiled menu, the port and the segment. Nothing polls: the app wakes on a
//! frame, a link change or an expiry; the menu moves for a few seconds after a
//! key, then holds still.

use crate::capture;
use crate::help::Help;
use crate::menu::{self, Tile};
use crate::neighbors::Neighbors;
use crate::net::{self, Iface, Received};
use crate::netinfo;
use crate::segment::{PATIENCE, Probe, Segmentation};
use gh0st_app::prelude::*;
use netcore::i18n::{self, Lang};
use netcore::model::{Neighbor, Record};
use netcore::netwatch::Dhcp;
use netcore::platform::{self, Adapter};
use netcore::report::{self, Assessment};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::Instant;

const HISTORY: u32 = 1;
const LANGUAGE: u32 = 2;
const NETWORK: u32 = 3;
const TOOLS: u32 = 4;
const HELP: u32 = 5;
const SEGMENT: u32 = 6;
const PORT: u32 = 7;
const RADAR: u32 = 8;
const ASK_PROBE: u32 = 14;
/// Between two frames of the menu, and how many follow a key or news.
const FRAME_MS: u64 = 70;
const AWAKE: u32 = 60;
/// What a frame from the helper may weigh.
const BUFFER: usize = 2052;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Menu,
    Port,
    Segment,
}

/// A row of the segment view, and what Enter does on it.
enum Entry {
    /// The adapter under test; Enter takes the next one.
    Adapter(String, String),
    Text(String, String),
    Probe(String),
    More(String, String, Vec<(String, String)>),
    Save,
}
/// Dialog and question identifiers of the tools page.
const ASK_PING: u32 = 10;
const ASK_DNS: u32 = 11;
const ASK_PORT: u32 = 12;
const ASK_ALLOW: u32 = 13;

/// Where the adapters come from; tests give their own.
pub type Adapters = fn() -> Result<Vec<Adapter>, String>;
const FRENCH: &str = "zeronetcdp.french";
/// Wait before trying the capture service again.
const RETRY_MS: u64 = 3_000;

fn say(french: bool, en: &'static str, fr: &'static str) -> &'static str {
    if french { fr } else { en }
}

/// The adapter's state as the first row shows it.
fn link_value(french: bool, iface: &Iface) -> String {
    if !iface.carrier {
        return say(french, "No link", "Pas de lien").to_owned();
    }
    let speed = iface
        .speed_mbps
        .map_or_else(|| "?".to_owned(), |s| format!("{s} Mb/s"));
    match iface.full_duplex {
        Some(true) => format!("{speed} full"),
        Some(false) => format!("{speed} half"),
        None => speed,
    }
}

/// The interface name as network people write it, to fit the screen.
pub fn short_port(port: &str) -> String {
    const NAMES: [(&str, &str); 6] = [
        ("TwentyFiveGigE", "Twe"),
        ("TenGigabitEthernet", "Te"),
        ("FortyGigabitEthernet", "Fo"),
        ("GigabitEthernet", "Gi"),
        ("FastEthernet", "Fa"),
        ("Ethernet", "Eth"),
    ];
    for (long, short) in NAMES {
        if let Some(rest) = port.strip_prefix(long)
            && rest.starts_with(|c: char| c.is_ascii_digit())
        {
            return format!("{short}{rest}");
        }
    }
    port.to_owned()
}

/// "VLAN 20 · Gi1/0/12 · LLDP": the VLAN first, so it is never cut off.
fn summary(n: &Neighbor) -> String {
    let vlan = n
        .native_vlan
        .map_or_else(String::new, |v| format!("VLAN {v} · "));
    format!("{vlan}{} · {}", short_port(&n.port_id), n.protocol.label())
}

/// Label and value of everything the neighbor announced.
pub fn fields(french: bool, record: &Record) -> Vec<(&'static str, String)> {
    let n = &record.neighbor;
    let t = |en, fr| say(french, en, fr);
    let some = |v: &Option<String>| v.clone().unwrap_or_default();
    let vlan = |v: Option<u16>| v.map(|v| v.to_string()).unwrap_or_default();
    let mut out = vec![
        (t("Port", "Port"), n.port_id.clone()),
        ("VLAN", vlan(n.native_vlan)),
        (t("Voice VLAN", "VLAN voix"), vlan(n.voice_vlan)),
        (t("Port link", "Lien du port"), n.link_text()),
        (
            "PoE",
            n.poe.as_ref().map(|p| p.summary()).unwrap_or_default(),
        ),
        (t("Description", "Description"), some(&n.port_description)),
        (t("Switch", "Switch"), n.display_name().to_owned()),
        (
            t("Management IP", "IP de gestion"),
            n.management_ips.join(", "),
        ),
        (t("Model", "Modèle"), some(&n.platform)),
        (t("Software", "Logiciel"), some(&n.software_version)),
        (t("System", "Système"), some(&n.system_description)),
        ("VTP", some(&n.vtp_domain)),
        (t("Functions", "Fonctions"), n.capabilities.join(", ")),
        (t("Chassis", "Châssis"), n.chassis_id.clone()),
        (t("Source MAC", "MAC source"), n.source_mac.clone()),
        (t("Protocol", "Protocole"), n.protocol.label().to_owned()),
        (t("Heard", "Reçu"), record.local_time()),
    ];
    out.retain(|(_, value)| !value.is_empty());
    out
}

pub struct Home {
    neighbors: Option<Neighbors>,
    socket_path: PathBuf,
    sys: PathBuf,
    /// Where the history goes; `None` is the app's own data directory.
    data: Option<PathBuf>,
    adapters: Adapters,
    /// The program started for a test; `None` is this one.
    program: Option<PathBuf>,
    /// Whether the help may play its music.
    sound: bool,
    helper: Option<(Watch, OwnedFd)>,
    links: Option<(Watch, OwnedFd)>,
    ifaces: Vec<Iface>,
    expiry: Option<Timer>,
    retry: Option<Timer>,
    list: List,
    french: bool,
    view: View,
    /// The tile chosen on the menu.
    tile: usize,
    /// Frames shown, the clock of the menu.
    ticks: u32,
    /// The frame the tiles started to arrive at, and the one to stop at.
    born: u32,
    rest: u32,
    anim: Option<Timer>,
    seg_list: List,
    /// What each adapter has revealed, by index.
    segs: BTreeMap<u32, Segmentation>,
    nothing: Segmentation,
    /// The adapter the user picked for the tests.
    chosen: Option<u32>,
    /// The adapter whose probe is waiting.
    probing: u32,
    /// Set once the user has said a probe may be sent.
    allowed: bool,
    patience: Option<Timer>,
    since: chrono::DateTime<chrono::Utc>,
    /// The address on the Network tile, read again when the links change: the
    /// menu is drawn too often to ask the system each time.
    address: Option<String>,
}

impl Home {
    pub fn new(socket_path: PathBuf, sys: PathBuf) -> Home {
        Home {
            neighbors: None,
            socket_path,
            sys,
            data: None,
            adapters: platform::adapters,
            program: None,
            sound: true,
            helper: None,
            links: None,
            ifaces: Vec::new(),
            expiry: None,
            retry: None,
            list: List::new(),
            french: std::env::var("LANG").is_ok_and(|l| l.starts_with("fr")),
            view: View::Menu,
            tile: 0,
            ticks: 0,
            born: 0,
            rest: 0,
            anim: None,
            seg_list: List::stopping(),
            segs: BTreeMap::new(),
            nothing: Segmentation::default(),
            chosen: None,
            probing: 0,
            allowed: false,
            patience: None,
            since: chrono::Utc::now(),
            address: None,
        }
    }

    /// Keeps the history in `dir` instead of the app's data directory.
    pub fn with_data_dir(mut self, dir: PathBuf) -> Home {
        self.data = Some(dir);
        self
    }

    /// Reads the adapters from `source` instead of the system.
    pub fn with_adapters(mut self, source: Adapters) -> Home {
        self.adapters = source;
        self
    }

    /// Never plays a sound.
    pub fn silent(mut self) -> Home {
        self.sound = false;
        self
    }

    /// Runs tests with `program` instead of this executable.
    pub fn with_program(mut self, program: PathBuf) -> Home {
        self.program = Some(program);
        self
    }

    fn read_adapters(&self) -> Vec<Adapter> {
        (self.adapters)().unwrap_or_default()
    }

    fn open_help(&mut self, cx: &mut Cx) {
        cx.push(Help::new(self.french, self.sound));
    }

    fn open_network(&mut self, cx: &mut Cx) {
        cx.push(Network::new(self.french, self.adapters));
    }

    fn open_tools(&mut self, cx: &mut Cx) {
        let data = self.data.clone().unwrap_or_else(|| cx.data_dir());
        let program = self
            .program
            .clone()
            .or_else(|| std::env::current_exe().ok())
            .unwrap_or_else(|| PathBuf::from("/usr/share/APPLaunch/bin/zeronetcdp"));
        let all = self.read_adapters();
        let adapters = netinfo::shown(&all);
        let wanted = self.test_iface().map(|i| i.name.clone());
        let current = adapters
            .iter()
            .position(|a| Some(&a.name) == wanted.as_ref() && !a.ipv4.is_empty())
            .or_else(|| {
                let primary = netinfo::primary(&all)?;
                adapters.iter().position(|a| a.name == primary.name)
            })
            .unwrap_or(0);
        cx.push(Tools::new(self.french, adapters, current, program, data));
    }

    /// The wired adapter of the Port page.
    fn first_iface(&self) -> Option<&Iface> {
        let wired = || self.ifaces.iter().filter(|i| !i.wireless);
        wired().find(|i| i.carrier).or_else(|| wired().next())
    }

    /// The adapter the segment is about: the one picked if it has a link, else
    /// the cable, else Wi-Fi.
    fn test_iface(&self) -> Option<&Iface> {
        let linked = || self.ifaces.iter().filter(|i| i.carrier);
        linked()
            .find(|i| Some(i.index) == self.chosen)
            .or_else(|| linked().find(|i| !i.wireless))
            .or_else(|| linked().next())
            .or_else(|| self.first_iface())
    }

    fn seg(&self) -> &Segmentation {
        self.test_iface()
            .and_then(|i| self.segs.get(&i.index))
            .unwrap_or(&self.nothing)
    }

    /// The next adapter with a link.
    fn next_adapter(&mut self) {
        let linked: Vec<u32> = self
            .ifaces
            .iter()
            .filter(|i| i.carrier)
            .map(|i| i.index)
            .collect();
        let current = self.test_iface().map(|i| i.index);
        let at = linked.iter().position(|&i| Some(i) == current);
        self.chosen = at.map(|at| linked[(at + 1) % linked.len()]);
    }

    fn set_language(&self) {
        i18n::set(if self.french { Lang::Fr } else { Lang::En });
    }

    fn connect(&mut self, cx: &mut Cx) {
        match net::connect(&self.socket_path) {
            Ok(fd) => {
                self.helper = Some((cx.watch(fd.as_raw_fd()), fd));
                self.retry = None;
            }
            Err(_) => self.retry = Some(cx.after(RETRY_MS)),
        }
    }

    /// Reads every waiting frame.
    fn drain(&mut self, cx: &mut Cx) {
        let Some((watch, fd)) = &self.helper else {
            return;
        };
        let (watch, fd) = (*watch, fd.as_raw_fd());
        let mut buffer = [0u8; BUFFER];
        let mut news = false;
        loop {
            match net::receive(fd, &mut buffer) {
                Received::Message(n) => {
                    let Some((index, frame)) = capture::untagged(&buffer[..n]) else {
                        continue;
                    };
                    // An adapter plugged in since the last link event.
                    if !self.ifaces.iter().any(|i| i.index == index) {
                        self.ifaces = net::adapters(&self.sys);
                    }
                    let Some(iface) = self.ifaces.iter().find(|i| i.index == index) else {
                        continue;
                    };
                    let (now, at) = (Instant::now(), chrono::Utc::now());
                    news |= self
                        .segs
                        .entry(index)
                        .or_default()
                        .ingest(&iface.mac, frame, now, at);
                    // A switch port is something only a cable has.
                    if !iface.wireless
                        && let Some(neighbors) = &mut self.neighbors
                    {
                        news |= neighbors.ingest(Some(iface), frame, now, at);
                    }
                }
                Received::Nothing => break,
                Received::Closed => {
                    cx.unwatch(watch);
                    self.helper = None;
                    self.retry = Some(cx.after(RETRY_MS));
                    cx.redraw();
                    break;
                }
            }
        }
        if news {
            self.changed(cx);
        }
        self.schedule_expiry(cx);
    }

    fn read_address(&mut self) {
        self.address = netinfo::primary(&self.read_adapters())
            .and_then(|a| a.ipv4.first().map(|v| v.ip.clone()));
    }

    /// Something new to show: the menu wakes up for it.
    fn changed(&mut self, cx: &mut Cx) {
        if self.view == View::Menu {
            self.wake(cx);
        }
        cx.redraw();
    }

    fn wake(&mut self, cx: &mut Cx) {
        self.rest = self.ticks + AWAKE;
        if self.anim.is_none() {
            self.anim = Some(cx.every(FRAME_MS));
        }
    }

    fn sleep(&mut self, cx: &mut Cx) {
        if let Some(timer) = self.anim.take() {
            cx.cancel(timer);
        }
    }

    fn show(&mut self, view: View, cx: &mut Cx) {
        self.view = view;
        if view == View::Menu {
            self.born = self.ticks;
            self.wake(cx);
        } else {
            self.sleep(cx);
        }
        cx.redraw();
    }

    fn schedule_expiry(&mut self, cx: &mut Cx) {
        if let Some(timer) = self.expiry.take() {
            cx.cancel(timer);
        }
        let next = self.neighbors.as_ref().and_then(Neighbors::next_expiry);
        if let Some(at) = next {
            let ms = at.saturating_duration_since(Instant::now()).as_millis() as u64;
            self.expiry = Some(cx.after(ms.max(1_000)));
        }
    }

    /// The system's view of an adapter.
    fn adapter(&self, iface: Option<&Iface>) -> Option<Adapter> {
        let name = &iface?.name;
        self.read_adapters().into_iter().find(|a| &a.name == name)
    }

    fn open_selected(&mut self, row: usize, cx: &mut Cx) {
        if row == 0 {
            if let Some(a) = self.adapter(self.first_iface()) {
                cx.push(Detail::of_adapter(self.french, &a));
            }
        } else if let Some(live) = self.neighbors.as_ref().and_then(|n| n.live.get(row - 1)) {
            cx.push(Detail::new(self.french, &live.record));
        }
    }

    fn open_tile(&mut self, tile: usize, cx: &mut Cx) {
        match tile {
            0 => self.show(View::Port, cx),
            1 => self.open_network(cx),
            2 => self.show(View::Segment, cx),
            3 => self.open_tools(cx),
            4 => self.open_history(cx),
            5 => self.open_radar(cx),
            _ => self.open_help(cx),
        }
    }

    fn open_radar(&self, cx: &mut Cx) {
        cx.push(crate::wifi_radar::Radar::new(self.french));
    }

    fn tiles(&self) -> Vec<Tile> {
        let french = self.french;
        let t = |en, fr| say(french, en, fr);
        let tile = |icon, name: &str, status: String, colour| Tile {
            icon,
            name: name.to_owned(),
            status,
            colour,
        };
        let live = self.neighbors.as_ref().and_then(|n| n.live.first());
        let linked = self.ifaces.iter().any(|i| i.carrier && !i.wireless);
        // Once heard, the tile is named after the switch port itself.
        let (name, port) = match live {
            Some(l) => {
                let n = &l.record.neighbor;
                let vlan = n
                    .native_vlan
                    .map_or_else(|| n.protocol.label().to_owned(), |v| format!("VLAN {v}"));
                (short_port(&n.port_id), vlan)
            }
            None => {
                let why = if self.helper.is_none() {
                    t("no service", "service absent")
                } else if linked {
                    t("listening…", "à l'écoute…")
                } else {
                    t("no cable", "sans câble")
                };
                ("Port".to_owned(), why.to_owned())
            }
        };
        let ip = self
            .address
            .clone()
            .unwrap_or_else(|| t("no address", "sans adresse").to_owned());
        let seg = self.seg();
        let segment = match seg.offers.len() {
            0 => match seg.heard.hosts.len() {
                0 => "DHCP · ARP".to_owned(),
                n => format!("{n} {}", t("hosts", "hôtes")),
            },
            1 => format!("DHCP {} ms", seg.offers[0].ms),
            n => format!("{n} {}", t("DHCP!", "DHCP !")),
        };
        let history = self
            .neighbors
            .as_ref()
            .map_or(0, |n| n.history.records().len());
        vec![
            tile("ethernet-port", &name, port, 0x37e0a0),
            tile("wifi", t("Network", "Réseau"), ip, 0x4fb8ff),
            tile("shield", "Segment", segment, 0xffb454),
            tile("wrench", t("Tools", "Outils"), "ping·dns".into(), 0xff7ac6),
            tile(
                "list",
                t("History", "Journal"),
                // The narrow tile has no room for the word past 99.
                match history {
                    0..100 => format!("{history} {}", t("heard", "reçus")),
                    n => n.to_string(),
                },
                0xb99cff,
            ),
            tile("radio-tower", "Radar", "Wi-Fi·BT".into(), 0xff6b5a),
            tile(
                "sparkles",
                t("Help", "Aide"),
                t("how to", "notice").into(),
                0xffe066,
            ),
        ]
    }

    /// Sends the probe, after the confirmation of the first one.
    fn probe(&mut self, cx: &mut Cx) {
        let french = self.french;
        if self.seg().probe == Probe::Waiting {
            return;
        }
        let Some(index) = self.test_iface().filter(|i| i.carrier).map(|i| i.index) else {
            cx.toast(say(french, "No link", "Pas de lien"));
            return;
        };
        let Some(fd) = self.helper.as_ref().map(|(_, fd)| fd.as_raw_fd()) else {
            cx.toast(say(
                french,
                "No capture service",
                "Service de capture absent",
            ));
            return;
        };
        if !self.allowed {
            cx.ask(
                ASK_PROBE,
                Dialog::confirm(
                    say(french, "Send packets?", "Émettre des paquets ?"),
                    say(
                        french,
                        "Only on a network you may test.",
                        "Réseau autorisé seulement.",
                    ),
                )
                .yes(say(french, "allow", "autoriser")),
            );
            return;
        }
        // Waiting before sending: the helper's echo can be read at once.
        self.probing = index;
        let seg = self.segs.entry(index).or_default();
        seg.asked();
        if net::send(fd, &capture::probe_request(index)).is_err() {
            seg.give_up();
        } else {
            self.patience = Some(cx.after(PATIENCE.as_millis() as u64));
        }
        cx.redraw();
    }

    /// Everything one DHCP answer says.
    fn dhcp_fields(&self, d: &Dhcp) -> Vec<(String, String)> {
        let french = self.french;
        let t = |en, fr| say(french, en, fr).to_owned();
        let ip = |v: Option<Ipv4Addr>| v.map(|v| v.to_string()).unwrap_or_default();
        let list = |v: &[Ipv4Addr]| {
            v.iter()
                .map(Ipv4Addr::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut out = vec![
            (t("Message", "Message"), d.message.to_owned()),
            (t("Server", "Serveur"), ip(d.server_id)),
            (t("Offered address", "Adresse offerte"), ip(d.offered_ip)),
            (t("Mask", "Masque"), ip(d.subnet_mask)),
            (t("Router", "Routeur"), list(&d.routers)),
            ("DNS".to_owned(), list(&d.dns)),
            (t("Domain", "Domaine"), d.domain.clone().unwrap_or_default()),
            (
                t("Lease", "Bail"),
                d.lease_seconds
                    .map(|s| format!("{} min", s / 60))
                    .unwrap_or_default(),
            ),
            (t("Relay", "Relais"), ip(d.relay)),
            (t("Source MAC", "MAC source"), d.source_mac.clone()),
        ];
        out.extend(
            d.options
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone())),
        );
        out.retain(|(_, value)| !value.is_empty());
        out
    }

    fn entries(&self) -> Vec<Entry> {
        let french = self.french;
        let t = |en, fr| say(french, en, fr).to_owned();
        let iface = self.test_iface();
        let seg = self.seg();
        let adapter = self.adapter(iface);
        let kind = iface.map_or_else(
            || t("No adapter", "Aucune carte"),
            |i| match (i.wireless, i.carrier) {
                (true, true) => format!("{} · Wi-Fi", i.name),
                (false, true) => format!("{} · {}", i.name, t("cable", "câble")),
                (_, false) => format!("{} · {}", i.name, t("no link", "sans lien")),
            },
        );
        let (verdict, why) = match adapter.as_ref().map(report::assess) {
            Some(Assessment::HostOnly) => (
                t("/32: isolated device", "/32 : poste isolé"),
                t("all goes via gateway", "tout passe par la passerelle"),
            ),
            Some(Assessment::SharedSubnet(p)) => (
                format!("/{p}{}", t(": shared subnet", " : sous-réseau partagé")),
                t("neighbours reachable", "voisins joignables"),
            ),
            _ => (
                t("No address", "Sans adresse"),
                t("nothing to assess", "rien à évaluer"),
            ),
        };
        let probe = match seg.probe {
            Probe::Never => t("takes no lease", "ne prend aucun bail"),
            Probe::Waiting => t("waiting…", "en attente…"),
            Probe::Over if seg.offers.is_empty() => t("no offer", "aucune offre"),
            Probe::Over => format!("{} {}", seg.offers.len(), t("offer(s)", "offre(s)")),
        };
        let mut out = vec![
            Entry::Adapter(kind, t("Enter: next adapter", "Entrée : autre carte")),
            Entry::Text(verdict, why),
            Entry::Probe(probe),
        ];
        if seg.offers.len() > 1 {
            out.push(Entry::Text(
                t("Several DHCP servers!", "Plusieurs serveurs DHCP !"),
                t("one may be rogue", "l'un peut être pirate"),
            ));
        }
        let server = |d: &Dhcp| {
            let ip = d
                .server_id
                .map_or_else(|| "?".to_owned(), |ip| ip.to_string());
            format!("DHCP {ip}")
        };
        let offered = |d: &Dhcp| d.offered_ip.map(|ip| ip.to_string()).unwrap_or_default();
        for o in &seg.offers {
            out.push(Entry::More(
                server(&o.dhcp),
                format!("{} ms · {}", o.ms, offered(&o.dhcp)),
                self.dhcp_fields(&o.dhcp),
            ));
        }
        // Heard without asking: a lease renewal.
        if seg.offers.is_empty()
            && let Some((_, d)) = &seg.heard.dhcp
        {
            out.push(Entry::More(
                server(d),
                format!("{} · {}", d.message, offered(d)),
                self.dhcp_fields(d),
            ));
        }
        let hosts: Vec<(String, String)> = self
            .seg()
            .heard
            .hosts
            .iter()
            .map(|(ip, (mac, _))| (ip.to_string(), mac.clone()))
            .collect();
        let count = format!("{} {}", hosts.len(), t("hosts heard", "hôtes entendus"));
        out.push(Entry::More(count, "ARP".to_owned(), hosts));
        out.push(Entry::Save);
        out
    }

    /// Writes the report of what was observed next to the history.
    fn save_report(&self, cx: &mut Cx) {
        let french = self.french;
        let iface = self.test_iface();
        let Some(adapter) = self.adapter(iface) else {
            cx.toast(say(french, "No adapter", "Aucune carte"));
            return;
        };
        let now = chrono::Utc::now();
        let text = report::markdown(&report::Input {
            generated: now,
            adapter: &adapter,
            listening_since: self.helper.is_some().then_some(self.since),
            capture_status: say(french, "no capture service", "pas de service de capture")
                .to_owned(),
            segment: Some(&self.seg().heard),
            neighbors: self
                .neighbors
                .iter()
                .flat_map(|n| &n.live)
                .map(|l| &l.record)
                .filter(|r| iface.is_some_and(|i| i.name == r.adapter_name))
                .collect(),
            simulated: false,
        });
        let dir = self.data.clone().unwrap_or_else(|| cx.data_dir());
        let name = format!(
            "segmentation-{}.md",
            now.with_timezone(&chrono::Local).format("%Y%m%d-%H%M%S")
        );
        let saved =
            std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(&name), text));
        match saved {
            Ok(()) => cx.toast(&name),
            Err(_) => cx.toast(say(french, "Not saved", "Non enregistré")),
        }
    }

    fn open_entry(&mut self, row: usize, cx: &mut Cx) {
        match self.entries().into_iter().nth(row) {
            Some(Entry::Adapter(..)) => {
                self.next_adapter();
                cx.redraw();
            }
            Some(Entry::Probe(_)) => self.probe(cx),
            Some(Entry::Save) => self.save_report(cx),
            Some(Entry::More(title, _, fields)) if !fields.is_empty() => {
                cx.push(Detail {
                    title,
                    fields,
                    list: List::stopping(),
                });
            }
            _ => {}
        }
    }

    fn open_history(&mut self, cx: &mut Cx) {
        if let Some(neighbors) = &self.neighbors {
            cx.push(Past::new(self.french, neighbors.history.records()));
        }
    }
}

impl Page for Home {
    fn title(&self) -> &str {
        match self.view {
            View::Menu => "ZeroNetCDP",
            View::Port => "Port",
            View::Segment => "Segment",
        }
    }

    /// The menu draws the whole screen.
    fn bars(&self) -> Bars {
        match self.view {
            View::Menu => Bars::none(),
            View::Port | View::Segment => Bars::top(),
        }
    }

    fn back(&mut self, cx: &mut Cx) -> bool {
        if self.view == View::Menu {
            return true;
        }
        self.show(View::Menu, cx);
        false
    }

    fn can_back(&self) -> bool {
        self.view != View::Menu
    }

    /// Another page on top: nothing moves underneath.
    fn covered(&mut self, cx: &mut Cx) {
        self.sleep(cx);
    }

    fn front(&mut self, front: bool, cx: &mut Cx) {
        if !front {
            self.sleep(cx);
        } else if self.view == View::Menu {
            self.wake(cx);
        }
    }

    fn icon(&self) -> &str {
        "ethernet-port"
    }

    fn about(&self) -> &str {
        say(
            self.french,
            "Shows the switch and port at the other end of the cable, from CDP and LLDP, and how the port is segmented. LLDP arrives about every 30 s, CDP every 60 s. Discovery only listens; the DHCP probe and the tools send packets.",
            "Montre le switch et le port au bout du câble, d'après CDP et LLDP, et la segmentation du port. LLDP arrive environ toutes les 30 s, CDP toutes les 60 s. La découverte ne fait qu'écouter ; la sonde DHCP et les outils émettent des paquets.",
        )
    }

    fn commands(&self, c: &mut Commands) {
        c.add(Command::action(PORT, "Port").keys("p"));
        c.add(Command::action(SEGMENT, "Segment").keys("s"));
        c.add(Command::action(NETWORK, say(self.french, "Network", "Réseau")).keys("n"));
        c.add(Command::action(TOOLS, say(self.french, "Tools", "Outils")).keys("t"));
        c.add(Command::action(HISTORY, say(self.french, "History", "Historique")).keys("j"));
        c.add(Command::action(RADAR, "Radar").keys("w"));
        c.add(Command::action(HELP, say(self.french, "Help", "Aide")).keys("h"));
        c.add(Command::toggle(LANGUAGE, "Français", self.french).keys("l"));
    }

    fn command(&mut self, id: u32, _: Step, cx: &mut Cx) {
        match id {
            PORT => self.show(View::Port, cx),
            SEGMENT => self.show(View::Segment, cx),
            NETWORK => self.open_network(cx),
            TOOLS => self.open_tools(cx),
            HISTORY => self.open_history(cx),
            RADAR => self.open_radar(cx),
            HELP => self.open_help(cx),
            LANGUAGE => {
                self.french = !self.french;
                cx.settings().set_bool(FRENCH, self.french);
                self.set_language();
                self.changed(cx);
            }
            _ => {}
        }
    }

    fn start(&mut self, cx: &mut Cx) {
        if let Some(french) = cx.settings().get_bool(FRENCH) {
            self.french = french;
        }
        self.set_language();
        let data = self.data.clone().unwrap_or_else(|| cx.data_dir());
        self.neighbors = Some(Neighbors::open(data.join("history.jsonl")));
        self.ifaces = net::adapters(&self.sys);
        // Without link events the list is still right, only the first row
        // stays as it was at the start.
        if let Ok(fd) = net::link_events() {
            self.links = Some((cx.watch(fd.as_raw_fd()), fd));
        }
        self.connect(cx);
        self.since = chrono::Utc::now();
        self.read_address();
        self.wake(cx);
    }

    fn answer(&mut self, id: u32, answer: Answer, cx: &mut Cx) {
        if id == ASK_PROBE && matches!(answer, Answer::Yes(_)) {
            self.allowed = true;
            self.probe(cx);
        }
    }

    fn ready(&mut self, watch: Watch, cx: &mut Cx) {
        if let Some((links, fd)) = &self.links
            && *links == watch
        {
            let mut buffer = [0u8; 4096];
            while matches!(
                net::receive(fd.as_raw_fd(), &mut buffer),
                Received::Message(_)
            ) {}
            self.ifaces = net::adapters(&self.sys);
            self.read_address();
            self.changed(cx);
        } else {
            self.drain(cx);
        }
    }

    fn timer(&mut self, timer: Timer, cx: &mut Cx) {
        if self.anim == Some(timer) {
            self.ticks += 1;
            if self.ticks >= self.rest {
                self.sleep(cx);
            }
            cx.redraw();
        } else if self.patience == Some(timer) {
            self.patience = None;
            if let Some(seg) = self.segs.get_mut(&self.probing) {
                seg.give_up();
            }
            self.changed(cx);
        } else if self.retry == Some(timer) {
            self.connect(cx);
        } else if self.expiry == Some(timer) {
            self.expiry = None;
            if let Some(neighbors) = &mut self.neighbors {
                neighbors.expire(Instant::now());
            }
            self.schedule_expiry(cx);
            self.changed(cx);
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match self.view {
            View::Menu => {
                let len = self.tiles().len();
                if key == Key::Enter {
                    self.open_tile(self.tile, cx);
                } else {
                    self.tile = menu::step(self.tile, key, len);
                    self.wake(cx);
                    cx.redraw();
                }
            }
            View::Port => {
                if let Some(Action::Open(row)) = self.list.key(key) {
                    self.open_selected(row, cx);
                }
            }
            View::Segment => {
                if let Some(Action::Open(row)) = self.seg_list.key(key) {
                    self.open_entry(row, cx);
                }
            }
        }
    }

    fn draw(&self, ui: &mut Ui) {
        let french = self.french;
        if self.view == View::Menu {
            let seconds = |frames: u32| frames as f32 * FRAME_MS as f32 / 1000.0;
            let (t, age) = (seconds(self.ticks), seconds(self.ticks - self.born));
            // At rest the tiles are in place.
            let age = if self.anim.is_none() { 9.0 } else { age };
            menu::draw(ui, &self.tiles(), self.tile, t, age);
            return;
        }
        if self.view == View::Segment {
            let entries = self.entries();
            let rows: Vec<Row> = entries
                .iter()
                .map(|e| match e {
                    Entry::Adapter(label, note) => {
                        Row::link(label).note(note).icon("arrow-left-right")
                    }
                    Entry::Text(label, note) => Row::text(label).note(note),
                    Entry::Probe(note) => Row::link(say(french, "Probe DHCP", "Sonder le DHCP"))
                        .note(note)
                        .icon("radio-tower"),
                    Entry::More(label, note, _) => Row::link(label).note(note),
                    Entry::Save => Row::link(say(french, "Save report", "Enregistrer le rapport"))
                        .icon("download"),
                })
                .collect();
            ui.list(&self.seg_list, &rows);
            return;
        }
        let (name, value) = match self.first_iface() {
            Some(i) => (i.name.clone(), link_value(french, i)),
            None => (
                "Ethernet".to_owned(),
                say(french, "No adapter", "Aucune carte").to_owned(),
            ),
        };
        let live: Vec<(String, String)> = self
            .neighbors
            .iter()
            .flat_map(|n| &n.live)
            .map(|l| {
                (
                    l.record.neighbor.display_name().to_owned(),
                    summary(&l.record.neighbor),
                )
            })
            .collect();
        let mut rows = vec![Row::info(&name, &value).icon("ethernet-port")];
        rows.extend(
            live.iter()
                .map(|(label, note)| Row::link(label).note(note).icon("network")),
        );
        if self.helper.is_none() {
            rows.push(
                Row::text(say(
                    french,
                    "Capture service unavailable",
                    "Service de capture absent",
                ))
                .note(say(
                    french,
                    "Reboot once after installing",
                    "Redémarrer après l'installation",
                ))
                .icon("triangle-alert"),
            );
        } else if live.is_empty() {
            // The software cannot read the slider: say it when there is no link.
            let linked = self.ifaces.iter().any(|i| i.carrier && !i.wireless);
            rows.push(if linked {
                Row::text(say(french, "Listening…", "À l'écoute…"))
                    .note("LLDP 30 s, CDP 60 s")
                    .icon("clock")
            } else {
                Row::text(say(french, "Plug the cable", "Brancher le câble"))
                    .note(say(
                        french,
                        "slider on HUB (see Help)",
                        "interrupteur HUB (voir Aide)",
                    ))
                    .icon("triangle-alert")
            });
        }
        ui.list(&self.list, &rows);
    }
}

fn owned(fields: Vec<(&'static str, String)>) -> Vec<(String, String)> {
    fields
        .into_iter()
        .map(|(label, value)| (label.to_owned(), value))
        .collect()
}

/// Everything one neighbor, adapter or server announced.
struct Detail {
    title: String,
    fields: Vec<(String, String)>,
    list: List,
}

impl Detail {
    fn new(french: bool, record: &Record) -> Detail {
        Detail {
            title: record.neighbor.display_name().to_owned(),
            fields: owned(fields(french, record)),
            list: List::stopping(),
        }
    }

    fn of_adapter(french: bool, adapter: &Adapter) -> Detail {
        Detail {
            title: adapter.name.clone(),
            fields: owned(netinfo::fields(french, adapter)),
            list: List::stopping(),
        }
    }
}

impl Page for Detail {
    fn title(&self) -> &str {
        &self.title
    }

    fn icon(&self) -> &str {
        "network"
    }

    fn key(&mut self, key: Key, _: &mut Cx) {
        self.list.key(key);
    }

    fn draw(&self, ui: &mut Ui) {
        // Two lines each: values such as a software version are long.
        let rows: Vec<Row> = self
            .fields
            .iter()
            .map(|(label, value)| Row::text(label).note(value))
            .collect();
        ui.list(&self.list, &rows);
    }
}

/// What was heard before, newest first.
struct Past {
    french: bool,
    records: Vec<Record>,
    /// Label and second line of each record.
    lines: Vec<(String, String)>,
    list: List,
}

/// Rows shown; the file keeps everything.
const SHOWN: usize = 200;

impl Past {
    fn new(french: bool, all: &[Record]) -> Past {
        let records: Vec<Record> = all.iter().rev().take(SHOWN).cloned().collect();
        let lines = records
            .iter()
            .map(|r| {
                // "12-10 14:02": the year and seconds are in the detail.
                let time = r.local_time();
                (
                    r.neighbor.display_name().to_owned(),
                    format!(
                        "{} · {}",
                        short_port(&r.neighbor.port_id),
                        time.get(5..16).unwrap_or(&time)
                    ),
                )
            })
            .collect();
        Past {
            french,
            records,
            lines,
            list: List::stopping(),
        }
    }
}

impl Page for Past {
    fn title(&self) -> &str {
        say(self.french, "History", "Historique")
    }

    fn icon(&self) -> &str {
        "list"
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if let Some(Action::Open(i)) = self.list.key(key)
            && let Some(record) = self.records.get(i)
        {
            cx.push(Detail::new(self.french, record));
        }
    }

    fn draw(&self, ui: &mut Ui) {
        if self.lines.is_empty() {
            ui.message(
                "list",
                say(self.french, "Nothing heard yet", "Rien reçu pour l'instant"),
            );
            return;
        }
        let rows: Vec<Row> = self
            .lines
            .iter()
            .map(|(label, note)| Row::link(label).note(note))
            .collect();
        ui.list(&self.list, &rows);
    }
}

/// The adapters, each opening its configuration.
struct Network {
    french: bool,
    adapters: Vec<Adapter>,
    list: List,
}

impl Network {
    fn new(french: bool, source: Adapters) -> Network {
        Network {
            french,
            adapters: netinfo::shown(&source().unwrap_or_default()),
            list: List::new(),
        }
    }
}

impl Page for Network {
    fn title(&self) -> &str {
        say(self.french, "Network", "Réseau")
    }

    fn icon(&self) -> &str {
        "wifi"
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if let Some(Action::Open(i)) = self.list.key(key)
            && let Some(adapter) = self.adapters.get(i)
        {
            cx.push(Detail::of_adapter(self.french, adapter));
        }
    }

    fn draw(&self, ui: &mut Ui) {
        let lines: Vec<(String, String)> = self
            .adapters
            .iter()
            .map(|a| (a.name.clone(), netinfo::summary(self.french, a)))
            .collect();
        let rows: Vec<Row> = lines
            .iter()
            .zip(&self.adapters)
            .map(|((name, note), a)| {
                Row::link(name).note(note).icon(if a.wireless {
                    "wifi"
                } else if a.hardware {
                    "ethernet-port"
                } else {
                    "network"
                })
            })
            .collect();
        ui.list(&self.list, &rows);
    }
}

/// The tests, prefilled from the adapter in use.
struct Tools {
    french: bool,
    adapters: Vec<Adapter>,
    current: usize,
    program: PathBuf,
    data: PathBuf,
    /// Set once the user has said the network may be tested; asked again at
    /// every launch.
    allowed: bool,
    pending: Option<Vec<String>>,
    list: List,
}

impl Tools {
    fn new(
        french: bool,
        adapters: Vec<Adapter>,
        current: usize,
        program: PathBuf,
        data: PathBuf,
    ) -> Tools {
        Tools {
            french,
            adapters,
            current,
            program,
            data,
            allowed: false,
            pending: None,
            list: List::new(),
        }
    }

    fn adapter(&self) -> Option<&Adapter> {
        self.adapters.get(self.current)
    }

    fn gateway(&self) -> String {
        self.adapter()
            .and_then(|a| a.gateways.first())
            .cloned()
            .unwrap_or_default()
    }

    fn dns_server(&self) -> String {
        self.adapter()
            .and_then(|a| a.dns_servers.iter().find(|s| s.parse::<Ipv4Addr>().is_ok()))
            .cloned()
            .unwrap_or_default()
    }

    fn subnet(&self) -> Option<(String, u8)> {
        let address = self.adapter()?.ipv4.first()?;
        Some((address.ip.clone(), address.prefix))
    }

    /// Starts a test, after the confirmation of the first one.
    fn start_test(&mut self, args: Vec<String>, cx: &mut Cx) {
        if !self.allowed {
            self.pending = Some(args);
            cx.ask(
                ASK_ALLOW,
                Dialog::confirm(
                    say(self.french, "Send packets?", "Émettre des paquets ?"),
                    say(
                        self.french,
                        "Only on a network you may test.",
                        "Réseau autorisé seulement.",
                    ),
                )
                .yes(say(self.french, "allow", "autoriser")),
            );
            return;
        }
        cx.push(Running::new(
            self.french,
            self.program.clone(),
            self.data.clone(),
            args,
        ));
    }

    fn choose(&mut self, row: usize, cx: &mut Cx) {
        let french = self.french;
        let ask = |cx: &mut Cx, id, title, value: &str| {
            cx.ask(
                id,
                Dialog::text(title, "")
                    .value(value)
                    .yes(say(french, "start", "lancer")),
            );
        };
        match row {
            0 if !self.gateway().is_empty() => {
                self.start_test(vec!["ping".into(), self.gateway()], cx)
            }
            1 => ask(
                cx,
                ASK_PING,
                say(french, "Ping which host", "Pinger quel hôte"),
                "",
            ),
            2 => ask(
                cx,
                ASK_DNS,
                say(french, "Resolve which name", "Résoudre quel nom"),
                "example.com",
            ),
            3 => {
                let value = format!("{}:443", self.gateway());
                ask(cx, ASK_PORT, say(french, "Host:port", "Hôte:port"), &value);
            }
            4 => {
                if let Some((ip, prefix)) = self.subnet() {
                    self.start_test(vec!["arp".into(), ip, prefix.to_string()], cx);
                }
            }
            5 if !self.adapters.is_empty() => {
                self.current = (self.current + 1) % self.adapters.len();
            }
            _ => {}
        }
    }
}

impl Page for Tools {
    fn title(&self) -> &str {
        say(self.french, "Tools", "Outils")
    }

    fn icon(&self) -> &str {
        "wrench"
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if let Some(Action::Open(row)) = self.list.key(key) {
            self.choose(row, cx);
        }
    }

    fn answer(&mut self, id: u32, answer: Answer, cx: &mut Cx) {
        let Answer::Yes(text) = answer else {
            self.pending = None;
            return;
        };
        let text = text.trim().to_owned();
        match id {
            ASK_ALLOW => {
                self.allowed = true;
                if let Some(args) = self.pending.take() {
                    self.start_test(args, cx);
                }
            }
            ASK_PING if !text.is_empty() => self.start_test(vec!["ping".into(), text], cx),
            ASK_DNS if !text.is_empty() => {
                // "name@server" asks another server than the adapter's.
                let (name, server) = match text.split_once('@') {
                    Some((n, s)) => (n.trim().to_owned(), s.trim().to_owned()),
                    None => (text, self.dns_server()),
                };
                self.start_test(vec!["dns".into(), server, name], cx);
            }
            ASK_PORT => match text.rsplit_once(':') {
                Some((host, port)) if !host.is_empty() && port.parse::<u16>().is_ok() => {
                    self.start_test(vec!["port".into(), host.into(), port.into()], cx);
                }
                _ => cx.toast(say(self.french, "Write host:port", "Écrire hôte:port")),
            },
            _ => {}
        }
    }

    fn draw(&self, ui: &mut Ui) {
        let french = self.french;
        let none = say(french, "No gateway", "Pas de passerelle");
        let gateway = self.gateway();
        let name = self.adapter().map(|a| a.name.clone()).unwrap_or_default();
        let subnet = self.subnet().map_or_else(
            || say(french, "No address", "Sans adresse").to_owned(),
            |(ip, prefix)| format!("{ip}/{prefix}"),
        );
        let rows = [
            Row::text(say(french, "Ping the gateway", "Pinger la passerelle"))
                .note(if gateway.is_empty() { none } else { &gateway })
                .icon("network"),
            Row::link("Ping…").icon("network"),
            Row::link(say(french, "DNS lookup…", "Résolution DNS…")).icon("search"),
            Row::link(say(french, "TCP port…", "Port TCP…")).icon("network"),
            Row::text(say(french, "Scan the subnet", "Scanner le sous-réseau"))
                .note(&subnet)
                .icon("list"),
            Row::link(say(french, "Adapter", "Carte"))
                .note(&name)
                .icon("arrow-left-right"),
        ];
        ui.list(&self.list, &rows);
    }
}

/// One test running in a child process; leaving the page ends it.
struct Running {
    french: bool,
    title: String,
    program: PathBuf,
    data: PathBuf,
    args: Vec<String>,
    lines: Vec<String>,
    list: List,
}

impl Running {
    fn new(french: bool, program: PathBuf, data: PathBuf, args: Vec<String>) -> Running {
        let title = match args.first().map(String::as_str) {
            Some("dns") => args.get(2).cloned(),
            _ => args.get(1).cloned(),
        };
        Running {
            french,
            title: title.unwrap_or_default(),
            program,
            data,
            args,
            lines: Vec::new(),
            list: List::stopping(),
        }
    }
}

impl Page for Running {
    fn title(&self) -> &str {
        &self.title
    }

    fn icon(&self) -> &str {
        "wrench"
    }

    fn start(&mut self, cx: &mut Cx) {
        let program = self.program.to_string_lossy().into_owned();
        let data = self.data.to_string_lossy().into_owned();
        let mut argv = vec![program.as_str(), "run"];
        if self.french {
            argv.push("--fr");
        }
        argv.extend(["--journal", data.as_str()]);
        argv.extend(self.args.iter().map(String::as_str));
        cx.spawn(&argv);
    }

    fn job(&mut self, _: Job, event: JobEvent, _: &mut Cx) {
        match event {
            JobEvent::Line(line) => {
                self.lines.push(line);
                // Keep the newest line on screen while results arrive.
                self.list.set_len(self.lines.len());
                self.list.select(self.lines.len() - 1);
            }
            JobEvent::Done(None) if self.lines.is_empty() => self.lines.push(
                say(
                    self.french,
                    "Could not run the test",
                    "Test impossible à lancer",
                )
                .to_owned(),
            ),
            _ => {}
        }
    }

    fn key(&mut self, key: Key, _: &mut Cx) {
        self.list.key(key);
    }

    fn draw(&self, ui: &mut Ui) {
        if self.lines.is_empty() {
            ui.message("clock", say(self.french, "Running…", "En cours…"));
            return;
        }
        let rows: Vec<Row> = self.lines.iter().map(|l| Row::text(l)).collect();
        ui.list(&self.list, &rows);
    }
}
