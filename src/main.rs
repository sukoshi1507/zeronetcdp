use std::path::PathBuf;
use std::process::ExitCode;
use zeronetcdp::{net, tools, ui};

/// `run [--fr] --journal DIR TOOL ARGS…`: the child process of one test.
fn run(args: &[String]) -> ExitCode {
    let french = args.first().is_some_and(|a| a == "--fr");
    let args = &args[usize::from(french)..];
    let test = match args {
        [flag, dir, rest @ ..] if flag == "--journal" => tools::parse(rest).map(|t| (dir, t)),
        _ => None,
    };
    let Some((dir, test)) = test else {
        eprintln!("usage: zeronetcdp run [--fr] --journal DIR ping|dns|port|arp …");
        return ExitCode::from(2);
    };
    let ok = tools::run(&test, french, &PathBuf::from(dir), &mut |line| {
        println!("{line}");
    });
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "run") {
        return run(&args[1..]);
    }
    // The override is for development against `zeronetcdp-helper --listen`.
    let socket = std::env::var_os("ZERONETCDP_SOCKET")
        .map_or_else(|| PathBuf::from(net::SOCKET), PathBuf::from);
    gh0st_app::run(ui::Home::new(socket, PathBuf::from("/sys/class/net")));
}
