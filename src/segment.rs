//! How this port is segmented: what DHCP and ARP reveal, passively, plus the
//! offers answering a probe. A probe asks what a server would give and never
//! takes a lease.

use chrono::{DateTime, Utc};
use netcore::netwatch::{self, Dhcp, Observation, Segment};
use std::time::{Duration, Instant};

/// How long offers are waited for.
pub const PATIENCE: Duration = Duration::from_secs(5);
/// A busy network cannot grow the lists.
const MAX_HOSTS: usize = 512;
const MAX_OFFERS: usize = 8;

pub struct Offer {
    pub ms: u64,
    pub dhcp: Dhcp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Never,
    Waiting,
    Over,
}

pub struct Segmentation {
    pub heard: Segment,
    pub probe: Probe,
    /// One per server that answered the last probe.
    pub offers: Vec<Offer>,
    /// Transaction and departure of the Discover in flight.
    sent: Option<(u32, Instant)>,
}

impl Default for Segmentation {
    fn default() -> Self {
        Segmentation {
            heard: Segment::default(),
            probe: Probe::Never,
            offers: Vec::new(),
            sent: None,
        }
    }
}

impl Segmentation {
    /// A probe has been asked for.
    pub fn asked(&mut self) {
        self.probe = Probe::Waiting;
        self.offers.clear();
        self.sent = None;
    }

    /// The time to wait is over.
    pub fn give_up(&mut self) {
        self.probe = Probe::Over;
        self.sent = None;
    }

    /// Takes a received frame, `own` being this adapter's address. True when
    /// what is on screen changes.
    pub fn ingest(&mut self, own: &str, frame: &[u8], now: Instant, at: DateTime<Utc>) -> bool {
        match netwatch::parse(frame) {
            Some(Observation::Arp(arp)) => {
                if arp.sender_ip.is_unspecified()
                    || arp.sender_mac.eq_ignore_ascii_case(own)
                    || (self.heard.hosts.len() >= MAX_HOSTS
                        && !self.heard.hosts.contains_key(&arp.sender_ip))
                {
                    return false;
                }
                let known = self
                    .heard
                    .hosts
                    .insert(arp.sender_ip, (arp.sender_mac.clone(), at));
                known.is_none_or(|(mac, _)| mac != arp.sender_mac)
            }
            // The helper telling what it just sent.
            Some(Observation::Dhcp(d))
                if !d.from_server && d.client_mac.eq_ignore_ascii_case(own) =>
            {
                if self.probe == Probe::Waiting {
                    self.sent = Some((d.xid, now));
                }
                false
            }
            Some(Observation::Dhcp(d))
                if d.from_server && matches!(d.message, "Offer" | "ACK" | "NAK") =>
            {
                if let Some((xid, sent)) = self.sent
                    && d.xid == xid
                    && d.message == "Offer"
                    && self.offers.len() < MAX_OFFERS
                    && !self.offers.iter().any(|o| o.dhcp.server_id == d.server_id)
                {
                    let ms = now.duration_since(sent).as_millis() as u64;
                    self.offers.push(Offer {
                        ms,
                        dhcp: d.clone(),
                    });
                }
                self.heard.dhcp = Some((at, d));
                true
            }
            _ => false,
        }
    }
}
