//! The neighbors heard now, and the history kept on the device.

use crate::net::Iface;
use chrono::{DateTime, Utc};
use netcore::history::History;
use netcore::model::{Protocol, Record, hex};
use netcore::parse;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// More than any real port has; a flood cannot grow the list.
const MAX_LIVE: usize = 32;

pub struct Live {
    pub record: Record,
    pub first_seen: DateTime<Utc>,
    pub expires: Instant,
}

pub struct Neighbors {
    pub live: Vec<Live>,
    pub history: History,
    /// The last failure to read or write the history.
    pub problem: Option<String>,
}

fn same_port(a: &Record, b: &Record) -> bool {
    a.neighbor.protocol == b.neighbor.protocol
        && a.neighbor.chassis_id == b.neighbor.chassis_id
        && a.neighbor.port_id == b.neighbor.port_id
        && a.adapter_name == b.adapter_name
}

impl Neighbors {
    pub fn open(path: PathBuf) -> Neighbors {
        let (history, problem) = match History::open(path.clone()) {
            Ok(h) => (h, None),
            Err(e) => (History::empty(path), Some(e.to_string())),
        };
        Neighbors {
            live: Vec::new(),
            history,
            problem,
        }
    }

    /// Takes a received frame. True when what is on screen changes.
    pub fn ingest(
        &mut self,
        iface: Option<&Iface>,
        frame: &[u8],
        now: Instant,
        at: DateTime<Utc>,
    ) -> bool {
        let Ok(neighbor) = parse::parse_frame(frame) else {
            return false;
        };
        // The device's own announcements, heard on its own adapter.
        if iface.is_some_and(|i| i.mac.eq_ignore_ascii_case(&neighbor.source_mac)) {
            return false;
        }
        let record = Record {
            timestamp: at,
            adapter_id: iface.map(|i| i.name.clone()).unwrap_or_default(),
            adapter_name: iface.map(|i| i.name.clone()).unwrap_or_default(),
            adapter_mac: iface.map(|i| i.mac.clone()).unwrap_or_default(),
            simulated: false,
            neighbor,
            raw_frame: hex(frame),
        };
        let known = self.live.iter().position(|l| same_port(&l.record, &record));
        // A time to live of zero announces that the port is going away.
        if record.neighbor.ttl == 0 {
            return known.map(|i| self.live.remove(i)).is_some();
        }
        let expires = now + Duration::from_secs(record.neighbor.ttl.into());
        match known {
            // The same advertisement again only extends its life.
            Some(i) if self.live[i].record.neighbor == record.neighbor => {
                self.live[i].expires = expires;
                false
            }
            Some(i) => {
                self.keep(&record);
                self.live[i].record = record;
                self.live[i].expires = expires;
                true
            }
            None if self.live.len() < MAX_LIVE => {
                self.keep(&record);
                self.live.push(Live {
                    first_seen: record.timestamp,
                    record,
                    expires,
                });
                // LLDP first, then by name: a stable order on screen.
                self.live.sort_by_key(|l| {
                    (
                        l.record.neighbor.protocol != Protocol::Lldp,
                        l.record.neighbor.display_name().to_owned(),
                    )
                });
                true
            }
            None => false,
        }
    }

    fn keep(&mut self, record: &Record) {
        if let Err(e) = self.history.append(record.clone()) {
            self.problem = Some(e.to_string());
        }
    }

    /// Drops what has expired. True when something went.
    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.live.len();
        self.live.retain(|l| l.expires > now);
        before != self.live.len()
    }

    /// When the next neighbor expires.
    pub fn next_expiry(&self) -> Option<Instant> {
        self.live.iter().map(|l| l.expires).min()
    }
}
