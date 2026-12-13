//! The radar: choose a Wi-Fi access point or a Bluetooth device, then follow
//! its level to walk towards it. The model and the readings come from network-toolbox; this is
//! the screen. One omnidirectional antenna gives no direction, so none is shown.
//!
//! Passive by default: the levels come from what the radio and NetworkManager
//! already know. Asking for new scans transmits, so it is a choice made on the
//! screen each time, never remembered. Monitor mode is not used.
//!
//! Bluetooth has no passive way: BlueZ discovery sends scan requests, so
//! nothing is heard before the user allows it.

use gh0st_app::gfx::color::rgb;
use gh0st_app::gfx::{Color, Rect};
use gh0st_app::prelude::*;
use network_toolbox::radar::ble::{self, Ble, Heard, Scanner};
use network_toolbox::radar::range::CalibrationError;
use network_toolbox::radar::signal::Trend;
use network_toolbox::radar::source::{Linux, Network, System, list_networks};
use network_toolbox::radar::{FinderSnapshot, FinderTarget, SignalFinder, geiger, sound::Clicker};

const START: u32 = 1;
const GEIGER: u32 = 2;
const SCANS: u32 = 3;
const NAME: u32 = 4;
const CALIBRATE: u32 = 5;
const RESET: u32 = 6;
const REFRESH: u32 = 7;
const BLUETOOTH: u32 = 8;

const ASK_SCANS: u32 = 20;
const ASK_DISTANCE: u32 = 21;

/// Between two redraws of the hunt: the level and the clicks follow it.
const TICK_MS: u64 = 1_000;
/// The gauge spans the same levels as the radar's own scale.
const GAUGE_LOW: f64 = -95.0;
const GAUGE_HIGH: f64 = -25.0;

const HOT: Color = rgb(255, 90, 90);
const COLD: Color = rgb(79, 184, 255);
const STILL: Color = rgb(154, 166, 184);
const TRACK: Color = rgb(40, 46, 58);
const LINE: Color = rgb(124, 240, 190);

/// Shown a word in the language the user chose.
fn say(french: bool, en: &'static str, fr: &'static str) -> &'static str {
    if french { fr } else { en }
}

/// Where the gauge puts a level: 0 at the weakest, 1 at the strongest.
pub fn gauge_fraction(dbm: f64) -> f32 {
    ((dbm - GAUGE_LOW) / (GAUGE_HIGH - GAUGE_LOW)).clamp(0.0, 1.0) as f32
}

/// A level as the list shows it, in percent: the radar's own scale, -90 to -30 dBm.
pub fn percent(dbm: Option<i32>) -> u8 {
    match dbm {
        Some(v) => ((i64::from(v) + 90) * 100 / 60).clamp(0, 100) as u8,
        None => 0,
    }
}

/// The word for a trend, with its colour.
pub fn verdict(french: bool, trend: Trend) -> (&'static str, Color) {
    match trend {
        Trend::Hotter => (say(french, "HOTTER", "PLUS CHAUD"), HOT),
        Trend::Colder => (say(french, "COLDER", "PLUS FROID"), COLD),
        Trend::Steady => (say(french, "STEADY", "STABLE"), STILL),
    }
}

/// A rough distance, with its uncertainty when there is one.
pub fn distance_text(french: bool, distance: Option<f64>, uncertainty: Option<f64>) -> String {
    let Some(d) = distance else {
        return say(french, "distance: no signal", "distance : pas de signal").to_owned();
    };
    let about = say(french, "about", "env.");
    let metres = if d < 10.0 {
        format!("{d:.1}")
    } else {
        format!("{d:.0}")
    };
    match uncertainty {
        Some(u) => format!("{about} {metres} m (±{:.0})", u.max(1.0)),
        None => format!("{about} {metres} m"),
    }
}

/// A distance typed for a calibration: a positive number, comma or point.
pub fn parse_distance(text: &str) -> Option<f64> {
    let value: f64 = text.trim().replace(',', ".").parse().ok()?;
    (value.is_finite() && value > 0.0).then_some(value)
}

