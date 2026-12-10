//! What the app knows about networks, without any interface: CDP and LLDP
//! frames, DHCP and ARP, the active tests, the history and the report.

pub mod active;
pub mod history;
pub mod i18n;
pub mod model;
pub mod netwatch;
pub mod parse;
pub mod platform;
pub mod report;

mod french;

/// The name written at the top of a saved report.
pub const APP_NAME: &str = "ZeroNetCDP";
