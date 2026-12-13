//! Which switch port is this CardputerZero plugged into? CDP and LLDP, heard
//! on the wired adapter.
//!
//! Two programs: `zeronetcdp-helper`, a small service that alone holds the right
//! to capture and forwards only discovery frames, and `zeronetcdp`, the
//! unprivileged app that decodes and shows them with the parsers of the
//! desktop tool.

pub mod capture;
pub mod help;
pub mod menu;
pub mod neighbors;
pub mod net;
pub mod netinfo;
pub mod segment;
pub mod tools;
pub mod ui;
pub mod wifi_radar;
