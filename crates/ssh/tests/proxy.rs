//! SSH-010: SOCKS5 / HTTP CONNECT proxies and ProxyCommand in front of the in-process SSH server, alone and as the
//! first hop of a jump chain (REG-054); ProxyCommand argv reaches the child literally (REG-033); the child is gone
//! after the session closes (REG-057); the system-OpenSSH helper (`--proxy-connect`) carries bytes both ways.

mod support;

use jettyterm_ssh::{
    AgentSource, ConnectConfig, Error, HopConfig, KnownHosts, Proxy, ProxyAuth, ProxyKind,
    ProxyServer, connect,
};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use zeroize::Zeroizing;

const FIXTURE: &str = env!("CARGO_BIN_EXE_jettyterm-proxy-fixture");

type Events = Arc<Mutex<Vec<String>>>;

/// A loopback proxy fixture. Every domain name it is asked for resolves to 127.0.0.1 inside the proxy, so a
/// successful connection to a name that exists nowhere proves the client sent ATYP=DOMAIN and did no local lookup.
struct FixtureProxy {
    port: u16,
    events: Events,
}

impl FixtureProxy {
    async fn start(kind: ProxyKind, creds: Option<(&'static str, &'static str)>) -> FixtureProxy {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let events: Events = Arc::default();
        let ev = events.clone();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let ev = ev.clone();
                tokio::spawn(async move {
                    let r = match kind {
                        ProxyKind::Socks5 => socks5(s, creds, &ev).await,
                        ProxyKind::Http => http(s, creds, &ev).await,
                    };
                    if let Err(e) = r {
                        ev.lock().unwrap().push(format!("error:{e}"));
                    }
                });
            }
        });
        FixtureProxy { port, events }
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

async fn pipe(mut a: TcpStream, port: u16) -> std::io::Result<()> {
    let mut b = TcpStream::connect(("127.0.0.1", port)).await?;
    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
    Ok(())
}

async fn socks5(mut s: TcpStream, creds: Option<(&str, &str)>, ev: &Events) -> std::io::Result<()> {
    let mut g = [0u8; 2];
    s.read_exact(&mut g).await?;
    let mut methods = vec![0u8; g[1] as usize];
    s.read_exact(&mut methods).await?;
    if let Some((user, pass)) = creds {
        if !methods.contains(&2) {
            s.write_all(&[5, 0xFF]).await?;
            return Ok(());
        }
        s.write_all(&[5, 2]).await?;
        let mut h = [0u8; 2];
        s.read_exact(&mut h).await?;
        let mut u = vec![0u8; h[1] as usize];
        s.read_exact(&mut u).await?;
        let mut pl = [0u8; 1];
        s.read_exact(&mut pl).await?;
        let mut p = vec![0u8; pl[0] as usize];
        s.read_exact(&mut p).await?;
        let ok = u == user.as_bytes() && p == pass.as_bytes();
        ev.lock()
            .unwrap()
            .push(format!("auth:{}", if ok { "ok" } else { "bad" }));
        s.write_all(&[1, if ok { 0 } else { 1 }]).await?;
        if !ok {
            return Ok(());
        }
    } else {
        s.write_all(&[5, 0]).await?;
    }
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    let target = match head[3] {
        1 => {
            let mut a = [0u8; 4];
            s.read_exact(&mut a).await?;
            format!("ipv4:{}", std::net::Ipv4Addr::from(a))
        }
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).await?;
            let mut n = vec![0u8; l[0] as usize];
            s.read_exact(&mut n).await?;
            format!("domain:{}", String::from_utf8_lossy(&n))
        }
        t => format!("atyp:{t}"),
    };
    let mut p = [0u8; 2];
    s.read_exact(&mut p).await?;
    let port = u16::from_be_bytes(p);
    ev.lock().unwrap().push(format!("connect:{target}:{port}"));
    s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    pipe(s, port).await
}