fn calibration_text(french: bool, error: CalibrationError) -> &'static str {
    match error {
        CalibrationError::BadDistance => say(
            french,
            "Enter a distance above zero.",
            "Entrer une distance supérieure à zéro.",
        ),
        CalibrationError::NoSignal => say(
            french,
            "Start the hunt and wait for a signal first.",
            "Lancer la chasse et attendre un signal d'abord.",
        ),
        CalibrationError::Inconsistent => say(
            french,
            "The readings do not fit: move and try again.",
            "Les mesures ne collent pas : bougez et recommencez.",
        ),
    }
}

/// The adapter the radar reads: a Wi-Fi one, the one that is up when possible.
fn wifi_adapter() -> Option<String> {
    let all = netcore::platform::adapters().ok()?;
    all.iter()
        .find(|a| a.wireless && a.up)
        .or_else(|| all.iter().find(|a| a.wireless))
        .map(|a| a.name.clone())
}

/// Access points for the demo, without any radio.
fn demo_networks() -> Vec<Network> {
    let ap = |ssid: &str, bssid: &str, channel: &str, security: &str, dbm: i32| Network {
        target: FinderTarget {
            ssid: ssid.to_owned(),
            bssid: bssid.to_owned(),
            channel: channel.to_owned(),
            security: security.to_owned(),
        },
        dbm: Some(dbm),
    };
    vec![
        ap("maison-5G", "02:11:22:33:44:01", "36", "WPA2 WPA3", -48),
        ap("", "02:11:22:33:44:02", "6", "WPA2", -63),
        ap("guest", "02:11:22:33:44:03", "11", "", -75),
    ]
}

fn demo_devices() -> Vec<Network> {
    let device = |name: &str, address: &str, dbm: i32| Network {
        target: FinderTarget {
            ssid: name.to_owned(),
            bssid: address.to_owned(),
            ..FinderTarget::default()
        },
        dbm: Some(dbm),
    };
    vec![
        device("demo-tag", "02:11:22:33:55:01", -55),
        device("", "02:11:22:33:55:02", -82),
    ]
}

