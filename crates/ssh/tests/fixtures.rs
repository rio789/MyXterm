//! Interop tests against the Docker OpenSSH fixtures (`test-infrastructure/ssh`, `cargo xtask ssh-fixtures up`).
//!
//! Opt-in: `MYXTERM_SSH_FIXTURES=1`. Client keys are read from `MYXTERM_SSH_FIXTURE_KEYS` (default
//! `test-infrastructure/ssh/.generated`). Fixture containers generate fresh host keys at start, so every test uses a
//! temporary known_hosts file and accepts first use explicitly through the test broker; nothing touches
//! `~/.ssh/known_hosts`. Fixture credentials are public test values (README of the fixtures).

mod support;

use hmac::{Hmac, KeyInit, Mac};
use jettyterm_ssh::{
    AgentSource, Answer, AuthMethods, ChannelEvent, ConnectConfig, Connection, Error, HopConfig,
    KnownHosts, LocalForward, PromptKindTag, Pty, Secret, connect,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HOST: &str = "127.0.0.1";
const PASSWORD: &str = "tester-password";

fn enabled() -> bool {
    if std::env::var("MYXTERM_SSH_FIXTURES").as_deref() == Ok("1") {
        return true;
    }
    eprintln!(
        "SKIP: set MYXTERM_SSH_FIXTURES=1 with the fixtures running (cargo xtask ssh-fixtures up)"
    );
    false
}

fn keys_dir() -> PathBuf {
    std::env::var_os("MYXTERM_SSH_FIXTURE_KEYS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../test-infrastructure/ssh/.generated")
        })
}

fn client_key() -> PathBuf {
    keys_dir().join("client_ed25519")
}

fn key_only() -> AuthMethods {
    AuthMethods {
        agent: false,
        key_files: true,
        password: false,
        keyboard_interactive: false,
    }
}

fn config(port: u16, kh: &std::path::Path) -> ConnectConfig {
    let mut c = ConnectConfig::new(
        HopConfig::new(HOST, port, "tester")
            .with_identity_file(client_key())
            .with_methods(key_only()),
        vec![kh.to_path_buf()],
    );
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(10);
    c
}

async fn connect_key(port: u16) -> (Connection, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    let broker = ScriptBroker::new(vec![accept_host()]);
    let conn = connect(config(port, &kh), broker.clone()).await.unwrap();
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::HostKey)]);
    (conn, d)
}

