//! The capture service. systemd starts it when the app connects (socket
//! activation) and it exits when the app leaves.
//!
//! For development: `zeronetcdp-helper --listen /tmp/helper.sock`.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::process::ExitCode;
use zeronetcdp::{capture, net};

/// The listening socket systemd passes as descriptor 3.
fn activated() -> Option<OwnedFd> {
    let pid: u32 = std::env::var("LISTEN_PID").ok()?.parse().ok()?;
    let count: u32 = std::env::var("LISTEN_FDS").ok()?.parse().ok()?;
    // SAFETY: systemd's protocol: with this PID, descriptor 3 is ours.
    (pid == std::process::id() && count == 1).then(|| unsafe { OwnedFd::from_raw_fd(3) })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let listener = match args.as_slice() {
        [flag, path] if flag == "--listen" => net::listen(Path::new(path)),
        [] => activated().ok_or_else(|| std::io::Error::other("no socket from systemd")),
        _ => Err(std::io::Error::other(
            "usage: zeronetcdp-helper [--listen PATH]",
        )),
    };
    let served = listener
        .and_then(|l| net::accept(l.as_raw_fd()))
        .and_then(|client| capture::serve(&client, Path::new("/sys/class/net")));
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("zeronetcdp-helper: {e}");
            ExitCode::FAILURE
        }
    }
}
