//! The adapters of the device and what they are configured with: address,
//! gateway, DNS, link and Wi-Fi association.

use netcore::platform::{Adapter, subnet_mask};

fn say(french: bool, en: &'static str, fr: &'static str) -> &'static str {
    if french { fr } else { en }
}

/// Real adapters, and virtual ones that are up with an address (a VPN).
pub fn shown(all: &[Adapter]) -> Vec<Adapter> {
    let mut out: Vec<Adapter> = all
        .iter()
        .filter(|a| a.hardware || (a.up && !a.ipv4.is_empty()))
        .cloned()
        .collect();
    // Wired first, then Wi-Fi, then the others.
    out.sort_by_key(|a| (!a.hardware, a.wireless, a.name.clone()));
    out
}

/// "192.0.2.20/24", or the state when there is no address.
pub fn summary(french: bool, a: &Adapter) -> String {
    match a.ipv4.first() {
        Some(address) => format!("{}/{}", address.ip, address.prefix),
        None if a.up => say(french, "No address", "Sans adresse").to_owned(),
        None => say(french, "No link", "Pas de lien").to_owned(),
    }
}

/// The adapter a test starts from: wired with a gateway, then any with a
/// gateway, then any real one with an address.
pub fn primary(all: &[Adapter]) -> Option<Adapter> {
    let list = shown(all);
    let addressed = |a: &&Adapter| a.up && !a.ipv4.is_empty();
    list.iter()
        .filter(addressed)
        .find(|a| !a.gateways.is_empty())
        .or_else(|| list.iter().filter(addressed).find(|a| a.hardware))
        .cloned()
}

/// Label and value of everything known about one adapter.
pub fn fields(french: bool, a: &Adapter) -> Vec<(&'static str, String)> {
    let t = |en, fr| say(french, en, fr);
    let join = |v: &[String]| v.join(", ");
    let mut out = vec![
        (
            "IPv4",
            a.ipv4
                .iter()
                .map(|x| format!("{}/{}", x.ip, x.prefix))
                .collect::<Vec<_>>()
                .join(", "),
        ),
        (
            t("Subnet mask", "Masque"),
            a.ipv4
                .first()
                .map_or_else(String::new, |x| subnet_mask(x.prefix)),
        ),
        (t("Gateway", "Passerelle"), join(&a.gateways)),
        ("DNS", join(&a.dns_servers)),
        (t("Domain", "Domaine"), a.dns_suffix.clone()),
        (
            t("Link", "Lien"),
            a.link_speed_bps
                .map_or_else(String::new, |s| format!("{} Mb/s", s / 1_000_000)),
        ),
        (
            "Duplex",
            match a.full_duplex {
                Some(true) => "full".to_owned(),
                Some(false) => "half".to_owned(),
                None => String::new(),
            },
        ),
    ];
    if let Some(w) = &a.wifi {
        out.extend([
            ("SSID", w.ssid.clone()),
            (t("Access point", "Point d'accès"), w.bssid.clone()),
            (
                "Signal",
                w.signal_dbm.map_or_else(
                    || format!("{} %", w.signal_percent),
                    |dbm| format!("{} % ({dbm} dBm)", w.signal_percent),
                ),
            ),
            (
                t("Channel", "Canal"),
                w.channel.map_or_else(String::new, |c| c.to_string()),
            ),
            (t("Standard", "Norme"), w.standard.to_owned()),
            (
                t("Rate in / out", "Débit reçu / émis"),
                format!("{} / {} Mb/s", w.rx_mbps, w.tx_mbps),
            ),
        ]);
    }
    out.extend([
        ("MAC", a.mac.clone()),
        (
            "IPv6",
            a.ipv6
                .iter()
                .map(|x| x.ip.clone())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        (t("Driver", "Pilote"), a.description.clone()),
    ]);
    out.retain(|(_, value)| !value.is_empty());
    out
}