async fn http(mut s: TcpStream, creds: Option<(&str, &str)>, ev: &Events) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).await?;
        head.push(b[0]);
    }
    let text = String::from_utf8_lossy(&head).to_string();
    let line = text.lines().next().unwrap_or("").to_string();
    let authority = line
        .strip_prefix("CONNECT ")
        .and_then(|r| r.strip_suffix(" HTTP/1.1"))
        .unwrap_or("")
        .to_string();
    if let Some((u, p)) = creds {
        use data_encoding::BASE64;
        let want = format!(
            "Proxy-Authorization: Basic {}",
            BASE64.encode(format!("{u}:{p}").as_bytes())
        );
        let ok = text.lines().any(|l| l == want);
        ev.lock()
            .unwrap()
            .push(format!("auth:{}", if ok { "ok" } else { "bad" }));
        if !ok {
            s.write_all(
                b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic\r\n\r\n",
            )
            .await?;
            return Ok(());
        }
    }
    ev.lock().unwrap().push(format!("connect:{authority}"));
    let port: u16 = authority
        .rsplit(':')
        .next()
        .unwrap_or("0")
        .parse()
        .unwrap_or(0);
    s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .await?;
    pipe(s, port).await
}

fn tmp() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    (d, kh)
}

fn trust(kh: &Path, name: &str, server: &TestServer) {
    KnownHosts::add(kh, name, server.port(), &server.host_key, false).unwrap();
}

fn pw_server(seed: u8, pw: &str) -> TestServer {
    TestServer::start(
        seed,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(pw.into()),
            ..Default::default()
        },
    )
}

fn config(target: HopConfig, kh: &Path, proxy: Proxy) -> ConnectConfig {
    let mut c = ConnectConfig::new(target, vec![kh.to_path_buf()]);
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    c.proxy = Some(proxy);
    c
}

fn server(kind: ProxyKind, port: u16, auth: Option<ProxyAuth>) -> Proxy {
    Proxy::Server(ProxyServer {
        kind,
        host: "127.0.0.1".into(),
        port,
        auth,
    })
}

fn fixed(user: &str, pw: &str) -> Option<ProxyAuth> {
    Some(ProxyAuth::fixed(user, Zeroizing::new(pw.to_string())))
}

#[tokio::test]
async fn socks5_no_auth_sends_the_name_and_carries_ssh() {
    let target = pw_server(30, "pw");
    let proxy = FixtureProxy::start(ProxyKind::Socks5, None).await;
    let (_d, kh) = tmp();
    // A name only the proxy can resolve: the client must not look it up.
    trust(&kh, "ssh-target.invalid", &target);
    let c = config(
        HopConfig::new("ssh-target.invalid", target.port(), "tester"),
        &kh,
        server(ProxyKind::Socks5, proxy.port, None),
    );
    let broker = ScriptBroker::new(vec![password("pw")]);
    let conn = connect(c, broker).await.expect("connect through SOCKS5");
    let out = conn.exec_output(&["hostname"], 1 << 16).await.unwrap();
    assert_eq!(out.stdout, b"ran: hostname\n");
    assert_eq!(
        proxy.events(),
        vec![format!(
            "connect:domain:ssh-target.invalid:{}",
            target.port()
        )]
    );
}

