//! Light interop probe for the network tools against public endpoints (docs/testing/PUBLIC_INTEROP_2026-11-28.md).
//!
//! ```text
//! cargo run -p jettyterm-nettools --example nettools_probe -- ports <host> <ports>
//! cargo run -p jettyterm-nettools --example nettools_probe -- dns <host>
//! cargo run -p jettyterm-nettools --example nettools_probe -- ping <host> [count]
//! cargo run -p jettyterm-nettools --example nettools_probe -- trace <host>
//! ```
//!
//! Runs the public API exactly as the Network tools tab does (validated input, own thread and runtime, time limit) and
//! prints every event. One run per invocation; a port check is a plain TCP connect to at most a handful of ports on one
//! host. No ranges, no scanning.

use jettyterm_nettools::{Event, PingOptions};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (tx, rx) = mpsc::channel::<Event>();
    let notify = move |e: Event| {
        let _ = tx.send(e);
    };
    let t0 = Instant::now();
    let run = match (args.first().map(String::as_str), args.get(1)) {
        (Some("ports"), Some(host)) => jettyterm_nettools::port_check(
            host,
            args.get(2).map(String::as_str).unwrap_or("443"),
            Duration::from_secs(3),
            notify,
        ),
        (Some("dns"), Some(host)) => jettyterm_nettools::dns_lookup(host, notify),
        (Some("ping"), Some(host)) => jettyterm_nettools::ping(
            host,
            PingOptions {
                count: args.get(2).and_then(|c| c.parse().ok()).unwrap_or(3),
                ..PingOptions::default()
            },
            notify,
        ),
        (Some("trace"), Some(host)) => jettyterm_nettools::traceroute(host, false, notify),
        _ => {
            eprintln!("usage: nettools_probe ports|dns|ping|trace <host> [ports|count]");
            std::process::exit(2);
        }
    };
    let run = match run {
        Ok(r) => r,
        Err(e) => {
            println!("REFUSED before running: {e}");
            return;
        }
    };
    // Every tool has its own hard limit; this only stops the probe if a run never finishes.
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::Finished(o)) => {
                println!("[{:>6} ms] Finished({o:?})", t0.elapsed().as_millis());
                break;
            }
            Ok(e) => println!("[{:>6} ms] {e:?}", t0.elapsed().as_millis()),
            Err(_) => {
                println!("NO Finished event within 120 s");
                run.stop();
                break;
            }
        }
    }
}
