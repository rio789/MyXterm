//! Developer fixture for looking at the update UI without a release: makes a throw-away root + release key pair,
//! a signed `latest.json` for a newer version, and a `jettyterm.sqlite3` that already holds that verified offer.
//!
//! ```text
//! cargo run -p jettyterm-update --example dev_fixture -- <out-dir> [version] [severity]
//! ```
//! Then (local build only, never committed): copy `<out-dir>/root.pub` and `release.pub` over
//! `crates/update/keys/*.pub`, build the app, and start it with `HOME=<fresh dir>` after copying `jettyterm.sqlite3` to
//! `<fresh dir>/Library/Application Support/JettyTerm/` (macOS; `~/.config/myxterm/` on Linux).
//! The keys are generated here and exist nowhere else.

use jettyterm_update::boot::Layout;
use jettyterm_update::metadata::rfc3339;
use jettyterm_update::schedule::Consent;
use jettyterm_update::state::{LastResult, SavedOffer, State};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(
        args.next()
            .ok_or("usage: dev_fixture <out-dir> [version] [severity]")?,
    );
    let version = args.next().unwrap_or_else(|| "9.9.0".into());
    let severity = args.next().unwrap_or_else(|| "none".into());
    std::fs::create_dir_all(&out)?;
    let root = minisign::KeyPair::generate_unencrypted_keypair()?;
    let release = minisign::KeyPair::generate_unencrypted_keypair()?;
    std::fs::write(out.join("root.pub"), root.pk.to_box()?.into_string())?;
    std::fs::write(out.join("release.pub"), release.pk.to_box()?.into_string())?;
    let now = jettyterm_update::now_secs();
    let h = "ab".repeat(32);
    let meta = format!(
        r#"{{
  "schema": 1,
  "channel": "preview",
  "version": "{version}",
  "date": "{date}",
  "expires": "{expires}",
  "notes": "Faster SFTP listings on large folders.\nThe session tree keeps its scroll position after a reconnect.\nFixes a crash when a serial port disappears.",
  "notes_url": "https://github.com/adramelech/MyXterm/releases/tag/v{version}",
  "security": {{ "severity": "{severity}", "advisories": [] }},
  "targets": {{
    "macos-arm64-app": {{ "url": "https://github.com/adramelech/MyXterm/releases/download/v{version}/myxterm-macos-arm64-v{version}.zip", "sha256": "{h}", "size": 31457280 }},
    "linux-x86_64-deb": {{ "url": "https://github.com/adramelech/MyXterm/releases/download/v{version}/jettyterm_{version}_amd64.deb", "sha256": "{h}", "size": 30000000 }}
  }}
}}"#,
        date = rfc3339(now - 3600),
        expires = rfc3339(now + 120 * 86_400),
    );
    let sig = minisign::sign(
        Some(&release.pk),
        &release.sk,
        std::io::Cursor::new(meta.as_bytes()),
        Some("dev fixture"),
        None,
    )?
    .into_string();
    std::fs::write(out.join("latest.json"), &meta)?;
    std::fs::write(out.join("latest.json.minisig"), &sig)?;
    let mut state = State {
        consent: Consent::On,
        include_previews: true,
        launches: 6,
        offer: Some(SavedOffer {
            metadata: meta,
            signature: sig,
            source: "github.com".into(),
            verified_at: now - 60,
        }),
        last_result: Some(LastResult {
            at: now - 60,
            text: format!("{version} is available. Verified."),
            ok: true,
            source: "github.com".into(),
            attention: false,
        }),
        ..State::default()
    };
    jettyterm_update::state::save(&Layout::new(out.join("updates")), &mut state)?;
    println!("wrote fixture to {}", out.display());
    Ok(())
}