#[tokio::test]
async fn socks5_user_pass_in_front_of_a_jump_chain() {
    let target = pw_server(31, "target-pw");
    let jump = pw_server(32, "jump-pw");
    let proxy = FixtureProxy::start(ProxyKind::Socks5, Some(("ana", "proxy-pw"))).await;
    let (_d, kh) = tmp();
    trust(&kh, "127.0.0.1", &jump);
    trust(&kh, "127.0.0.1", &target);
    let mut c = config(
        HopConfig::new("127.0.0.1", target.port(), "inner"),
        &kh,
        server(ProxyKind::Socks5, proxy.port, fixed("ana", "proxy-pw")),
    )
    .with_jump(HopConfig::new("127.0.0.1", jump.port(), "outer"));
    let broker = ScriptBroker::new(vec![password("jump-pw"), password("target-pw")]);
    let conn = connect(c.clone(), broker)
        .await
        .expect("proxy → jump → target");
    assert_eq!(conn.hops().len(), 2);
    let out = conn.exec_output(&["id"], 1 << 16).await.unwrap();
    assert_eq!(out.stdout, b"ran: id\n");
    // The proxy carried only the first hop; the target was reached through the jump host.
    assert_eq!(
        proxy.events(),
        vec![
            "auth:ok".to_string(),
            format!("connect:ipv4:127.0.0.1:{}", jump.port())
        ]
    );
    assert_eq!(
        jump.count(&format!("direct-tcpip:127.0.0.1:{}", target.port())),
        1
    );
    drop(conn);

    // A wrong proxy password: a proxy error naming the first hop, and no SSH server saw a connection.
    let before = jump.count("auth:");
    let rejected = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let r2 = rejected.clone();
    let auth =
        ProxyAuth::fixed("ana", Zeroizing::new("nope".to_string())).with_on_rejected(move || {
            r2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
    c.proxy = Some(server(ProxyKind::Socks5, proxy.port, Some(auth)));
    let err = connect(c, ScriptBroker::new(vec![])).await.unwrap_err();
    assert_eq!(
        rejected.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a refused proxy password is reported so it is marked rejected (R1 B6)"
    );
    match &err {
        Error::Proxy { hop, message, .. } => {
            assert_eq!(hop.index, 0);
            assert!(
                message.contains("rejected the user name or password"),
                "{message}"
            );
            assert!(!message.contains("nope"), "no secret in errors");
        }
        e => panic!("expected a proxy error, got {e}"),
    }
    assert_eq!(err.category(), "network");
    assert_eq!(jump.count("auth:"), before);
}

#[tokio::test]
async fn http_connect_without_and_with_basic_auth() {
    let target = pw_server(33, "pw");
    let (_d, kh) = tmp();
    trust(&kh, "127.0.0.1", &target);
    let hop = || HopConfig::new("127.0.0.1", target.port(), "tester");

    let open = FixtureProxy::start(ProxyKind::Http, None).await;
    let conn = connect(
        config(hop(), &kh, server(ProxyKind::Http, open.port, None)),
        ScriptBroker::new(vec![password("pw")]),
    )
    .await
    .expect("HTTP CONNECT, no auth");
    assert_eq!(
        conn.exec_output(&["w"], 1 << 16).await.unwrap().stdout,
        b"ran: w\n"
    );
    assert_eq!(
        open.events(),
        vec![format!("connect:127.0.0.1:{}", target.port())]
    );
    drop(conn);

    let basic = FixtureProxy::start(ProxyKind::Http, Some(("ops", "s3cret"))).await;
    let conn = connect(
        config(
            hop(),
            &kh,
            server(ProxyKind::Http, basic.port, fixed("ops", "s3cret")),
        ),
        ScriptBroker::new(vec![password("pw")]),
    )
    .await
    .expect("HTTP CONNECT, Basic");
    assert_eq!(
        conn.exec_output(&["w"], 1 << 16).await.unwrap().stdout,
        b"ran: w\n"
    );
    drop(conn);

    // No credentials for a proxy that wants them: a clear 407 message.
    let err = connect(
        config(hop(), &kh, server(ProxyKind::Http, basic.port, None)),
        ScriptBroker::new(vec![]),
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("requires a user name and password"),
        "{err}"
    );
}

#[tokio::test]
async fn http_proxy_in_front_of_a_jump_chain() {
    let target = pw_server(34, "t");
    let jump = pw_server(35, "j");
    let proxy = FixtureProxy::start(ProxyKind::Http, Some(("u", "p"))).await;
    let (_d, kh) = tmp();
    trust(&kh, "127.0.0.1", &jump);
    trust(&kh, "127.0.0.1", &target);
    let c = config(
        HopConfig::new("127.0.0.1", target.port(), "inner"),
        &kh,
        server(ProxyKind::Http, proxy.port, fixed("u", "p")),
    )
    .with_jump(HopConfig::new("127.0.0.1", jump.port(), "outer"));
    let conn = connect(c, ScriptBroker::new(vec![password("j"), password("t")]))
        .await
        .expect("http proxy → jump → target");
    assert_eq!(
        conn.exec_output(&["x"], 1 << 16).await.unwrap().stdout,
        b"ran: x\n"
    );
    assert_eq!(
        proxy.events(),
        vec![
            "auth:ok".to_string(),
            format!("connect:127.0.0.1:{}", jump.port())
        ]
    );
}

fn read_record(path: &Path) -> (u32, Vec<String>) {
    let text = std::fs::read_to_string(path).expect("the fixture wrote its record");
    let (pid, args) = text.split_once('\n').unwrap();
    (
        pid.parse().unwrap(),
        args.split('\0').map(str::to_string).collect(),
    )
}

/// True while `pid` is a live (non-zombie) process.
fn alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
    } else {
        let out = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
        !stat.is_empty() && !stat.starts_with('Z')
    }
}

