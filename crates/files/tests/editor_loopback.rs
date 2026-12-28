//! Real OpenSSH coverage for EDIT-001, EDIT-101 and EDIT-102 (macOS, no system SSH setup needed).
//! Run: cargo test --locked -p jettyterm-files --test editor_loopback -- --ignored --nocapture
#![cfg(target_os = "macos")]

use jettyterm_files::{
    EditorError, Event, Files, FolderDifference, FolderDifferenceKind, FolderScanOptions, Remote,
    TextSearchEvent, TextSearchQuery, compare_folders, scan_local_folder,
};
use std::fs::{self, File, FileTimes, Permissions};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);
const ORIGIN: &[u8] = b"value: original\r\n";
const CHANGED: &[u8] = b"value: modified\r\n";
const LOCAL: &[u8] = b"value: intended\r\n";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let mut random = [0; 8];
        getrandom::fill(&mut random).expect("fixture randomness");
        let path = Path::new("/tmp").join(format!("jt-ed-{:016x}", u64::from_ne_bytes(random)));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn checked(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn wait_for(mut ready: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        assert!(Instant::now() < deadline, "timeout waiting for {what}");
        thread::sleep(Duration::from_millis(25));
    }
}

fn event(rx: &mpsc::Receiver<Event>, expected: fn(&Event) -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        let ev = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("SFTP event");
        if expected(&ev) {
            return;
        }
        assert!(
            matches!(ev, Event::Waiting | Event::RemoteHost { .. }),
            "unexpected SFTP event: {ev:?}"
        );
    }
}

fn connect(remote: &Remote) -> (Files, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let files = Files::start(remote.clone(), move |ev| {
        let _ = tx.send(ev);
    });
    event(&rx, |ev| matches!(ev, Event::Ready { .. }));
    (files, rx)
}

