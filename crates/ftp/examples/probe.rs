//! Read-only interop probe against a real FTP/FTPS server, anonymous login only.
//!
//! ```text
//! cargo run -p jettyterm-ftp --example probe -- <host> <tls|plain> <dir> [file-in-dir]
//! ```
//!
//! Connects, prints FEAT-derived caps and PWD, lists `dir`, and if `file` is given runs SIZE, MDTM and a capped
//! RETR, then checks the downloaded length against SIZE. It never writes to the server.

use jettyterm_ftp::{Config, Credentials, Security, Session};
use std::process::ExitCode;
use std::time::Instant;

const MAX_DOWNLOAD: usize = 8 << 20;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        eprintln!("usage: probe <host> <tls|plain> <dir> [file-in-dir]");
        return ExitCode::from(2);
    }
    let security = match args[1].as_str() {
        "tls" => Security::ExplicitTls,
        "plain" => Security::Unencrypted,
        other => {
            eprintln!("unknown security {other:?}");
            return ExitCode::from(2);
        }
    };
    match run(
        &args[0],
        security,
        &args[2],
        args.get(3).map(String::as_str),
    )
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            println!("FAIL: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(
    host: &str,
    security: Security,
    dir: &str,
    file: Option<&str>,
) -> Result<(), jettyterm_ftp::Error> {
    let config = Config::new(host, security);
    let t = Instant::now();
    let mut s = Session::connect(&config, &Credentials::Anonymous).await?;
    println!(
        "connected in {} ms, encrypted={}, tls={:?}, encoding={:?}",
        t.elapsed().as_millis(),
        s.is_encrypted(),
        s.tls_version(),
        s.encoding()
    );
    println!("caps: {:?}", s.caps());
    let pwd = s.pwd().await?;
    println!("pwd: {}", String::from_utf8_lossy(&pwd));

    let t = Instant::now();
    let listing = s.list(dir.as_bytes()).await?;
    println!(
        "list {dir}: {:?}, {} entries, unrecognised={}, rejected={}, truncated={}, {} ms",
        listing.source,
        listing.entries.len(),
        listing.unrecognised,
        listing.rejected_names,
        listing.truncated,
        t.elapsed().as_millis()
    );
    for e in listing.entries.iter().take(6) {
        println!(
            "  {:?} {:>12} {:?} {}",
            e.kind,
            e.size.map(|n| n.to_string()).unwrap_or_default(),
            e.modified,
            e.name.display()
        );
    }

    if let Some(file) = file {
        let path = format!("{}/{}", dir.trim_end_matches('/'), file);
        let size = s.size(path.as_bytes()).await;
        println!("size {path}: {size:?}");
        println!("mdtm {path}: {:?}", s.mdtm(path.as_bytes()).await);
        if let Ok(expected) = size {
            if expected as usize > MAX_DOWNLOAD {
                println!("skip retr: {expected} bytes is over the probe cap");
            } else {
                let mut buf = Vec::with_capacity(expected as usize);
                let t = Instant::now();
                let done = s.retr(path.as_bytes(), &mut buf).await?;
                println!(
                    "retr: {} bytes in {} ms, tls_clean_close={:?}, matches SIZE: {}",
                    done.bytes,
                    t.elapsed().as_millis(),
                    done.tls_clean_close,
                    done.bytes == expected && buf.len() as u64 == expected
                );
            }
        }
        // The session must still work after a transfer.
        println!("pwd after: {}", String::from_utf8_lossy(&s.pwd().await?));
    }
    s.quit().await;
    println!("OK");
    Ok(())
}