async fn gone_within(pid: u32, limit: Duration) -> bool {
    let end = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < end {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    !alive(pid)
}

#[tokio::test]
async fn proxy_command_gets_literal_argv_and_dies_with_the_session() {
    let target = pw_server(36, "pw");
    let (d, kh) = tmp();
    trust(&kh, "127.0.0.1", &target);
    let record = d.path().join("record");
    let canary = d.path().join("pwned");
    let hostile = [
        "two words".to_string(),
        format!("; touch {}", canary.display()),
        format!("$(touch {})", canary.display()),
        format!("`touch {}`", canary.display()),
        "'quoted' \"double\" \\back".to_string(),
        "%r@%h:%p 100%%".to_string(),
    ];
    // AWS-SSM style: a program whose stdio is the SSH stream, with %h/%p filled in by the engine.
    let mut argv = vec![
        FIXTURE.to_string(),
        "relay".into(),
        "%h".into(),
        "%p".into(),
        "--record".into(),
        record.display().to_string(),
        "--linger".into(),
    ];
    argv.extend(hostile.iter().cloned());
    let c = config(
        HopConfig::new("127.0.0.1", target.port(), "tester"),
        &kh,
        Proxy::Command(argv),
    );
    let conn = connect(c, ScriptBroker::new(vec![password("pw")]))
        .await
        .expect("connect through ProxyCommand");
    assert_eq!(
        conn.exec_output(&["uptime"], 1 << 16).await.unwrap().stdout,
        b"ran: uptime\n"
    );

    let (pid, args) = read_record(&record);
    let port = target.port().to_string();
    let mut want = vec![
        "127.0.0.1".to_string(),
        port.clone(),
        "--record".into(),
        record.display().to_string(),
        "--linger".into(),
    ];
    want.extend(hostile[..5].iter().cloned());
    want.push(format!("tester@127.0.0.1:{port} 100%"));
    assert_eq!(
        args, want,
        "every argument arrives literally, as one element (REG-033)"
    );
    assert!(!canary.exists(), "nothing was run by a shell");
    assert!(alive(pid));

    // Closing the session ends the child even though it ignores EOF (REG-057).
    drop(conn);
    assert!(
        gone_within(pid, Duration::from_secs(5)).await,
        "ProxyCommand child {pid} still running"
    );
}

#[tokio::test]
async fn proxy_command_that_fails_is_a_proxy_error_and_leaves_no_child() {
    let (_d, kh) = tmp();
    let c = config(
        HopConfig::new("127.0.0.1", 9, "tester"),
        &kh,
        Proxy::Command(vec![
            "/nonexistent/jettyterm-no-such-proxy".into(),
            "%h".into(),
        ]),
    );
    let err = connect(c, ScriptBroker::new(vec![])).await.unwrap_err();
    assert!(matches!(err, Error::Proxy { .. }), "{err}");

    // Refused before anything runs: an option-looking program, an unknown token.
    for argv in [
        vec!["-oProxyCommand=x".to_string()],
        vec!["nc".into(), "%z".into()],
    ] {
        let c = config(
            HopConfig::new("127.0.0.1", 9, "t"),
            &kh,
            Proxy::Command(argv),
        );
        let err = connect(c, ScriptBroker::new(vec![])).await.unwrap_err();
        assert!(matches!(err, Error::Config(_)), "{err}");
    }
}

/// A TCP echo target.
async fn echo() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    port
}

