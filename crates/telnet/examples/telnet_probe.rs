//! Read-only interop probe for public telnet services (docs/testing/PUBLIC_INTEROP_2026-11-28.md).
//!
//! ```text
//! cargo run -p jettyterm-telnet --example telnet_probe -- <host> [port] [seconds] [--newline]
//! ```
//!
//! Our real client ([`jettyterm_telnet::connect`], its `Reader`, `Writer` and `Control`) talks to the server through a
//! loopback tap that records every byte in both directions. One TCP connection per run. Nothing is typed: at most one
//! Enter (`--newline`) after half the read time. No login, no account, no play.
//!
//! Printed: the negotiation in order (what the server asked, what we answered), whether any request was answered more
//! than once (a loop), and a check that the display stream our `Reader` produced is exactly the server's bytes with the
//! telnet protocol removed (computed independently from the tapped wire bytes), plus a short ANSI-stripped excerpt.

use jettyterm_telnet::protocol::{DO, DONT, IAC, SB, SE, WILL, WONT};
use jettyterm_telnet::{Config, Connection, connect};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dir {
    /// Server to client.
    S,
    /// Client to server.
    C,
}

#[derive(Default)]
struct Tap {
    server: Vec<u8>,
    client: Vec<u8>,
    /// (direction, offset into that direction's bytes) in arrival order, to interleave the negotiation log.
    chunks: Vec<(Dir, usize, Instant)>,
}

fn opt_name(o: u8) -> String {
    let n = match o {
        0 => "BINARY",
        1 => "ECHO",
        3 => "SGA",
        5 => "STATUS",
        6 => "TIMING-MARK",
        24 => "TTYPE",
        25 => "EOR",
        31 => "NAWS",
        32 => "TSPEED",
        33 => "LFLOW",
        34 => "LINEMODE",
        35 => "XDISPLOC",
        36 => "ENVIRON",
        37 => "AUTHENTICATION",
        38 => "ENCRYPT",
        39 => "NEW-ENVIRON",
        42 => "CHARSET",
        69 => "MSDP",
        70 => "MSSP",
        85 => "MCCP1",
        86 => "MCCP2",
        90 => "MSP",
        91 => "MXP",
        93 => "ZMP",
        200 => "ATCP",
        201 => "GMCP",
        _ => return format!("opt{o}"),
    };
    n.to_string()
}

fn cmd_name(c: u8) -> &'static str {
    match c {
        WILL => "WILL",
        WONT => "WONT",
        DO => "DO",
        DONT => "DONT",
        241 => "NOP",
        242 => "DM",
        243 => "BRK",
        244 => "IP",
        245 => "AO",
        246 => "AYT",
        247 => "EC",
        248 => "EL",
        249 => "GA",
        239 => "EOR",
        _ => "?",
    }
}

/// One protocol element found on the wire.
#[derive(Debug, Clone)]
enum Item {
    Neg(u8, u8),
    Sub(u8, Vec<u8>),
    Other(u8),
}

fn describe(i: &Item) -> String {
    match i {
        Item::Neg(c, o) => format!("{} {}", cmd_name(*c), opt_name(*o)),
        Item::Sub(o, data) => {
            let body = match (*o, data.as_slice()) {
                (24, [1]) => "SEND".to_string(),
                (24, [0, rest @ ..]) => format!("IS {:?}", String::from_utf8_lossy(rest)),
                (31, [a, b, c, d]) => format!(
                    "{}x{}",
                    u16::from_be_bytes([*a, *b]),
                    u16::from_be_bytes([*c, *d])
                ),
                _ => format!("{} bytes", data.len()),
            };
            format!("SB {} {body}", opt_name(*o))
        }
        Item::Other(c) => format!("IAC {}", cmd_name(*c)),
    }
}