#[tokio::test]
async fn key_auth_exec_and_shell_echo() {
    if !enabled() {
        return;
    }
    let (conn, _d) = connect_key(2201).await;
    let out = conn.exec_output(&["uname", "-s"], 4096).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "Linux");
    assert_eq!(out.exit_status, Some(0));

    let mut shell = conn
        .open_shell(Pty::new("xterm-256color", 100, 30))
        .await
        .unwrap();
    shell
        .write(b"stty size; echo jettyterm-$((6*7))\n")
        .await
        .unwrap();
    let mut seen = Vec::new();
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(ev) = shell.recv().await {
            if let ChannelEvent::Data(d) = ev {
                seen.extend_from_slice(&d);
                let text = String::from_utf8_lossy(&seen);
                // The echoed command line contains "$((6*7))"; only the output has the computed value.
                if text.contains("jettyterm-42") && text.contains("30 100") {
                    return true;
                }
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(found, "shell output: {}", String::from_utf8_lossy(&seen));
    shell.resize(120, 40).await.unwrap();
    conn.disconnect().await;
}

#[tokio::test]
async fn password_auth_via_broker_and_no_auto_retry() {
    if !enabled() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    let pw_only = AuthMethods {
        agent: false,
        key_files: false,
        password: true,
        keyboard_interactive: false,
    };
    let mut c = config(2201, &kh);
    c.target = HopConfig::new(HOST, 2201, "tester").with_methods(pw_only);

    let broker = ScriptBroker::new(vec![accept_host(), password(PASSWORD)]);
    let conn = connect(c.clone(), broker.clone()).await.unwrap();
    assert_eq!(
        broker.kinds(),
        vec![(0, PromptKindTag::HostKey), (0, PromptKindTag::Password)]
    );
    let h = &conn.hops()[0];
    KnownHosts::add(&kh, &h.label.host, h.label.port, &h.host_key, false).unwrap();
    drop(conn);

    let broker = ScriptBroker::new(vec![password("wrong-password"), password(PASSWORD)]);
    let err = connect(c, broker.clone()).await.unwrap_err();
    assert!(matches!(err, Error::AuthFailed { .. }), "{err}");
    assert_eq!(
        broker.kinds(),
        vec![(0, PromptKindTag::Password)],
        "asked once, never retried"
    );
}

#[tokio::test]
async fn changed_host_key_is_refused() {
    if !enabled() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    let bogus = host_key_of(&ed25519(42));
    KnownHosts::add(&kh, HOST, 2201, &bogus, false).unwrap();
    let broker = ScriptBroker::new(vec![accept_host(), password(PASSWORD)]);
    match connect(config(2201, &kh), broker.clone())
        .await
        .unwrap_err()
    {
        Error::HostKeyChanged { expected, got, .. } => {
            assert_eq!(expected, bogus.fingerprint());
            assert!(got.starts_with("SHA256:") && got != expected);
        }
        e => panic!("expected HostKeyChanged, got {e}"),
    }
    assert!(broker.seen().is_empty());
}

#[tokio::test]
async fn jump_chain_through_bastion() {
    if !enabled() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    let mut c = ConnectConfig::new(
        HopConfig::new("target", 22, "tester")
            .with_identity_file(client_key())
            .with_methods(key_only()),
        vec![kh.clone()],
    )
    .with_jump(
        HopConfig::new(HOST, 2206, "tester")
            .with_identity_file(client_key())
            .with_methods(key_only()),
    );
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(10);
    let broker = ScriptBroker::new(vec![accept_host(), accept_host()]);
    let conn = connect(c, broker.clone()).await.unwrap();
    assert_eq!(
        broker.kinds(),
        vec![(0, PromptKindTag::HostKey), (1, PromptKindTag::HostKey)],
        "each hop's host key is checked separately"
    );
    let seen = broker.seen();
    assert_eq!(seen[1].hop.host, "target");
    assert!(seen[1].hop.is_target());
    let out = conn
        .exec_output(&["cat", "/etc/hostname"], 4096)
        .await
        .unwrap();
    assert!(!out.stdout.is_empty());
    // The fixtures share host keys (same image), so prove we reached a different machine by its hostname.
    let (bastion, _d2) = connect_key(2206).await;
    let b = bastion
        .exec_output(&["cat", "/etc/hostname"], 4096)
        .await
        .unwrap();
    assert_ne!(
        out.stdout, b.stdout,
        "the command ran on the target, not on the bastion"
    );
    conn.disconnect().await;
}

#[tokio::test]
async fn sftp_list_and_missing_subsystem() {
    if !enabled() {
        return;
    }
    let (conn, _d) = connect_key(2201).await;
    let sftp = conn.open_sftp().await.unwrap();
    let names: Vec<String> = sftp
        .read_dir("data")
        .await
        .unwrap()
        .map(|e| e.file_name().to_string())
        .collect();
    assert!(names.iter().any(|n| n == "64M.bin"), "{names:?}");
    drop(sftp);

    let (nosftp, _d2) = connect_key(2204).await;
    let t = std::time::Instant::now();
    let err = match nosftp.open_sftp().await {
        Ok(_) => panic!("SFTP opened on the nosftp fixture"),
        Err(e) => e,
    };
    assert!(matches!(err, Error::SftpUnavailable(_)), "{err}");
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "missing subsystem must not hang"
    );
    // The same connection keeps working (REG-017).
    let out = nosftp.exec_output(&["echo", "still-ok"], 64).await.unwrap();
    assert_eq!(out.stdout, b"still-ok\n");
}

#[tokio::test]
async fn local_forward_reaches_remote_port() {
    if !enabled() {
        return;
    }
    let (conn, _d) = connect_key(2201).await;
    // Forward to the fixture's own sshd: the banner proves bytes flow end to end.
    let fwd = conn
        .forward_local(LocalForward::new("127.0.0.1", 22))
        .await
        .unwrap();
    let mut s = tokio::net::TcpStream::connect(fwd.local_addr())
        .await
        .unwrap();
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(10), s.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("SSH-2.0-OpenSSH"));
    s.write_all(b"SSH-2.0-probe\r\n").await.unwrap();
    drop(s);
    let addr = fwd.local_addr();
    drop(fwd);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(tokio::net::TcpStream::connect(addr).await.is_err());
}