/// The system-OpenSSH helper (`myxterm --proxy-connect`, same code): bytes go both ways through each proxy kind, and
/// the helper exits when ssh closes its stdin.
#[tokio::test]
async fn stdio_helper_tunnels_both_ways_and_exits_on_eof() {
    let target = echo().await;
    for kind in [ProxyKind::Socks5, ProxyKind::Http] {
        let proxy = FixtureProxy::start(kind, None).await;
        let mut child = tokio::process::Command::new(FIXTURE)
            .args([
                "connect",
                kind.name(),
                "127.0.0.1",
                &proxy.port.to_string(),
                "127.0.0.1",
                &target.to_string(),
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let payload: Vec<u8> = (0..=255u8).cycle().take(200_000).collect();
        let p2 = payload.clone();
        let writer = tokio::spawn(async move {
            stdin.write_all(&p2).await.unwrap();
            drop(stdin);
        });
        let mut got = vec![0u8; payload.len()];
        tokio::time::timeout(Duration::from_secs(10), stdout.read_exact(&mut got))
            .await
            .expect("echo in time")
            .unwrap();
        assert_eq!(got, payload, "{kind:?}: bytes carried both ways unchanged");
        writer.await.unwrap();
        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .expect("helper exits after stdin EOF")
            .unwrap();
        assert!(status.success(), "{kind:?}: {status:?}");
    }

    // Hostile arguments are refused before any connection.
    for bad in [
        ["socks5", "127.0.0.1", "1080", "$(id)", "22"],
        ["socks5", "-oX", "1080", "h", "22"],
        ["ftp", "127.0.0.1", "1080", "h", "22"],
        ["http", "127.0.0.1", "0", "h", "22"],
    ] {
        let out = tokio::process::Command::new(FIXTURE)
            .arg("connect")
            .args(bad)
            .output()
            .await
            .unwrap();
        assert!(!out.status.success(), "{bad:?}");
    }
}

/// System OpenSSH interop: `ssh -o ProxyCommand=<helper> connect ... %h %p` (the string the desktop app builds, with
/// the fixture standing in for the MyXterm binary: same `stdio_main`) reaches the in-process server through each proxy
/// kind, via OpenSSH's own `$SHELL -c exec`. Skipped where no `ssh` client is installed.
#[cfg(unix)]
#[tokio::test]
async fn system_openssh_uses_the_proxy_connect_helper() {
    use std::os::unix::fs::PermissionsExt;
    let ssh = [
        "/usr/bin/ssh",
        "/opt/homebrew/bin/ssh",
        "/usr/local/bin/ssh",
    ]
    .into_iter()
    .find(|p| Path::new(p).exists());
    let Some(ssh) = ssh else {
        eprintln!("no ssh client: skipped");
        return;
    };
    let key = ed25519(40);
    let target = TestServer::start(
        41,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    trust(&kh, "127.0.0.1", &target);
    let key_path = write_key(d.path(), "id", &key);
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    for kind in [ProxyKind::Socks5, ProxyKind::Http] {
        let proxy = FixtureProxy::start(kind, None).await;
        let pc = format!(
            "'{FIXTURE}' connect {} 127.0.0.1 {} %h %p",
            kind.name(),
            proxy.port
        );
        let out = tokio::process::Command::new(ssh)
            .args(["-F", "/dev/null", "-o", "BatchMode=yes"])
            .args(["-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none"])
            .args(["-o", "StrictHostKeyChecking=yes"])
            .arg("-o")
            .arg(format!("UserKnownHostsFile={}", kh.display()))
            .arg("-o")
            .arg(format!("ProxyCommand={pc}"))
            .arg("-i")
            .arg(&key_path)
            .args(["-p", &target.port().to_string(), "-l", "tester"])
            .args(["--", "127.0.0.1", "hostname"])
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        // The canned exec writes "err" to stderr and exits 7; anything else is an ssh/proxy failure (255).
        assert_eq!(
            out.status.code(),
            Some(7),
            "{kind:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, b"ran: hostname\n", "{kind:?}");
        let port = target.port().to_string();
        assert!(
            proxy.events().iter().any(|e| e.ends_with(&port)),
            "{:?}",
            proxy.events()
        );
    }
}

/// The system engine's user ProxyCommand (R1 B5): `<helper> exec <hex argv> %h %p`, run the way OpenSSH runs it
/// (`$SHELL -c "exec ..."`) under every shell on this machine, csh and tcsh included. Words with `!`, `!!`, `!#:n`,
/// backticks, `$(...)`, quotes and backslashes reach the program literally, `%r` is MyXterm's own user name (with a
/// backslash), and nothing else runs.
#[cfg(unix)]
#[tokio::test]
async fn proxy_exec_argv_survives_every_shell() {
    use jettyterm_ssh::proxy::{encode_argv, fill_user};
    let target = echo().await;
    let d = tempfile::tempdir().unwrap();
    let canary = d.path().join("pwned");
    let c = canary.display().to_string();
    let record = d.path().join("record");
    let hostile = [
        format!("`touch {c}`"),
        "x!#:1y".to_string(),
        format!("$(touch {c})"),
        "a!b".to_string(),
        "!!".to_string(),
        format!("' ; touch {c}; '"),
        "\"dq\" & | > < * ? # ~ \\back".to_string(),
        "100%% %r".to_string(),
    ];
    let mut argv = vec![
        FIXTURE.to_string(),
        "relay".into(),
        "%h".into(),
        "%p".into(),
        "--record".into(),
        record.display().to_string(),
    ];
    argv.extend(hostile.iter().cloned());
    let argv = fill_user(&argv, r"CORP\ops").unwrap();
    let pc = format!("'{FIXTURE}' exec {} %h %p", encode_argv(&argv).unwrap());
    // Only hex, the quoted helper and OpenSSH's own tokens reach the shell.
    let words: Vec<&str> = pc.split_once("' ").unwrap().1.split(' ').collect();
    assert!(
        words
            .iter()
            .all(|w| w.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '%')),
        "{words:?}"
    );
    let cmd = pc
        .replace("%h", "127.0.0.1")
        .replace("%p", &target.to_string());
    let mut want = vec![
        "127.0.0.1".to_string(),
        target.to_string(),
        "--record".into(),
        record.display().to_string(),
    ];
    want.extend(hostile[..7].iter().cloned());
    want.push(r"100% CORP\ops".into());
    let mut ran = 0;
    for shell in [
        "/bin/sh",
        "/bin/bash",
        "/bin/zsh",
        "/bin/dash",
        "/bin/ksh",
        "/bin/csh",
        "/bin/tcsh",
    ] {
        if !Path::new(shell).exists() {
            continue;
        }
        ran += 1;
        let _ = std::fs::remove_file(&record);
        let mut child = tokio::process::Command::new(shell)
            .arg("-c")
            .arg(format!("exec {cmd}"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        stdin.write_all(b"ping").await.unwrap();
        let mut got = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(10), stdout.read_exact(&mut got))
            .await
            .unwrap_or_else(|_| panic!("{shell}: no echo"))
            .unwrap_or_else(|e| panic!("{shell}: {e}"));
        assert_eq!(&got, b"ping", "{shell}");
        drop(stdin);
        let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        let (_, args) = read_record(&record);
        assert_eq!(args, want, "{shell}: arguments arrive literally");
        assert!(!canary.exists(), "{shell} ran an injected command");
    }
    assert!(ran > 0);
}

/// The helper refuses a tampered or option-looking argv and hostile %h/%p values.
#[test]
fn proxy_exec_refuses_bad_input() {
    use jettyterm_ssh::proxy::{encode_argv, exec_argv};
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let hex = encode_argv(&s(&["nc", "%h", "%p"])).unwrap();
    assert_eq!(
        exec_argv(&s(&[&hex, "db.example", "22"])).unwrap(),
        s(&["nc", "db.example", "22"])
    );
    let opt = data_encoding::HEXLOWER.encode(b"-oProxyCommand=x");
    let nl = data_encoding::HEXLOWER.encode(b"nc\0a\nb");
    let r = data_encoding::HEXLOWER.encode(b"nc\0%r");
    for bad in [
        s(&[&opt, "h", "22"]),
        s(&[&nl, "h", "22"]),
        s(&[&r, "h", "22"]),
        s(&["zz", "h", "22"]),
        s(&[&hex, "$(id)", "22"]),
        s(&[&hex, "-oX", "22"]),
        s(&[&hex, "h", "0"]),
        s(&[&hex, "h"]),
    ] {
        assert!(exec_argv(&bad).is_err(), "{bad:?}");
    }
}

/// Real OpenSSH with the `--proxy-exec` form: the AWS-SSM-style relay connects to the in-process server.
#[cfg(unix)]
#[tokio::test]
async fn system_openssh_runs_a_proxy_command_through_proxy_exec() {
    use jettyterm_ssh::proxy::encode_argv;
    use std::os::unix::fs::PermissionsExt;
    let Some(ssh) = [
        "/usr/bin/ssh",
        "/opt/homebrew/bin/ssh",
        "/usr/local/bin/ssh",
    ]
    .into_iter()
    .find(|p| Path::new(p).exists()) else {
        eprintln!("no ssh client: skipped");
        return;
    };
    let key = ed25519(42);
    let target = TestServer::start(
        43,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    trust(&kh, "127.0.0.1", &target);
    let key_path = write_key(d.path(), "id", &key);
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let argv: Vec<String> = [FIXTURE, "relay", "%h", "%p", "a!b `x`"]
        .map(String::from)
        .to_vec();
    let pc = format!("'{FIXTURE}' exec {} %h %p", encode_argv(&argv).unwrap());
    let out = tokio::process::Command::new(ssh)
        .args(["-F", "/dev/null", "-o", "BatchMode=yes"])
        .args(["-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none"])
        .args(["-o", "StrictHostKeyChecking=yes"])
        .arg("-o")
        .arg(format!("UserKnownHostsFile={}", kh.display()))
        .arg("-o")
        .arg(format!("ProxyCommand={pc}"))
        .arg("-i")
        .arg(&key_path)
        .args(["-p", &target.port().to_string(), "-l", "tester"])
        .args(["--", "127.0.0.1", "hostname"])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(7),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"ran: hostname\n");
}
