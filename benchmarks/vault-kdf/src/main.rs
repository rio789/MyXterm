//! Vault KDF timing (VAULT-002, docs/security/VAULT_FORMAT.md §6).
//!
//! Times one Argon2id derivation exactly as the vault format runs it ([`kdf_probe`]: our own zeroizing block buffer,
//! allocation, derivation and wipe included) for m = 64 and 256 MiB, p = 1, t = 3..10, then prints the passes the
//! calibration rule would choose on this machine (raise t from 3 until one derivation takes ≥ 500 ms, cap 10), and
//! the time to decrypt payloads of typical sizes with an unlocked vault (no KDF).
//!
//! Run: `cargo run --profile fast -p vault-kdf` (full matrix, 5 runs each), or `-- --quick` (t = 3 only, 3 runs; for
//! CI logs). `-- --runs N` changes the run count. Numbers are recorded in docs/performance/VAULT_KDF.md.

#![forbid(unsafe_code)]

use jettyterm_vault_format::{self as vf, KdfParams, OsRng, kdf_probe};
use std::time::{Duration, Instant};

const MIB: u32 = 1024;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// (median, min, max) in milliseconds.
fn summary(mut v: Vec<Duration>) -> (f64, f64, f64) {
    v.sort();
    let median = if v.len() % 2 == 1 {
        ms(v[v.len() / 2])
    } else {
        (ms(v[v.len() / 2 - 1]) + ms(v[v.len() / 2])) / 2.0
    };
    (median, ms(v[0]), ms(*v.last().expect("runs")))
}

fn time_kdf(params: &KdfParams, runs: usize) -> Result<Vec<Duration>, vf::Error> {
    kdf_probe(params)?; // warm-up: page faults, allocator
    let mut out = Vec::with_capacity(runs);
    for _ in 0..runs {
        let t = Instant::now();
        kdf_probe(params)?;
        out.push(t.elapsed());
    }
    Ok(out)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quick = args.iter().any(|a| a == "--quick");
    let runs = args
        .iter()
        .position(|a| a == "--runs")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(if quick { 3 } else { 5 })
        .max(1);
    let passes: Vec<u32> = if quick { vec![3] } else { (3..=10).collect() };

    println!(
        "vault-kdf: Argon2id v0x13, p = 1, {runs} runs after one warm-up; {} {}; median / min / max ms",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!("| m | t | median ms | min ms | max ms |");
    println!("|---|---|---|---|---|");
    for m_mib in [64u32, 256] {
        let mut t3 = None;
        for &t in &passes {
            let params = match KdfParams::new(m_mib * MIB, t, 1) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("m {m_mib} MiB t {t}: {e}");
                    continue;
                }
            };
            match time_kdf(&params, runs) {
                Ok(samples) => {
                    let (med, min, max) = summary(samples);
                    if t == 3 {
                        t3 = Some(Duration::from_secs_f64(med / 1e3));
                    }
                    println!("| {m_mib} MiB | {t} | {med:.0} | {min:.0} | {max:.0} |");
                }
                Err(e) => eprintln!("m {m_mib} MiB t {t}: {e}"),
            }
        }
        if let (Some(d), Ok(base)) = (t3, KdfParams::new(m_mib * MIB, 3, 1)) {
            println!(
                "calibration for m = {m_mib} MiB: t = {} (t = 3 took {:.0} ms; target ≥ {} ms, cap t = {})",
                base.calibrated(d).t(),
                ms(d),
                vf::CALIBRATION_TARGET.as_millis(),
                vf::CALIBRATION_MAX_T
            );
        }
    }

    // Payload decrypt with an unlocked vault (what every credential release costs), and seal (every save).
    let mut rng = OsRng;
    let Ok((_, mut vault)) =
        vf::create("benchmark master password", KdfParams::LOW_MEMORY, &mut rng)
    else {
        eprintln!("create failed");
        return;
    };
    println!("| payload | read (decrypt) median ms | seal median ms |");
    println!("|---|---|---|");
    for size in [64usize << 10, 1 << 20, 4 << 20] {
        let payload = vec![0x5a; size];
        let Ok(bytes) = vault.seal(&payload, &mut rng) else {
            eprintln!("seal failed");
            return;
        };
        let mut reads = Vec::new();
        let mut seals = Vec::new();
        for _ in 0..runs.max(5) {
            let t = Instant::now();
            let p = vault.read(&bytes).expect("read");
            reads.push(t.elapsed());
            assert_eq!(p.len(), size);
            let t = Instant::now();
            let _ = vault.seal(&payload, &mut rng).expect("seal");
            seals.push(t.elapsed());
        }
        println!(
            "| {} KiB | {:.2} | {:.2} |",
            size >> 10,
            summary(reads).0,
            summary(seals).0
        );
    }
}