#[test]
#[ignore = "starts isolated macOS OpenSSH processes on loopback"]
fn stale_save_after_reconnect_requires_reviewed_revision() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let user = checked(Command::new("/usr/bin/id").arg("-un"));
    let user = user.trim();
    assert!(
        user.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            && !user.is_empty()
            && user != "root",
        "run the fixture as an unprivileged macOS user with a simple login name"
    );
    for key in ["host", "client"] {
        checked(
            Command::new("/usr/bin/ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(dir.join(key)),
        );
    }
    let host_pub = fs::read_to_string(dir.join("host.pub")).unwrap();
    fs::write(dir.join("known"), format!("editor-loopback {host_pub}")).unwrap();
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = dir.join("sshd.conf");
    let base = dir.display();
    fs::write(
        &config,
        format!(
            "ListenAddress 127.0.0.1\nPort {port}\nHostKey {base}/host\n\
             AuthorizedKeysFile {base}/client.pub\nStrictModes no\nUsePAM no\n\
             AuthenticationMethods publickey\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
             AllowUsers {user}\nDisableForwarding yes\nPermitTTY no\nPermitUserRC no\n\
             ForceCommand internal-sftp\nSubsystem sftp internal-sftp\nPidFile {base}/pid\n"
        ),
    )
    .unwrap();
    checked(
        Command::new("/usr/sbin/sshd")
            .args(["-t", "-f"])
            .arg(&config),
    );
    let _server = Process(
        Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(config)
            .spawn()
            .unwrap(),
    );
    wait_for(|| dir.join("pid").is_file(), "sshd");
    let socket = dir.join("mux");
    let remote = Remote {
        options: vec![
            "-p".into(),
            port.to_string(),
            "-o".into(),
            format!("ControlPath={}", socket.display()),
            "-o".into(),
            format!("UserKnownHostsFile={base}/known"),
            "-oGlobalKnownHostsFile=/dev/null".into(),
            "-oHostKeyAlias=editor-loopback".into(),
            "-oStrictHostKeyChecking=yes".into(),
            "-oIdentityAgent=none".into(),
            "-oIdentitiesOnly=yes".into(),
            "-oBatchMode=yes".into(),
            "-oConnectTimeout=5".into(),
            "-i".into(),
            format!("{base}/client"),
        ],
        destination: format!("{user}@127.0.0.1"),
        label: "editor-loopback".into(),
    };
    let ssh = || {
        let mut cmd = Command::new("/usr/bin/ssh");
        cmd.args(["-F", "none"]).args(&remote.options);
        cmd
    };
    let start_master = || {
        let master = Process(
            ssh()
                .args(["-MN", "--", &remote.destination])
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        );
        wait_for(|| socket.exists(), "OpenSSH control socket");
        master
    };
    let home = dir.join("files");
    fs::create_dir(&home).unwrap();
    let file = home.join("settings.yaml");
    fs::write(&file, ORIGIN).unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o640)).unwrap();
    let before = fs::metadata(&file).unwrap();
    let path = file.to_str().unwrap();
    let master = start_master();
    let (files, events) = connect(&remote);
    let initial = files
        .read_editor(path.into())
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    assert_eq!(initial.bytes, ORIGIN);

    // Do not give the search subprocess the fixture's keys, host-key settings, or port.
    // Its only route is the already authenticated master, and sshd permits only SFTP.
    let job = files.search_text(
        home.to_string_lossy().into_owned(),
        TextSearchQuery {
            text: "original".into(),
            regex: false,
            filename: "*.yaml".into(),
        },
    );
    let TextSearchEvent::Match(hit) = job.recv_timeout(WAIT).unwrap() else {
        panic!("expected a streamed OpenSSH search match");
    };
    assert_eq!((hit.name.as_str(), hit.line), ("settings.yaml", 1));
    assert_eq!(hit.preview, "value: original");
    let TextSearchEvent::Finished(Ok(search)) = job.recv_timeout(WAIT).unwrap() else {
        panic!("expected a successful OpenSSH search");
    };
    assert_eq!(search.matches, 1);
    assert!(!search.truncated);
    assert_eq!(fs::read(&file).unwrap(), ORIGIN);

    // System SSH uses the existing mux for both scans. Compare the same remote
    // root concurrently and compare a changed local copy with the remote root.
    let local = dir.join("local-compare");
    fs::create_dir(&local).unwrap();
    fs::write(local.join("settings.yaml"), CHANGED).unwrap();
    fs::write(local.join("ignored.tmp"), b"ignore").unwrap();
    let local = local.canonicalize().unwrap();
    let remote_root = home.canonicalize().unwrap().to_str().unwrap().to_owned();
    let opts = FolderScanOptions::new("*.tmp").unwrap();
    let first = files.scan_folder(remote_root.clone(), opts.clone());
    let second = files.scan_folder(remote_root.clone(), opts.clone());
    let identical = compare_folders(
        first.recv_timeout(WAIT).unwrap().unwrap(),
        second.recv_timeout(WAIT).unwrap().unwrap(),
    );
    assert!(!identical.incomplete && identical.rows.is_empty());
    let compared = compare_folders(
        scan_local_folder(local, opts.clone())
            .recv_timeout(WAIT)
            .unwrap()
            .unwrap(),
        files
            .scan_folder(remote_root.clone(), opts.clone())
            .recv_timeout(WAIT)
            .unwrap()
            .unwrap(),
    );
    assert!(!compared.incomplete);
    assert_eq!(
        compared.rows,
        [FolderDifference {
            path: "settings.yaml".into(),
            kind: FolderDifferenceKind::Content,
            regular_file_pair: true,
            missing_file_target: None,
            deletable: [true, true],
        }]
    );
    assert_eq!(fs::read(&file).unwrap(), ORIGIN);

    checked(ssh().args(["-O", "exit", "--", &remote.destination]));
    event(&events, |ev| matches!(ev, Event::Unavailable { .. }));
    drop(master);
    assert!(
        files
            .scan_folder(remote_root.clone(), opts)
            .recv_timeout(WAIT)
            .unwrap()
            .is_err()
    );
    let offline = files
        .save_editor(path.into(), LOCAL.to_vec(), initial.revision.clone())
        .recv_timeout(WAIT);
    assert!(matches!(
        offline,
        Err(mpsc::RecvTimeoutError::Disconnected) | Ok(Err(EditorError::Remote(_)))
    ));
    assert_eq!(fs::read(&file).unwrap(), ORIGIN);
    drop(files);

    // An independent writer changes the same inode, retaining size and mtime.
    assert_eq!(CHANGED.len(), ORIGIN.len());
    fs::write(&file, CHANGED).unwrap();
    File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_times(FileTimes::new().set_modified(before.modified().unwrap()))
        .unwrap();
    assert_eq!(
        fs::metadata(&file).unwrap().modified().unwrap(),
        before.modified().unwrap()
    );

    wait_for(|| !socket.exists(), "old OpenSSH control socket removal");
    let _master = start_master();
    let (files, _events) = connect(&remote);
    let stale = files
        .save_editor(path.into(), LOCAL.to_vec(), initial.revision)
        .recv_timeout(WAIT)
        .unwrap();
    assert_eq!(stale.err(), Some(EditorError::Conflict));
    assert_eq!(fs::read(&file).unwrap(), CHANGED);

    let reviewed = files
        .read_editor(path.into())
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    assert_eq!(reviewed.bytes, CHANGED);
    let saved = files
        .save_editor(path.into(), LOCAL.to_vec(), reviewed.revision)
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    assert_eq!(saved.bytes, LOCAL);
    assert_eq!(fs::read(&file).unwrap(), LOCAL);
    let after = fs::metadata(&file).unwrap();
    assert_ne!(
        before.ino(),
        after.ino(),
        "save should replace the original inode"
    );
    assert_eq!(after.mode(), before.mode());
    assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
    assert_eq!(
        fs::read_dir(&home).unwrap().count(),
        1,
        "no staging file left behind"
    );
    let compared_path = format!("{remote_root}/settings.yaml");
    let reviewed_copy = files
        .read_folder_copy(compared_path.clone())
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    assert_eq!(reviewed_copy.bytes, LOCAL);
    let copy = b"raw\0bytes\r\n";
    files
        .save_folder_copy(compared_path, copy.to_vec(), reviewed_copy.revision)
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(&file).unwrap(), copy);
    assert_eq!(fs::metadata(&file).unwrap().mode(), before.mode());
    assert_eq!(fs::read_dir(&home).unwrap().count(), 1);

    let new_path = format!("{remote_root}/new.bin");
    let created = files
        .create_folder_copy(new_path.clone(), copy.to_vec())
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    assert_eq!(created.bytes, copy);
    let new_file = home.join("new.bin");
    assert_eq!(fs::read(&new_file).unwrap(), copy);
    assert_eq!(fs::metadata(&new_file).unwrap().mode() & 0o777, 0o600);
    let downloaded = files
        .read_folder_copy(new_path.clone())
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    let downloaded_path = dir.join("downloaded.bin");
    fs::write(&downloaded_path, downloaded.bytes).unwrap();
    assert_eq!(fs::read(&downloaded_path).unwrap(), copy);
    let raced = home.join("raced.bin");
    let upload_after_review = copy.to_vec();
    fs::write(&raced, b"independent writer").unwrap();
    let conflict = files
        .create_folder_copy(format!("{remote_root}/raced.bin"), upload_after_review)
        .recv_timeout(WAIT)
        .unwrap();
    assert_eq!(conflict.err(), Some(EditorError::Conflict));
    assert_eq!(fs::read(&raced).unwrap(), b"independent writer");
    let conflict = files
        .create_folder_copy(new_path, b"overwrite attempt".to_vec())
        .recv_timeout(WAIT)
        .unwrap();
    assert_eq!(conflict.err(), Some(EditorError::Conflict));
    assert_eq!(fs::read(&new_file).unwrap(), copy);
    assert_eq!(fs::read_dir(&home).unwrap().count(), 3);
    let mut changed = copy.to_vec();
    changed[0] = b'R';
    fs::write(&new_file, &changed).unwrap();
    let stale_delete = files
        .delete_folder_file(format!("{remote_root}/new.bin"), created.revision)
        .recv_timeout(WAIT)
        .unwrap();
    assert_eq!(stale_delete.err(), Some(EditorError::Conflict));
    assert_eq!(fs::read(&new_file).unwrap(), changed);
    let new_path = format!("{remote_root}/new.bin");
    let reviewed = files
        .read_folder_copy(new_path.clone())
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    files
        .delete_folder_file(new_path, reviewed.revision)
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
    assert!(!new_file.exists());
    assert_eq!(fs::read(&file).unwrap(), copy);
    assert_eq!(fs::read(&raced).unwrap(), b"independent writer");
    assert_eq!(fs::read_dir(&home).unwrap().count(), 2);
    eprintln!(
        "verified offline save rejection, stale revision conflict, replacement, and exclusive creation"
    );
}
