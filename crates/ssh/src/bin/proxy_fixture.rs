//! Test fixture for SSH-010 (not shipped). Two modes:
//!
//! - `relay <host> <port> [--record <file>] [--linger] [extra...]`: a ProxyCommand like `nc host port` or
//!   `aws ssm start-session` (AWS-SSM style: a program whose stdio is the SSH stream). With `--record` it first writes
//!   its pid and every argument it received (NUL-separated) to `<file>`, so tests can check that arguments arrived
//!   literally (REG-033) and that the process is gone after the session closes (REG-057). `--linger` keeps it running
//!   after the stream ends, like a helper that ignores EOF, so only an explicit kill ends it.
//! - `connect <socks5|http> <proxy-host> <proxy-port> <host> <port>`: exactly what `myxterm --proxy-connect` runs
//!   ([`jettyterm_ssh::proxy::stdio_main`]).

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("connect") => std::process::exit(jettyterm_ssh::proxy::stdio_main(&args[1..])),
        Some("exec") => std::process::exit(jettyterm_ssh::proxy::exec_main(&args[1..])),
        Some("relay") if args.len() >= 3 => std::process::exit(relay(&args[1..])),
        _ => {
            eprintln!(
                "usage: jettyterm-proxy-fixture relay <host> <port> [--record f] [--linger] | connect ..."
            );
            std::process::exit(2)
        }
    }
}

fn relay(args: &[String]) -> i32 {
    let (host, port) = (&args[0], &args[1]);
    let mut linger = false;
    let mut it = args[2..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--record" => {
                let Some(path) = it.next() else { return 2 };
                let mut f = match std::fs::File::create(path) {
                    Ok(f) => f,
                    Err(_) => return 3,
                };
                let _ = write!(f, "{}\n{}", std::process::id(), args.join("\0"));
            }
            "--linger" => linger = true,
            _ => {}
        }
    }
    let Ok(port) = port.parse::<u16>() else {
        return 2;
    };
    let code = match std::net::TcpStream::connect((host.as_str(), port)) {
        Ok(s) => match jettyterm_ssh::proxy::relay_stdio(s) {
            Ok(()) => 0,
            Err(_) => 1,
        },
        Err(_) => 1,
    };
    if linger {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    code
}