/// The finder on the device's Wi-Fi adapter, passive until the user asks.
fn wifi_finder() -> Option<SignalFinder> {
    wifi_adapter().map(|iface| {
        let finder = SignalFinder::new(Box::new(Linux::new(System, iface)));
        finder.set_active_scan(false);
        finder
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    /// The access points heard, to choose one.
    Pick,
    /// The hunt for the one chosen.
    Hunt,
}

pub struct Radar {
    french: bool,
    /// `None` when the device has no Wi-Fi adapter.
    finder: Option<SignalFinder>,
    /// The demo has no adapter: it lists `demo_networks` and simulates levels.
    demo: bool,
    networks: Vec<Network>,
    pick: List,
    /// Hunting Bluetooth devices rather than access points.
    bluetooth: bool,
    heard: Heard,
    /// Present while Bluetooth is scanning, which transmits.
    scanner: Option<Scanner>,
    /// Behind another app: nothing scans.
    behind: bool,
    view: View,
    geiger: bool,
    clicker: Option<Clicker>,
    /// Asked by the user on this screen. Never remembered.
    scanning: bool,
    /// Whether the target's name and BSSID are shown. Hidden at each opening.
    reveal: bool,
    tick: Option<Timer>,
    /// Hunting when another page came on top: it resumes when that closes.
    paused: bool,
}

impl Radar {
    /// The radar on the device's Wi-Fi adapter.
    pub fn new(french: bool) -> Radar {
        Radar::with(french, wifi_finder(), false)
    }

    /// The radar on simulated levels, for the screenshots and the tests.
    pub fn demo(french: bool) -> Radar {
        Radar::with(french, Some(SignalFinder::simulated()), true)
    }

    fn with(french: bool, finder: Option<SignalFinder>, demo: bool) -> Radar {
        Radar {
            french,
            finder,
            demo,
            networks: Vec::new(),
            pick: List::new(),
            bluetooth: false,
            heard: Heard::default(),
            scanner: None,
            behind: false,
            view: View::Pick,
            geiger: true,
            clicker: None,
            scanning: false,
            reveal: false,
            tick: None,
            paused: false,
        }
    }

    fn iface(&self) -> String {
        self.finder
            .as_ref()
            .map(|f| f.snapshot().receiver_name)
            .unwrap_or_default()
    }

    fn running(&self) -> bool {
        self.finder.as_ref().is_some_and(SignalFinder::running)
    }

    /// Reads the access points again. Nothing is sent.
    fn refresh(&mut self) {
        if self.bluetooth && !self.demo {
            // Strongest first again; the list is live afterwards.
            self.networks.clear();
            self.follow_bluetooth();
            return;
        }
        self.networks = if self.bluetooth {
            demo_devices()
        } else if self.demo {
            demo_networks()
        } else {
            match self.iface() {
                iface if iface.is_empty() => Vec::new(),
                iface => list_networks(&System, &iface),
            }
        };
        self.pick.set_len(self.networks.len());
    }

    /// Takes what the scan heard since. The rows already there keep their
    /// place; new devices come after them, strongest first.
    fn follow_bluetooth(&mut self) {
        let mut heard = self.heard.networks();
        let mut next: Vec<Network> = self
            .networks
            .iter()
            .filter_map(|old| {
                let at = heard
                    .iter()
                    .position(|n| n.target.bssid == old.target.bssid)?;
                Some(heard.remove(at))
            })
            .collect();
        heard.sort_by_key(|n| std::cmp::Reverse(n.dbm));
        next.append(&mut heard);
        self.networks = next;
        self.pick.set_len(self.networks.len());
    }

    /// Starts or ends the Bluetooth scan as the screen asks, and keeps the
    /// timer only while something changes by itself.
    fn sync(&mut self, cx: &mut Cx) {
        let wanted = self.bluetooth && self.scanning && !self.demo && !self.behind;
        if !wanted {
            self.scanner = None;
        } else if self.scanner.is_none() {
            self.scanner = Scanner::start(&self.heard).ok();
            if self.scanner.is_none() {
                self.scanning = false;
                cx.toast(say(self.french, "No bluetoothctl", "bluetoothctl absent"));
            }
        }
        if self.running() || self.scanner.is_some() {
            self.arm(cx);
        } else {
            self.disarm(cx);
        }
    }

    /// The other radio starts over, and asks again before it transmits.
    fn set_bluetooth(&mut self, on: bool, cx: &mut Cx) {
        self.stop_hunt(cx);
        self.paused = false;
        self.scanning = false;
        self.bluetooth = on;
        self.sync(cx);
        self.finder = if self.demo {
            Some(SignalFinder::simulated())
        } else if on {
            Some(SignalFinder::new(Box::new(Ble(self.heard.clone()))))
        } else {
            wifi_finder()
        };
        self.view = View::Pick;
        self.pick = List::new();
        self.networks.clear();
        // Nothing is heard yet: the list fills once a scan is allowed.
        if self.demo || !on {
            self.refresh();
        }
    }

    fn ask_scans(&self, cx: &mut Cx) {
        let french = self.french;
        let (title, body) = if self.bluetooth {
            (
                say(french, "Scan Bluetooth?", "Scanner le Bluetooth ?"),
                say(
                    french,
                    "Transmits scan requests. Only where you may test.",
                    "Émet des requêtes de scan. Lieu autorisé seulement.",
                ),
            )
        } else {
            (
                say(french, "Ask for new scans?", "Demander de nouveaux scans ?"),
                say(
                    french,
                    "Transmits probe requests. Only on a network you may test.",
                    "Émet des requêtes de sonde. Réseau autorisé seulement.",
                ),
            )
        };
        cx.ask(
            ASK_SCANS,
            Dialog::confirm(title, body).yes(say(french, "allow", "autoriser")),
        );
    }

    fn choose(&mut self, row: usize, cx: &mut Cx) {
        let Some(network) = self.networks.get(row) else {
            return;
        };
        if let Some(finder) = &mut self.finder {
            finder.set_target(network.target.clone());
        }
        self.view = View::Hunt;
        cx.redraw();
    }

    fn start_geiger(&mut self, cx: &mut Cx) {
        if !self.geiger || self.clicker.is_some() {
            return;
        }
        let level = self.finder.as_ref().and_then(|f| f.snapshot().filtered);
        self.clicker = Clicker::start(geiger::interval_for(level));
        if self.clicker.is_none() {
            // No player on this device: the hunt goes on without sound.
            self.geiger = false;
            cx.toast(say(self.french, "No sound player", "Pas de lecteur son"));
        }
    }

    fn arm(&mut self, cx: &mut Cx) {
        if self.tick.is_none() {
            self.tick = Some(cx.every(TICK_MS));
        }
    }

    fn disarm(&mut self, cx: &mut Cx) {
        if let Some(timer) = self.tick.take() {
            cx.cancel(timer);
        }
    }

    /// Lets the hunt run: the source asks for scans only when the user said so.
    fn start_hunt(&mut self, cx: &mut Cx) {
        let Some(finder) = &mut self.finder else {
            cx.toast(say(self.french, "No Wi-Fi adapter", "Pas de carte Wi-Fi"));
            return;
        };
        if finder.target().is_none() || finder.running() {
            return;
        }
        finder.set_active_scan(self.scanning);
        finder.start();
        self.start_geiger(cx);
        self.arm(cx);
        cx.redraw();
    }

    fn stop_hunt(&mut self, cx: &mut Cx) {
        if let Some(finder) = &mut self.finder {
            finder.stop();
        }
        self.clicker = None;
        self.sync(cx);
        cx.redraw();
    }

    fn toggle_hunt(&mut self, cx: &mut Cx) {
        if self.running() {
            self.stop_hunt(cx);
        } else {
            self.start_hunt(cx);
        }
    }

    fn set_scanning(&mut self, on: bool, cx: &mut Cx) {
        self.scanning = on;
        if let Some(finder) = &self.finder {
            finder.set_active_scan(on);
        }
        self.sync(cx);
    }

    fn ask_distance(&self, cx: &mut Cx) {
        cx.ask(
            ASK_DISTANCE,
            Dialog::text(
                say(self.french, "Distance in metres", "Distance en mètres"),
                "",
            )
            .value("1")
            .yes(say(self.french, "calibrate", "étalonner")),
        );
    }

    /// A row of the hunt the user can read with the level.
    fn target_line(&self) -> String {
        let Some(target) = self.finder.as_ref().and_then(SignalFinder::target) else {
            return String::new();
        };
        if !self.reveal {
            return if self.bluetooth {
                say(
                    self.french,
                    "name and address hidden",
                    "nom et adresse masqués",
                )
            } else {
                say(self.french, "name and BSSID hidden", "nom et BSSID masqués")
            }
            .to_owned();
        }
        let name = if target.ssid.is_empty() && self.bluetooth {
            say(self.french, "(unnamed)", "(sans nom)")
        } else if target.ssid.is_empty() {
            say(self.french, "(hidden network)", "(réseau masqué)")
        } else {
            target.ssid.as_str()
        };
        format!("{name}  {}", target.bssid)
    }
}

impl Page for Radar {
    fn title(&self) -> &str {
        if self.bluetooth { "Radar BT" } else { "Radar" }
    }

    fn icon(&self) -> &str {
        "wifi"
    }

    fn about(&self) -> &str {
        say(
            self.french,
            "Choose an access point, or press b for a Bluetooth device, then follow its level: HOTTER, COLDER, STEADY, a rough distance and optional clicks. Wi-Fi is passive unless you ask for scans. Bluetooth only hears while scanning, which transmits.",
            "Choisir un point d'accès, ou b pour un appareil Bluetooth, puis suivre son niveau : PLUS CHAUD, PLUS FROID, STABLE, une distance approximative, des clics en option. Le Wi-Fi est passif sauf scans demandés. Le Bluetooth n'entend que pendant un scan, qui émet.",
        )
    }

    fn start(&mut self, _: &mut Cx) {
        self.refresh();
    }

    /// Esc steps back from the hunt to the list, and only then closes the page.
    fn back(&mut self, cx: &mut Cx) -> bool {
        if self.view == View::Hunt {
            self.stop_hunt(cx);
            self.paused = false;
            self.view = View::Pick;
            cx.redraw();
            return false;
        }
        true
    }

    fn can_back(&self) -> bool {
        self.view == View::Hunt
    }

    /// Behind another app the hunt pauses, and resumes at the front. Menus and
    /// dialogs over the page leave it running.
    fn front(&mut self, front: bool, cx: &mut Cx) {
        self.behind = !front;
        if front {
            self.sync(cx);
            if self.paused {
                self.paused = false;
                self.start_hunt(cx);
            }
        } else if self.running() {
            self.paused = true;
            self.stop_hunt(cx);
        } else {
            self.sync(cx);
        }
    }

    fn commands(&self, c: &mut Commands) {
        let scans = if self.bluetooth {
            say(
                self.french,
                "Scan Bluetooth (transmits)",
                "Scan Bluetooth (émet)",
            )
        } else {
            say(
                self.french,
                "Ask for new scans (transmits)",
                "Demander des scans (émet)",
            )
        };
        match self.view {
            View::Pick => {
                c.add(
                    Command::action(
                        REFRESH,
                        say(self.french, "Refresh list", "Actualiser la liste"),
                    )
                    .keys("r"),
                );
                if self.demo || ble::available() {
                    c.add(Command::toggle(BLUETOOTH, "Bluetooth", self.bluetooth).keys("b"));
                }
                if self.bluetooth {
                    c.add(Command::toggle(SCANS, scans, self.scanning).keys("a"));
                }
            }
            View::Hunt => {
                let start = if self.running() {
                    say(self.french, "Stop hunt", "Arrêter la chasse")
                } else {
                    say(self.french, "Start hunt", "Lancer la chasse")
                };
                c.add(Command::action(START, start));
                c.add(
                    Command::toggle(
                        GEIGER,
                        say(self.french, "Geiger clicks (g)", "Clics Geiger (g)"),
                        self.geiger,
                    )
                    .keys("g"),
                );
                c.add(Command::toggle(SCANS, scans, self.scanning).keys("a"));
                c.add(
                    Command::toggle(
                        NAME,
                        if self.bluetooth {
                            say(
                                self.french,
                                "Show name and address",
                                "Montrer nom et adresse",
                            )
                        } else {
                            say(self.french, "Show name and BSSID", "Montrer nom et BSSID")
                        },
                        self.reveal,
                    )
                    .keys("v"),
                );
                c.add(
                    Command::action(
                        CALIBRATE,
                        say(self.french, "Calibrate here", "Étalonner ici"),
                    )
                    .keys("c"),
                );
                c.add(
                    Command::action(
                        RESET,
                        say(self.french, "Reset calibration", "Effacer l'étalonnage"),
                    )
                    .keys("z"),
                );
            }
        }
    }

    fn command(&mut self, id: u32, _: Step, cx: &mut Cx) {
        match id {
            START => self.toggle_hunt(cx),
            GEIGER => {
                self.geiger = !self.geiger;
                if self.geiger {
                    self.start_geiger(cx);
                } else {
                    self.clicker = None;
                }
            }
            SCANS => {
                if self.scanning {
                    self.set_scanning(false, cx);
                } else if self.finder.is_some() {
                    self.ask_scans(cx);
                }
            }
            BLUETOOTH => {
                let on = !self.bluetooth;
                self.set_bluetooth(on, cx);
                if on {
                    self.ask_scans(cx);
                }
            }
            NAME => self.reveal = !self.reveal,
            CALIBRATE => {
                if self.finder.is_some() {
                    self.ask_distance(cx);
                }
            }
            RESET => {
                if let Some(finder) = &self.finder {
                    finder.reset_calibration();
                }
                cx.toast(say(self.french, "Calibration reset", "Étalonnage effacé"));
            }
            REFRESH => {
                self.refresh();
                cx.redraw();
            }
            _ => {}
        }
        cx.redraw();
    }

    fn answer(&mut self, id: u32, answer: Answer, cx: &mut Cx) {
        match (id, answer) {
            (ASK_SCANS, Answer::Yes(_)) => self.set_scanning(true, cx),
            (ASK_DISTANCE, Answer::Yes(text)) => {
                let Some(distance) = parse_distance(&text) else {
                    cx.toast(calibration_text(self.french, CalibrationError::BadDistance));
                    return;
                };
                let result = match &self.finder {
                    Some(finder) => finder.calibrate(distance),
                    None => return,
                };
                match result {
                    Ok(()) => cx.toast(say(self.french, "Calibrated", "Étalonné")),
                    Err(error) => cx.toast(calibration_text(self.french, error)),
                }
            }
            _ => {}
        }
        cx.redraw();
    }

    fn timer(&mut self, timer: Timer, cx: &mut Cx) {
        if self.tick == Some(timer) {
            if self.scanner.is_some() {
                self.follow_bluetooth();
            }
            if let (Some(finder), Some(clicker)) = (&self.finder, &self.clicker) {
                clicker.set_interval(geiger::interval_for(finder.snapshot().filtered));
            }
            cx.redraw();
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match self.view {
            View::Pick => {
                if let Some(Action::Open(row)) = self.pick.key(key) {
                    self.choose(row, cx);
                }
            }
            View::Hunt => {
                if key == Key::Enter {
                    self.toggle_hunt(cx);
                }
            }
        }
    }

    fn draw(&self, ui: &mut Ui) {
        match self.view {
            View::Pick => self.draw_pick(ui),
            View::Hunt => self.draw_hunt(ui),
        }
    }
}

impl Radar {
    fn draw_pick(&self, ui: &mut Ui) {
        let french = self.french;
        if self.finder.is_none() {
            let rows = [
                Row::text(say(french, "No Wi-Fi adapter", "Pas de carte Wi-Fi"))
                    .icon("triangle-alert"),
            ];
            ui.list(&self.pick, &rows);
            return;
        }
        if self.networks.is_empty() {
            let (what, hint) = if !self.bluetooth {
                (
                    say(french, "No access point heard", "Aucun point d'accès"),
                    say(french, "r: refresh", "r : actualiser"),
                )
            } else if !self.scanning {
                (say(french, "Not scanning", "Pas de scan"), "a: scan")
            } else if self.heard.refused() {
                (
                    say(french, "Bluetooth is off", "Bluetooth coupé"),
                    say(french, "turn it on", "l'activer"),
                )
            } else {
                (say(french, "Listening…", "À l'écoute…"), "")
            };
            let radio = if self.bluetooth { "bluetooth" } else { "wifi" };
            let rows = [Row::text(what).note(hint).icon(radio)];
            ui.list(&self.pick, &rows);
            return;
        }
        if self.bluetooth {
            // A nameless device is told apart by its address.
            let lines: Vec<(&str, String, u8)> = self
                .networks
                .iter()
                .map(|n| {
                    let name = if n.target.ssid.is_empty() {
                        n.target.bssid.as_str()
                    } else {
                        n.target.ssid.as_str()
                    };
                    let level = n.dbm.map_or_else(String::new, |v| format!("{v} dBm"));
                    (name, level, percent(n.dbm))
                })
                .collect();
            let rows: Vec<Row> = lines
                .iter()
                .map(|(name, level, strength)| Row::signal(name, *strength, false).note(level))
                .collect();
            ui.list(&self.pick, &rows);
            return;
        }
        let lines: Vec<(String, String, u8, bool)> = self
            .networks
            .iter()
            .map(|n| {
                let name = if n.target.ssid.is_empty() {
                    say(french, "(hidden network)", "(réseau masqué)").to_owned()
                } else {
                    n.target.ssid.clone()
                };
                let channel = if n.target.channel.is_empty() {
                    String::new()
                } else {
                    format!("ch {}", n.target.channel)
                };
                (name, channel, percent(n.dbm), !n.target.security.is_empty())
            })
            .collect();
        let rows: Vec<Row> = lines
            .iter()
            .map(|(name, channel, level, secure)| Row::signal(name, *level, *secure).note(channel))
            .collect();
        ui.list(&self.pick, &rows);
    }

    fn draw_hunt(&self, ui: &mut Ui) {
        let french = self.french;
        let snap = self
            .finder
            .as_ref()
            .map(SignalFinder::snapshot)
            .unwrap_or_else(fallback_snapshot);
        let fonts = ui.theme().f;
        let ink = ui.theme().c.fg;
        let muted = ui.theme().c.muted;
        let width = ui.area().w;
        let margin = 8;

        // The verdict and the level.
        let verdict_row = ui.take(30);
        let (word, colour) = if snap.filtered.is_some() {
            verdict(french, snap.trend)
        } else {
            (say(french, "NO SIGNAL", "PAS DE SIGNAL"), muted)
        };
        let canvas = ui.canvas();
        fonts.big.draw(
            canvas,
            verdict_row.x + margin,
            verdict_row.y + verdict_row.h - 4,
            word,
            colour,
        );
        if let Some(level) = snap.filtered {
            let text = format!("{level:.0} dBm");
            let x = verdict_row.x + width - margin - fonts.body_bold.measure(&text);
            fonts
                .body_bold
                .draw(canvas, x, verdict_row.y + verdict_row.h - 4, &text, ink);
        }

        // The filtered level on a gauge.
        let gauge = ui.take(14);
        let canvas = ui.canvas();
        let bar = Rect::new(gauge.x + margin, gauge.y + 3, width - 2 * margin, 8);
        canvas.fill(bar, TRACK);
        if let Some(level) = snap.filtered {
            let fill = (bar.w as f32 * gauge_fraction(level)) as i32;
            canvas.fill(Rect::new(bar.x, bar.y, fill, bar.h), colour);
        }

        // The rough distance and the calibration.
        let distance = ui.take(18);
        let text = distance_text(french, snap.distance_m, snap.uncertainty_m);
        fonts.body.draw(
            ui.canvas(),
            distance.x + margin,
            distance.y + distance.h - 3,
            &text,
            ink,
        );
        let calibrated = match snap.cal_points {
            0 => say(french, "default model", "modèle par défaut").to_owned(),
            n => format!("{} {n}", say(french, "calibrated", "étalonné")),
        };
        let width_calibrated = fonts.small.measure(&calibrated);
        fonts.small.draw(
            ui.canvas(),
            distance.x + width - margin - width_calibrated,
            distance.y + distance.h - 3,
            &calibrated,
            muted,
        );

        // The recent levels, oldest on the left.
        let spark = ui.take(30);
        let canvas = ui.canvas();
        let usable = Rect::new(
            spark.x + margin,
            spark.y + 2,
            width - 2 * margin,
            spark.h - 4,
        );
        canvas.fill(
            Rect::new(usable.x, usable.y + usable.h - 1, usable.w, 1),
            TRACK,
        );
        let samples = &snap.samples;
        if !samples.is_empty() {
            let step = usable.w as f32 / samples.len().max(1) as f32;
            for (i, &level) in samples.iter().enumerate() {
                let at = (gauge_fraction(level) * (usable.h - 2) as f32).round() as i32;
                let x = usable.x + (i as f32 * step) as i32;
                canvas.fill(
                    Rect::new(x, usable.y + usable.h - 2 - at, step.max(1.0) as i32, 2),
                    LINE,
                );
            }
        }

        // What is hunted, hidden unless the user shows it.
        let target = ui.take(16);
        let line = self.target_line();
        fonts.small.draw(
            ui.canvas(),
            target.x + margin,
            target.y + target.h - 3,
            &line,
            muted,
        );

        // Whether it listens, and the state of the options.
        let state = ui.take(16);
        let deaf = self.bluetooth && !self.scanning && !self.demo;
        let mut parts = vec![if deaf {
            say(french, "not scanning (a)", "pas de scan (a)")
        } else if self.running() {
            say(french, "listening", "à l'écoute")
        } else {
            say(french, "stopped", "arrêté")
        }];
        if self.scanning {
            parts.push(say(french, "scans asked", "scans demandés"));
        }
        if self.geiger {
            parts.push(say(french, "clicks", "clics"));
        }
        let text = parts.join(" · ");
        fonts.small.draw(
            ui.canvas(),
            state.x + margin,
            state.y + state.h - 3,
            &text,
            muted,
        );
    }
}

/// What the page shows without a Wi-Fi adapter: nothing heard.
fn fallback_snapshot() -> FinderSnapshot {
    FinderSnapshot {
        running: false,
        rssi: None,
        filtered: None,
        peak: None,
        jitter_db: None,
        distance_m: None,
        uncertainty_m: None,
        path_loss: 0.0,
        tx_power: 0.0,
        cal_points: 0,
        trend: Trend::Steady,
        slope: 0.0,
        delta: 0.0,
        sparse: true,
        age_s: None,
        samples: Vec::new(),
        geiger_cpm: 0.0,
        monitor_rate_hz: None,
        receiver_name: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gauge_and_the_list_follow_the_radar_scale() {
        assert_eq!(gauge_fraction(-95.0), 0.0);
        assert_eq!(gauge_fraction(-25.0), 1.0);
        assert!((gauge_fraction(-60.0) - 0.5).abs() < 1e-6);
        assert_eq!(percent(Some(-90)), 0);
        assert_eq!(percent(Some(-30)), 100);
        assert_eq!(percent(None), 0);
    }

    #[test]
    fn the_trend_words_are_in_both_languages() {
        assert_eq!(verdict(false, Trend::Hotter).0, "HOTTER");
        assert_eq!(verdict(false, Trend::Colder).0, "COLDER");
        assert_eq!(verdict(false, Trend::Steady).0, "STEADY");
        assert_eq!(verdict(true, Trend::Hotter).0, "PLUS CHAUD");
        assert_eq!(verdict(true, Trend::Colder).0, "PLUS FROID");
        assert_eq!(verdict(true, Trend::Steady).0, "STABLE");
    }

    #[test]
    fn a_distance_reads_roughly_and_says_when_there_is_none() {
        assert_eq!(distance_text(false, None, None), "distance: no signal");
        assert_eq!(
            distance_text(false, Some(3.24), Some(1.6)),
            "about 3.2 m (±2)"
        );
        assert_eq!(distance_text(true, Some(14.6), None), "env. 15 m");
    }

    #[test]
    fn a_typed_distance_must_be_a_positive_number() {
        assert_eq!(parse_distance(" 2,5 "), Some(2.5));
        assert_eq!(parse_distance("1"), Some(1.0));
        assert_eq!(parse_distance("0"), None);
        assert_eq!(parse_distance("-3"), None);
        assert_eq!(parse_distance("far"), None);
        assert_eq!(parse_distance("inf"), None);
    }

    #[test]
    fn the_radar_reads_the_system_output_it_is_given() {
        // The parsers of network-toolbox, on what iw and nmcli print.
        let link = "Connected to 02:11:22:33:44:01 (on wlan0)\n\tSSID: maison\n\tsignal: -51 dBm\n";
        assert_eq!(
            network_toolbox::radar::source::parse_link(link),
            Some(("02:11:22:33:44:01".to_owned(), -51))
        );
        let cache = "02\\:11\\:22\\:33\\:44\\:02:80\n";
        assert_eq!(
            network_toolbox::radar::source::parse_cache(cache),
            vec![("02:11:22:33:44:02".to_owned(), 80)]
        );
    }

    #[test]
    fn a_hunt_without_an_adapter_is_not_started() {
        let radar = Radar::with(false, None, false);
        assert!(!radar.running());
        assert_eq!(radar.iface(), "");
    }
}
