//! SSH-018 end to end with real components: the built-in engine against a real OpenSSH sshd (X11Forwarding yes,
//! xauth on the server) and a real Xvfb with access control, both set up by `scripts/ci/x11-e2e-setup.sh`.
//!
//! Opt-in: ignored by default and skipped unless `MYXTERM_X11_E2E=1` (CI sets it, together with
//! `MYXTERM_X11_E2E_PORT`, `_USER`, `_KEY`, `DISPLAY` and `XAUTHORITY`). Run:
//! `cargo nextest run -p jettyterm-ssh --run-ignored only -E 'test(/x11_e2e/)'`.
#![cfg(unix)]

mod support;

use jettyterm_ssh::x11::detect::{self, X11Status};
use jettyterm_ssh::{
    AgentSource, AuthMethods, ChannelEvent, ConnectConfig, HopConfig, Pty, X11Forwarding, X11Mode,
    X11Outcome, connect,
};
use std::time::Duration;
use support::*;

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} must be set for the X11 end-to-end test"))
}

fn enabled() -> bool {
    if std::env::var("MYXTERM_X11_E2E").as_deref() == Ok("1") {
        return true;
    }
    eprintln!("SKIP: set MYXTERM_X11_E2E=1 with the fixture from scripts/ci/x11-e2e-setup.sh");
    false
}

/// What the remote X client printed: `R=<XTEST lines>/<screen size>/<DISPLAY host>`.
fn result_line(out: &str) -> Option<(u32, String, String)> {
    out.split("R=").skip(1).find_map(|rest| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None; // the echoed command line (`R=$(…`)
        }
        let rest = &rest[digits.len()..];
        let mut parts = rest.strip_prefix('/')?.splitn(2, '/');
        let dims = parts.next()?.to_string();
        let host: String = parts
            .next()?
            .chars()
            .take_while(|c| !c.is_whitespace())
            .collect();
        Some((digits.parse().ok()?, dims, host))
    })
}

/// The remote X client: counts XTEST in the extension list it can see, reads the screen size, and names its DISPLAY.
/// Untrusted clients don't see XTEST (the SECURITY extension hides it); the 1234x567 screen is the runner's Xvfb.
const REMOTE: &str = "echo \"R=$(xdpyinfo -queryExtensions 2>/dev/null | grep -c XTEST)/$(xdpyinfo 2>/dev/null | awk '/dimensions/{print $2}')/${DISPLAY%%:*}\"; exit\n";

async fn run(mode: X11Mode) -> (X11Outcome, String) {
    let dir = tempfile::tempdir().unwrap();
    let port: u16 = env("MYXTERM_X11_E2E_PORT").parse().unwrap();
    let mut hop = HopConfig::new("127.0.0.1", port, env("MYXTERM_X11_E2E_USER"))
        .with_identity_file(env("MYXTERM_X11_E2E_KEY"));
    hop.methods = AuthMethods {
        agent: false,
        key_files: true,
        password: false,
        keyboard_interactive: false,
    };
    let mut c = ConnectConfig::new(hop, vec![dir.path().join("known_hosts")]);
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(15);
    let conn = connect(c, ScriptBroker::new(vec![accept_host()]))
        .await
        .expect("connect to the fixture sshd");

    let status = detect::detect(true);
    let X11Status::Available { display, .. } = &status else {
        panic!("no local X server detected: {status:?}");
    };
    assert_eq!(display.raw, ":99", "the runner's Xvfb");
    let fwd = X11Forwarding::new(mode, display.clone());
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 200, 50), &fwd)
        .await
        .expect("shell");
    shell.write(REMOTE.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match tokio::time::timeout_at(deadline, shell.recv()).await {
            Ok(Some(ChannelEvent::Data(d) | ChannelEvent::Stderr(d))) => out.extend_from_slice(&d),
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => panic!(
                "the remote shell didn't finish; output so far:\n{}",
                String::from_utf8_lossy(&out)
            ),
        }
    }
    conn.disconnect().await;
    (outcome, String::from_utf8_lossy(&out).into_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the CI fixture (scripts/ci/x11-e2e-setup.sh)"]
async fn x11_e2e_builtin_untrusted_reaches_xvfb_restricted() {
    if !enabled() {
        return;
    }
    let (outcome, out) = run(X11Mode::Untrusted).await;
    assert!(
        matches!(
            outcome,
            X11Outcome::Active {
                mode: X11Mode::Untrusted,
                cookie: true,
                ..
            }
        ),
        "{outcome:?}"
    );
    let (xtest, dims, host) = result_line(&out).unwrap_or_else(|| panic!("no result in:\n{out}"));
    assert_eq!(
        dims, "1234x567",
        "the remote client drew on the runner's Xvfb:\n{out}"
    );
    assert_eq!(host, "localhost", "sshd's forwarded display:\n{out}");
    assert_eq!(xtest, 0, "an untrusted client must not see XTEST:\n{out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the CI fixture (scripts/ci/x11-e2e-setup.sh)"]
async fn x11_e2e_builtin_trusted_reaches_xvfb_unrestricted() {
    if !enabled() {
        return;
    }
    let (outcome, out) = run(X11Mode::Trusted).await;
    assert!(
        matches!(
            outcome,
            X11Outcome::Active {
                mode: X11Mode::Trusted,
                cookie: true,
                ..
            }
        ),
        "{outcome:?}"
    );
    let (xtest, dims, host) = result_line(&out).unwrap_or_else(|| panic!("no result in:\n{out}"));
    assert_eq!(dims, "1234x567", "{out}");
    assert_eq!(host, "localhost", "{out}");
    assert!(xtest >= 1, "a trusted client sees XTEST:\n{out}");
}

#[test]
fn result_line_skips_the_echoed_command() {
    let out = "$ echo \"R=$(xdpyinfo …)\"; exit\r\nR=0/1234x567/localhost\r\nlogout\r\n";
    assert_eq!(
        result_line(out),
        Some((0, "1234x567".to_string(), "localhost".to_string()))
    );
    assert_eq!(result_line("R=$(x)/"), None);
}