/// An independent RFC 854 decoder (deliberately simpler than ours): strips commands, un-doubles IAC IAC, keeps the
/// display stream. `nul_after_cr` drops the NVT padding NUL of CR NUL (the server is not in BINARY mode).
struct Decoder {
    state: u8,
    sb: Option<(u8, Vec<u8>)>,
    cr: bool,
}

impl Decoder {
    fn new() -> Decoder {
        Decoder {
            state: 0,
            sb: None,
            cr: false,
        }
    }

    /// Returns items found in `bytes`, appending display bytes to `display`.
    fn feed(&mut self, bytes: &[u8], drop_cr_nul: bool, display: &mut Vec<u8>) -> Vec<Item> {
        let mut items = Vec::new();
        for &b in bytes {
            match self.state {
                // data
                0 => {
                    if b == IAC {
                        self.state = 1;
                    } else if b == 0 && self.cr && drop_cr_nul {
                        self.cr = false;
                    } else {
                        self.cr = b == b'\r';
                        display.push(b);
                    }
                }
                // after IAC
                1 => match b {
                    IAC => {
                        display.push(IAC);
                        self.cr = false;
                        self.state = 0;
                    }
                    WILL | WONT | DO | DONT => self.state = b,
                    SB => self.state = 2,
                    _ => {
                        items.push(Item::Other(b));
                        self.state = 0;
                    }
                },
                // SB option byte
                2 => {
                    self.sb = Some((b, Vec::new()));
                    self.state = 3;
                }
                // SB data
                3 => {
                    if b == IAC {
                        self.state = 4;
                    } else if let Some((_, d)) = &mut self.sb {
                        d.push(b);
                    }
                }
                // SB data after IAC
                4 => {
                    if b == SE {
                        if let Some((o, d)) = self.sb.take() {
                            items.push(Item::Sub(o, d));
                        }
                        self.state = 0;
                    } else if b == IAC {
                        if let Some((_, d)) = &mut self.sb {
                            d.push(IAC);
                        }
                        self.state = 3;
                    } else {
                        // Malformed: treat as a command after IAC (same recovery as RFC-tolerant clients).
                        self.sb = None;
                        self.state = 1;
                        let _ = self.feed(&[b], drop_cr_nul, display);
                    }
                }
                // after IAC WILL/WONT/DO/DONT
                c => {
                    items.push(Item::Neg(c, b));
                    self.state = 0;
                }
            }
        }
        items
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            // CSI ... final byte; OSC ... BEL/ST; charset designation ESC ( X; else ESC + one char.
            match it.next() {
                Some('[') => {
                    for d in it.by_ref() {
                        if ('@'..='~').contains(&d) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(d) = it.next() {
                        if d == '\x07' || (d == '\x1b' && it.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                Some('(' | ')' | '*' | '+' | '#') => {
                    it.next();
                }
                _ => {}
            }
        } else if c == '\n' || c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let newline = args.iter().any(|a| a == "--newline");
    let pos: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    let Some(host) = pos.first().map(|s| s.to_string()) else {
        eprintln!("usage: telnet_probe <host> [port] [seconds] [--newline]");
        std::process::exit(2);
    };
    let port: u16 = pos.get(1).and_then(|p| p.parse().ok()).unwrap_or(23);
    let secs: u64 = pos.get(2).and_then(|p| p.parse().ok()).unwrap_or(6);

    let upstream_addrs: Vec<SocketAddr> = match (host.as_str(), port).to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(e) => {
            println!("RESULT {host}:{port} resolve failed: {e}");
            return;
        }
    };
    // Prefer IPv4, like the rest of these probes (the dev host's IPv6 path is not what we test here).
    let Some(target) = upstream_addrs
        .iter()
        .find(|a| a.is_ipv4())
        .or(upstream_addrs.first())
        .copied()
    else {
        println!("RESULT {host}:{port} has no address");
        return;
    };
    let t0 = Instant::now();
    let upstream = match TcpStream::connect_timeout(&target, Duration::from_secs(10)) {
        Ok(s) => s,
        Err(e) => {
            println!("RESULT {host}:{port} ({target}) TCP connect failed: {e}");
            return;
        }
    };
    println!(
        "connected to {host}:{port} ({target}) in {} ms",
        t0.elapsed().as_millis()
    );
    let _ = upstream.set_nodelay(true);

    // Loopback tap: our client connects here, the tap relays to the server and records both directions.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let tap_port = listener.local_addr().expect("addr").port();
    let tap = Arc::new(Mutex::new(Tap::default()));
    let up_for_close = upstream.try_clone().expect("clone");
    // The tap's pumps poll this between reads, so the harness can never hang on a socket that stays open.
    let stop = Arc::new(AtomicBool::new(false));
    let relay = {
        let tap = tap.clone();
        let stop = stop.clone();
        thread::spawn(move || {
            let (local, _) = listener.accept().expect("accept");
            let _ = local.set_nodelay(true);
            let pump = |mut from: TcpStream, mut to: TcpStream, dir: Dir, tap: Arc<Mutex<Tap>>| {
                let stop = stop.clone();
                thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let _ = from.set_read_timeout(Some(Duration::from_millis(100)));
                    loop {
                        match from.read(&mut buf) {
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    ErrorKind::WouldBlock | ErrorKind::TimedOut
                                ) =>
                            {
                                if stop.load(Ordering::SeqCst) {
                                    break;
                                }
                            }
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                {
                                    let mut t = tap.lock().expect("tap");
                                    let at = match dir {
                                        Dir::S => t.server.len(),
                                        Dir::C => t.client.len(),
                                    };
                                    t.chunks.push((dir, at, Instant::now()));
                                    match dir {
                                        Dir::S => t.server.extend_from_slice(&buf[..n]),
                                        Dir::C => t.client.extend_from_slice(&buf[..n]),
                                    }
                                }
                                if to.write_all(&buf[..n]).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = to.shutdown(Shutdown::Write);
                })
            };
            let a = pump(
                upstream.try_clone().expect("clone"),
                local.try_clone().expect("clone"),
                Dir::S,
                tap.clone(),
            );
            let b = pump(local, upstream, Dir::C, tap);
            let _ = a.join();
            let _ = b.join();
        })
    };

    let mut cfg = Config::new("127.0.0.1", tap_port);
    cfg.cols = 80;
    cfg.rows = 24;
    let Connection {
        mut reader,
        mut writer,
        control,
        ..
    } = match connect(&cfg) {
        Ok(c) => c,
        Err(e) => {
            println!("RESULT client connect to tap failed: {e}");
            return;
        }
    };
    control
        .set_read_timeout(Some(Duration::from_millis(200)))
        .expect("timeout");

    let mut display = Vec::new();
    let mut buf = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut sent_newline = false;
    let mut server_closed = false;
    let mut read_error = None;
    while Instant::now() < deadline {
        if newline && !sent_newline && Instant::now() + Duration::from_secs(secs / 2) >= deadline {
            sent_newline = true;
            let _ = writer.write_all(b"\r\n");
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                server_closed = true;
                break;
            }
            Ok(n) => display.extend_from_slice(&buf[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => {
                read_error = Some(e.to_string());
                break;
            }
        }
    }
    let remote_echo = control.remote_echo();
    // Hang up toward the server first, then drain what the tap already forwarded so the comparison is complete.
    if let Err(e) = up_for_close.shutdown(Shutdown::Both) {
        println!("note: shutdown toward the server: {e}");
    }
    stop.store(true, Ordering::SeqCst);
    control
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    let drain_until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < drain_until {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => display.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    control.close();
    let _ = relay.join();

    let tap = tap.lock().expect("tap");
    // Decode both directions independently, interleaved in arrival order.
    let mut sdec = Decoder::new();
    let mut cdec = Decoder::new();
    let mut ref_display = Vec::new();
    let mut scratch = Vec::new();
    let mut server_binary = false;
    let mut log: Vec<(Dir, Item)> = Vec::new();
    let mut ends = tap.chunks.clone();
    ends.sort_by_key(|c| c.2);
    for (i, (dir, at, _)) in ends.iter().enumerate() {
        let end = ends[i + 1..]
            .iter()
            .find(|c| c.0 == *dir)
            .map(|c| c.1)
            .unwrap_or(match dir {
                Dir::S => tap.server.len(),
                Dir::C => tap.client.len(),
            });
        match dir {
            Dir::S => {
                for it in sdec.feed(&tap.server[*at..end], !server_binary, &mut ref_display) {
                    if let Item::Neg(WILL, 0) = it {
                        server_binary = true;
                    }
                    log.push((Dir::S, it));
                }
            }
            Dir::C => {
                scratch.clear();
                for it in cdec.feed(&tap.client[*at..end], true, &mut scratch) {
                    log.push((Dir::C, it));
                }
            }
        }
    }

    println!("--- negotiation (S = server, C = our client), in order");
    for (d, it) in &log {
        if matches!(it, Item::Other(249) | Item::Other(241)) {
            continue; // GA / NOP: summarised below
        }
        println!("{:?}: {}", d, describe(it));
    }
    let ga = log
        .iter()
        .filter(|(d, i)| *d == Dir::S && matches!(i, Item::Other(249)))
        .count();
    let nop = log
        .iter()
        .filter(|(d, i)| *d == Dir::S && matches!(i, Item::Other(241)))
        .count();
    if ga + nop > 0 {
        println!("S: IAC GA x{ga}, IAC NOP x{nop} (not shown above)");
    }

    // Loops: the same client message for the same option sent more than twice.
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (d, it) in &log {
        if *d == Dir::C
            && let Item::Neg(..) = it
        {
            *counts.entry(describe(it)).or_default() += 1;
        }
    }
    let loops: Vec<_> = counts.iter().filter(|(_, n)| **n > 2).collect();

    let same = display == ref_display;
    let utf8 = std::str::from_utf8(&display).is_ok();
    let text = String::from_utf8_lossy(&display);
    let replacement = text.matches('\u{FFFD}').count();
    let esc = display.iter().filter(|&&b| b == 0x1b).count();
    let ff = display.iter().filter(|&&b| b == IAC).count();
    println!("--- stream");
    println!(
        "wire bytes: server {} / client {}; display bytes ours {} / reference {}",
        tap.server.len(),
        tap.client.len(),
        display.len(),
        ref_display.len()
    );
    println!(
        "display == reference decode: {same}; valid UTF-8: {utf8} ({replacement} replacement chars when decoded lossily); \
         ESC bytes: {esc}; 0xFF bytes shown: {ff}"
    );
    if !same {
        let at = display
            .iter()
            .zip(&ref_display)
            .position(|(a, b)| a != b)
            .unwrap_or(display.len().min(ref_display.len()));
        println!(
            "FIRST DIFFERENCE at display byte {at}: ours {:?} reference {:?}",
            &display[at..display.len().min(at + 16)],
            &ref_display[at..ref_display.len().min(at + 16)]
        );
    }
    println!(
        "server echoes (remote ECHO on): {remote_echo}; sent Enter: {sent_newline}; server closed first: {server_closed}; \
         read error: {}",
        read_error.as_deref().unwrap_or("none")
    );
    if loops.is_empty() {
        println!("negotiation loops: none (no client message repeated more than twice)");
    } else {
        println!("NEGOTIATION LOOP SUSPECTED: {loops:?}");
    }
    println!("--- excerpt (ANSI stripped, first 8 non-empty lines, 76 chars max)");
    for l in strip_ansi(&text)
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(8)
    {
        let l: String = l.chars().take(76).collect();
        println!("| {l}");
    }
    println!(
        "RESULT {host}:{port} {}",
        if same && loops.is_empty() && read_error.is_none() {
            "OK"
        } else {
            "CHECK"
        }
    );
}
