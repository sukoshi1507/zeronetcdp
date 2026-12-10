//! The active tests, run as a child process (`zeronetcdp run …`) that prints one
//! line per result: the screen never blocks, and leaving the page stops the
//! test. Ping, DNS, port and ARP scan are those of the desktop tool, with its
//! limits and its journal. Unlike discovery, they transmit.

use netcore::active::tcp::PortState;
use netcore::active::{self, Outcome, Test, journal};
use netcore::i18n::{self, Lang, tr_known};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Echo requests of one ping.
const PINGS: u32 = 4;

/// The test of a child's arguments: `ping HOST`, `dns SERVER NAME`,
/// `port HOST PORT` or `arp ADDRESS PREFIX`.
pub fn parse(args: &[String]) -> Option<Test> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    Some(match args.as_slice() {
        ["ping", target] => Test::Ping {
            target: (*target).to_owned(),
            count: 1,
        },
        ["dns", server, name] => Test::Dns {
            server: (*server).to_owned(),
            name: (*name).to_owned(),
        },
        ["port", target, port] => Test::Port {
            target: (*target).to_owned(),
            port: port.parse().ok().filter(|&p| p > 0)?,
        },
        ["arp", ip, prefix] => Test::ArpScan {
            ip: ip.parse::<Ipv4Addr>().ok()?,
            prefix: prefix.parse().ok()?,
        },
        _ => return None,
    })
}

fn say(french: bool, en: &'static str, fr: &'static str) -> &'static str {
    if french { fr } else { en }
}

fn failed(french: bool, reason: &str) -> String {
    format!("{}: {}", say(french, "Failed", "Échec"), tr_known(reason))
}

/// Runs the test, giving each result line to `out` as soon as it is known.
/// The journal is written first: nothing runs unrecorded.
pub fn run(test: &Test, french: bool, journal_dir: &Path, out: &mut dyn FnMut(String)) -> bool {
    i18n::set(if french { Lang::Fr } else { Lang::En });
    if let Err(e) = journal::record(journal_dir, test.tool(), &test.target()) {
        out(failed(french, &e.to_string()));
        return false;
    }
    let never = AtomicBool::new(false);
    if let Test::Ping { .. } = test {
        return ping(test, french, out);
    }
    if let Test::ArpScan { ip, prefix } = test {
        out(format!(
            "{} {ip}/{prefix}…",
            say(french, "Scanning", "Balayage de")
        ));
    }
    match active::run(test, &never) {
        Outcome::Dns(r) => {
            out(format!("{} · {:.0} ms", tr_known(r.rcode_text()), r.ms));
            for address in r.addresses {
                out(address.to_string());
            }
        }
        Outcome::Port(r) => {
            let state = match r.state {
                PortState::Open => say(french, "Open", "Ouvert"),
                PortState::Closed => say(french, "Closed", "Fermé"),
                PortState::Filtered => say(french, "No answer", "Pas de réponse"),
            };
            out(match r.ms {
                Some(ms) => format!("{state} · {ms:.0} ms"),
                None => state.to_owned(),
            });
        }
        Outcome::Arp { scanned, found } => {
            for (ip, mac) in &found {
                out(format!("{ip}  {mac}"));
            }
            out(format!(
                "{} / {scanned} {}",
                found.len(),
                say(french, "hosts answered", "hôtes ont répondu")
            ));
        }
        Outcome::Failed(reason) => {
            out(failed(french, &reason));
            return false;
        }
        // Handled above.
        Outcome::Ping(_) => {}
    }
    true
}

/// One echo at a time, so each reply shows as it arrives.
fn ping(test: &Test, french: bool, out: &mut dyn FnMut(String)) -> bool {
    let never = AtomicBool::new(false);
    let mut times = Vec::new();
    for i in 0..PINGS {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(500));
        }
        match active::run(test, &never) {
            Outcome::Ping(s) => match s.avg_ms {
                Some(ms) => {
                    times.push(ms);
                    out(format!("{} · {ms:.1} ms", say(french, "Reply", "Réponse")));
                }
                None => out(say(french, "No reply", "Pas de réponse").to_owned()),
            },
            Outcome::Failed(reason) => {
                out(failed(french, &reason));
                return false;
            }
            _ => {}
        }
    }
    let average = if times.is_empty() {
        String::new()
    } else {
        let mean = times.iter().sum::<f64>() / times.len() as f64;
        format!(" · {mean:.1} ms")
    };
    out(format!(
        "{}/{PINGS} {}{average}",
        times.len(),
        say(french, "replies", "réponses")
    ));
    !times.is_empty()
}