fn totp_now(secret_b32: &str) -> String {
    let key = data_encoding::BASE32_NOPAD
        .decode(secret_b32.as_bytes())
        .unwrap();
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 30;
    let mut mac = <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(&key).unwrap();
    mac.update(&t.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let off = (h[h.len() - 1] & 0x0f) as usize;
    let code = (u32::from_be_bytes([h[off], h[off + 1], h[off + 2], h[off + 3]]) & 0x7fff_ffff)
        % 1_000_000;
    format!("{code:06}")
}

/// Answers keyboard-interactive rounds by looking at the (unverified) prompt text: test-only logic.
struct KbdBroker {
    rounds: std::sync::Mutex<Vec<String>>,
}

impl jettyterm_ssh::Broker for KbdBroker {
    async fn prompt(&self, p: jettyterm_ssh::Prompt) -> Answer {
        match p.kind {
            jettyterm_ssh::PromptKind::HostKey { .. } => Answer::AcceptHostKey,
            jettyterm_ssh::PromptKind::KeyboardInteractive { prompts, .. } => {
                let answers = prompts
                    .iter()
                    .map(|q| {
                        self.rounds
                            .lock()
                            .unwrap()
                            .push(q.text.as_str().to_string());
                        if q.text.as_str().to_lowercase().contains("verification") {
                            Secret::new(totp_now("JBSWY3DPEHPK3PXP"))
                        } else {
                            Secret::new("mfa-password")
                        }
                    })
                    .collect();
                Answer::Responses(answers)
            }
            _ => Answer::Cancel,
        }
    }
}

#[tokio::test]
async fn keyboard_interactive_totp_and_password() {
    if !enabled() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    let mut c = config(2203, &kh);
    c.target = HopConfig::new(HOST, 2203, "mfa").with_methods(AuthMethods {
        agent: false,
        key_files: false,
        password: true,
        keyboard_interactive: true,
    });
    let broker = Arc::new(KbdBroker {
        rounds: Default::default(),
    });
    let conn = connect(c, broker.clone()).await.unwrap();
    let rounds = broker.rounds.lock().unwrap().clone();
    assert!(rounds.len() >= 2, "{rounds:?}");
    let out = conn.exec_output(&["id", "-un"], 64).await.unwrap();
    assert_eq!(out.stdout, b"mfa\n");
}

#[cfg(unix)]
#[tokio::test]
async fn agent_auth_with_private_agent() {
    if !enabled() {
        return;
    }
    // A private ssh-agent on a temp socket, so the developer's own agent is never used.
    let d = tempfile::tempdir().unwrap();
    let sock = d.path().join("agent.sock");
    let Ok(mut agent) = tokio::process::Command::new("ssh-agent")
        .arg("-D")
        .arg("-a")
        .arg(&sock)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        eprintln!("SKIP: ssh-agent not available");
        return;
    };
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let added = tokio::process::Command::new("ssh-add")
        .arg(client_key())
        .env("SSH_AUTH_SOCK", &sock)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(added, "ssh-add failed");

    let kh = d.path().join("known_hosts");
    let mut c = config(2201, &kh);
    c.agent = AgentSource::Path(sock.clone());
    c.target = HopConfig::new(HOST, 2201, "tester").with_methods(AuthMethods {
        agent: true,
        key_files: false,
        password: false,
        keyboard_interactive: false,
    });
    let broker = ScriptBroker::new(vec![accept_host()]);
    let conn = connect(c.clone(), broker.clone()).await.unwrap();
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::HostKey)]);
    let out = conn.exec_output(&["echo", "agent-ok"], 64).await.unwrap();
    assert_eq!(out.stdout, b"agent-ok\n");
    // The signature was announced to the broker (M2/M3: "waiting for the agent" state on the card).
    assert!(
        broker
            .notices()
            .iter()
            .any(|(_, n)| matches!(n, jettyterm_ssh::Notice::AgentSigning { .. }))
    );
    conn.disconnect().await;

    // M6: naming the key to use: a fingerprint the agent doesn't hold means nothing is offered.
    c.target.identity_fingerprints = vec!["SHA256:not-a-key-in-this-agent".into()];
    let err = connect(c, ScriptBroker::new(vec![accept_host()]))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthFailed { .. }), "{err}");
    let _ = agent.kill().await;
}

