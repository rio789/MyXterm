use super::*;
use jettyterm_ssh::{AgentSource, AuthMethods, Connection};
use jettyterm_sshterm::{EngineLink, Hop, Target, UiBroker};
use std::fs::{self, File, FileTimes, Permissions};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::{Child, Command, Stdio};

const TIMEOUT: Duration = Duration::from_secs(10);

struct Loopback {
    scratch: tempfile::TempDir,
    listener: TcpListener,
    target: Target,
}

struct Server {
    socket: TcpStream,
    child: Child,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn checked(cmd: &mut Command) -> String {
    let result = cmd.output().unwrap();
    assert!(
        result.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

impl Loopback {
    fn new() -> Self {
        let scratch = tempfile::Builder::new()
            .prefix("jt-gpui-ssh-")
            .tempdir_in("/tmp")
            .unwrap();
        let dir = scratch.path();
        fs::set_permissions(dir, Permissions::from_mode(0o700)).unwrap();
        let user = checked(Command::new("/usr/bin/id").arg("-un"));
        let user = user.trim();
        assert!(
            !user.is_empty()
                && user != "root"
                && user
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)),
            "run as an unprivileged macOS user with a simple login name"
        );
        for name in ["host", "client"] {
            checked(
                Command::new("/usr/bin/ssh-keygen")
                    .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                    .arg(dir.join(name)),
            );
        }

        // Keep the same bound endpoint through reconnect and hand each accepted socket to sshd.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let host_key = fs::read_to_string(dir.join("host.pub")).unwrap();
        let known = dir.join("known_hosts");
        fs::write(&known, format!("[127.0.0.1]:{port} {host_key}")).unwrap();

        let base = dir.display();
        fs::write(
            dir.join("sshd.conf"),
            format!(
                "ListenAddress 127.0.0.1\nPort {port}\nHostKey {base}/host\n\
                 AuthorizedKeysFile {base}/client.pub\nStrictModes no\nUsePAM no\n\
                 AuthenticationMethods publickey\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
                 AllowUsers {user}\nDisableForwarding yes\nPermitTTY no\nPermitUserRC no\n\
                 ForceCommand internal-sftp\nSubsystem sftp internal-sftp\n"
            ),
        )
        .unwrap();
        checked(
            Command::new("/usr/sbin/sshd")
                .args(["-t", "-f"])
                .arg(dir.join("sshd.conf")),
        );

        let mut hop = Hop::new("127.0.0.1", port, user);
        hop.identity_files.push(dir.join("client"));
        let mut target = Target::new(hop, vec![known]);
        target.agent = AgentSource::Disabled;
        target.auth_methods = AuthMethods {
            agent: false,
            key_files: true,
            password: false,
            keyboard_interactive: false,
        };
        target.timeout = Some(TIMEOUT);
        Self {
            scratch,
            listener,
            target,
        }
    }

    fn connect(&self) -> (Server, Arc<Connection>, EngineLink) {
        let rt = jettyterm_sshterm::runtime().unwrap();
        let (broker, _requests) = UiBroker::new(&self.target, None, None);
        let task = rt.spawn(jettyterm_ssh::connect(self.target.connect_config(), broker));
        let deadline = Instant::now() + TIMEOUT;
        let socket = loop {
            match self.listener.accept() {
                Ok((socket, address)) => {
                    assert!(address.ip().is_loopback());
                    break socket;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(!task.is_finished(), "built-in SSH failed before connecting");
                    assert!(
                        Instant::now() < deadline,
                        "timed out accepting built-in SSH"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("accepting built-in SSH: {e}"),
            }
        };
        let child = Command::new("/usr/sbin/sshd")
            .args(["-i", "-e", "-f"])
            .arg(self.scratch.path().join("sshd.conf"))
            .stdin(Stdio::from(OwnedFd::from(socket.try_clone().unwrap())))
            .stdout(Stdio::from(OwnedFd::from(socket.try_clone().unwrap())))
            .spawn()
            .unwrap();
        let server = Server { socket, child };
        let conn = Arc::new(rt.block_on(task).unwrap().expect("built-in SSH sign-in"));
        assert!(conn.server_id().unwrap().contains("OpenSSH"));
        let link = EngineLink::for_connection(&conn, rt.handle().clone());
        (server, conn, link)
    }
}

#[gpui::test]
#[ignore = "starts isolated macOS OpenSSH processes on loopback"]
fn builtin_ssh_cjk_conflict_after_transport_interrupt(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let fixture = Loopback::new();
    let dir = fixture.scratch.path().canonicalize().unwrap().join("files");
    fs::create_dir(&dir).unwrap();
    let name = "values.yaml";
    let path = dir.join(name);
    // Put the second change beyond the first viewport so navigation must scroll.
    let middle = "# shared\r\n".repeat(80);
    let original = format!("value: original\r\n{middle}tail: first\r\n");
    let remote = format!("value: modified\r\n{middle}tail: other\r\n");
    let local = format!("value: original中文配置\r\n{middle}tail: first\r\n");
    fs::write(&path, &original).unwrap();
    fs::set_permissions(&path, Permissions::from_mode(0o640)).unwrap();
    let before = fs::metadata(&path).unwrap();

    let (server, original_conn, link) = fixture.connect();
    let identity = link.deploy_target().unwrap();
    let ssh = SshTarget {
        host: fixture.target.hop.host.clone(),
        port: Some(fixture.target.hop.port),
        user: Some(fixture.target.hop.user.clone()),
        options: jettyterm_sessions::SshOptions {
            engine: jettyterm_sessions::Engine::Builtin,
            ..Default::default()
        },
        ..Default::default()
    };
    let (source, panel) = cx.update(|cx| {
        init(cx);
        crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
        let source = cx.new(|cx| FileConn::new(&ssh, Some(link), None, cx));
        let panel =
            cx.new(|cx| FilesPanel::new(source.clone(), &ssh, None, Default::default(), None, cx));
        (source, panel)
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        let editor = cx.new(|cx| {
            RemoteEditor::new(
                panel.clone(),
                dir.display().to_string(),
                name.into(),
                window,
                cx,
            )
        });
        Harness { editor }
    });
    let editor = view.read_with(cx, |h, _| h.editor.clone());
    let ready =
        |cx: &mut VisualTestContext| cx.read(|cx| panel.read(cx).editor_files(cx).is_some());
    wait(cx, ready);
    let search = cx.read(|cx| {
        panel.read(cx).editor_files(cx).unwrap().search_text(
            dir.display().to_string(),
            jettyterm_files::TextSearchQuery {
                text: "^tail: first$".into(),
                regex: true,
                filename: "*.yaml".into(),
            },
        )
    });
    let jettyterm_files::TextSearchEvent::Match(hit) = search
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
    else {
        panic!("expected remote search hit");
    };
    assert_eq!(
        (hit.dir, hit.name.as_str(), hit.line, hit.preview.as_str()),
        (dir.display().to_string(), name, 82, "tail: first")
    );
    assert!(matches!(
        search.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(jettyterm_files::TextSearchEvent::Finished(Ok(summary)))
            if summary.matches == 1 && !summary.truncated
    ));
    editor.update_in(cx, |e, window, cx| e.read(Read::Buffer, window, cx));
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert_eq!(
        editor.read_with(cx, |e, cx| e.buffer(cx).to_string()),
        original.replace("\r\n", "\n")
    );

    cx.simulate_resize(gpui::size(px(1024.), px(700.)));
    editor.update_in(cx, |e, window, cx| e.focus_handle(cx).focus(window, cx));
    cx.run_until_parked();
    // GPUI sends text through the focused input handler. There is no macOS IME candidate window.
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("value: original中文");
    assert_eq!(
        editor.read_with(cx, |e, cx| e.buffer(cx).to_string()),
        "value: original中文"
    );
    cx.simulate_keystrokes("unknown->配置 enter");
    cx.simulate_input(&format!("{}tail: first\n", middle.replace("\r\n", "\n")));
    let assert_local = |cx: &mut VisualTestContext| {
        assert_eq!(
            editor.read_with(cx, |e, cx| e.buffer(cx).to_string()),
            local.replace("\r\n", "\n")
        );
        assert!(editor.read_with(cx, |e, cx| e.dirty(cx)));
    };
    assert_local(cx);

    // Break the real TCP transport while retaining the FileConn and editor entities.
    drop(server);
    wait(cx, |cx| original_conn.is_closed() && !ready(cx));
    cx.simulate_keystrokes("cmd-s");
    assert!(editor.read_with(cx, |e, _| matches!(e.status, EditorStatus::Disconnected)));
    assert_local(cx);
    assert_eq!(fs::read(&path).unwrap(), original.as_bytes());

    // An independent writer keeps size and mtime unchanged.
    assert_eq!(original.len(), remote.len());
    fs::write(&path, &remote).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(before.modified().unwrap()))
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().modified().unwrap(),
        before.modified().unwrap()
    );

    let (_server, _new_conn, link) = fixture.connect();
    assert_eq!(link.deploy_target().unwrap(), identity);
    source.update(cx, |source, cx| source.rebind(link, cx));
    wait(cx, ready);
    assert_local(cx);
    cx.simulate_keystrokes("cmd-s");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert!(editor.read_with(cx, |e, _| e.conflict && e.reviewed.is_none()));
    assert_local(cx);
    assert_eq!(fs::read(&path).unwrap(), remote.as_bytes());

    let click = |cx: &mut VisualTestContext, id| {
        let bounds = cx.debug_bounds(id).expect(id);
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    };
    click(cx, "remote-review");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert!(cx.debug_bounds("remote-comparison").is_some());
    assert_eq!(
        editor.read_with(cx, |e, cx| e.review.read(cx).value().to_string()),
        remote.replace("\r\n", "\n")
    );
    let position = |cx: &mut VisualTestContext| {
        editor.read_with(cx, |e, _| e.comparison.as_ref().unwrap().test_position())
    };
    let scroll_y = |cx: &mut VisualTestContext| {
        editor.read_with(cx, |e, _| e.comparison.as_ref().unwrap().test_scroll_y())
    };
    assert_eq!(position(cx), (Some(0), 2));
    assert_eq!(scroll_y(cx), px(0.));
    click(cx, "remote-diff-previous");
    assert_eq!(position(cx), (Some(0), 2));
    click(cx, "remote-diff-next");
    assert_eq!(position(cx), (Some(1), 2));
    assert!(scroll_y(cx) < px(0.));
    click(cx, "remote-diff-next");
    assert_eq!(position(cx), (Some(1), 2));
    click(cx, "remote-diff-previous");
    assert_eq!(position(cx), (Some(0), 2));
    assert_eq!(scroll_y(cx), px(0.));
    for id in ["remote-conflict-reload", "remote-overwrite"] {
        click(cx, id);
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(cx.debug_bounds("remote-comparison").is_some());
        assert_local(cx);
        assert_eq!(fs::read(&path).unwrap(), remote.as_bytes());
    }
    click(cx, "remote-overwrite");
    cx.simulate_prompt_answer("Save");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert!(!editor.read_with(cx, |e, cx| e.conflict || e.dirty(cx)));
    assert_eq!(fs::read(&path).unwrap(), local.as_bytes());
    let after = fs::metadata(&path).unwrap();
    assert_eq!(after.mode(), before.mode());
    assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
    assert_ne!(after.ino(), before.ino());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

    eprintln!(
        "Verified GPUI CJK input and synthetic commit, Cmd+S conflict over built-in SSH after TCP interruption, \
         cancellation, and reviewed replacement with mode 0640 and ownership preserved."
    );
}