/// B1 + F-COR-1 against real OpenSSH: a 256 MiB stream on one channel that nobody reads is paused by the SSH window
/// (not closed, at most one window buffered); the shell on the same connection keeps echoing; then all of it arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_channel_does_not_freeze_the_shell() {
    if !enabled() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    let c = config(2201, &kh);
    let conn = connect(c, ScriptBroker::new(vec![accept_host()]))
        .await
        .unwrap();
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let mut flood = conn
        .exec(&["head", "-c", "268435456", "/dev/zero"])
        .await
        .unwrap();
    for i in 0..10 {
        let marker = format!("mx-echo-{i}");
        let t = std::time::Instant::now();
        shell
            .write(format!("echo {marker}\n").as_bytes())
            .await
            .unwrap();
        let mut seen = Vec::new();
        loop {
            match tokio::time::timeout(Duration::from_secs(5), shell.recv())
                .await
                .expect("shell stalled behind an unread channel")
            {
                Some(ChannelEvent::Data(d)) => {
                    seen.extend_from_slice(&d);
                    if String::from_utf8_lossy(&seen).matches(&marker).count() >= 2 {
                        break; // the echoed command line and the output
                    }
                }
                Some(_) => {}
                None => panic!("shell closed"),
            }
        }
        assert!(
            t.elapsed() < Duration::from_secs(1),
            "echo took {:?}",
            t.elapsed()
        );
    }
    assert_eq!(
        flood.reader.close_reason(),
        None,
        "the paused channel was cut"
    );
    let buffered = flood.reader.buffered();
    assert!(
        buffered <= jettyterm_ssh::CHANNEL_WINDOW as usize + 64 * 1024,
        "{buffered} bytes buffered for a paused reader"
    );
    let mut received = 0usize;
    while let Some(ev) = tokio::time::timeout(Duration::from_secs(30), flood.recv())
        .await
        .expect("flood stalled after resuming")
    {
        if let ChannelEvent::Data(d) = ev {
            received += d.len();
        }
    }
    assert_eq!(received, 268435456);
    assert_eq!(
        flood.reader.close_reason(),
        Some(jettyterm_ssh::ChannelCloseReason::Closed)
    );
    let t = std::time::Instant::now();
    conn.disconnect().await;
    assert!(t.elapsed() < Duration::from_secs(3));
}

/// SSH-008 interop: an entry we write is accepted by OpenSSH with strict checking, and one OpenSSH writes is Known to us.
#[cfg(unix)]
#[tokio::test]
async fn known_hosts_interop_with_openssh() {
    if !enabled() {
        return;
    }
    let openssh = |kh: &std::path::Path, extra: &[&str]| {
        let mut c = std::process::Command::new("ssh");
        c.args(["-F", "/dev/null", "-o", "BatchMode=yes"])
            .args(["-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none"])
            .arg("-o")
            .arg(format!("UserKnownHostsFile={}", kh.display()))
            .args(extra)
            .arg("-i")
            .arg(client_key())
            .args(["-p", "2201", "tester@127.0.0.1", "true"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        c.status().map(|s| s.success())
    };
    for hashed in [false, true] {
        let (conn, d) = connect_key(2201).await;
        let kh = d.path().join("ours");
        let h = &conn.hops()[0];
        KnownHosts::add(&kh, &h.label.host, h.label.port, &h.host_key, hashed).unwrap();
        let Ok(ok) = openssh(&kh, &["-o", "StrictHostKeyChecking=yes"]) else {
            eprintln!("SKIP: no OpenSSH client");
            return;
        };
        assert!(
            ok,
            "OpenSSH rejected our known_hosts entry (hashed={hashed})"
        );
    }
    // The other way round: OpenSSH records the key, and we must see it as Known (no host-key prompt).
    let d = tempfile::tempdir().unwrap();
    let theirs = d.path().join("theirs");
    for hash in ["no", "yes"] {
        let _ = std::fs::remove_file(&theirs);
        let hash_opt = format!("HashKnownHosts={hash}");
        let ok = openssh(
            &theirs,
            &["-o", "StrictHostKeyChecking=accept-new", "-o", &hash_opt],
        )
        .unwrap();
        assert!(ok);
        let broker = ScriptBroker::new(vec![]);
        let conn = connect(config(2201, &theirs), broker.clone())
            .await
            .unwrap();
        assert!(broker.seen().is_empty(), "{hash_opt}: {:?}", broker.kinds());
        drop(conn);
    }
}
