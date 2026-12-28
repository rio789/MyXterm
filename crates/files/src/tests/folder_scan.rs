use super::*;
use std::{fs, sync::mpsc as sync_mpsc};

const WAIT: Duration = Duration::from_secs(10);
const BIG: u64 = 16 * 1024 * 1024 + 1;

fn options(rules: &str) -> FolderScanOptions {
    FolderScanOptions::new(rules).unwrap()
}

fn result(job: &FolderScanJob) -> FolderSnapshot {
    job.recv_timeout(WAIT)
        .expect("folder scan result")
        .expect("successful inventory")
}

fn row(path: &str, kind: FolderDifferenceKind) -> FolderDifference {
    FolderDifference {
        path: path.into(),
        kind,
        regular_file_pair: kind == FolderDifferenceKind::Content,
        missing_file_target: None,
        deletable: match kind {
            FolderDifferenceKind::Content => [true, true],
            FolderDifferenceKind::LeftOnly => [true, false],
            FolderDifferenceKind::RightOnly => [false, true],
            _ => [false; 2],
        },
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!("jt-folder-{:x}", u64::from_ne_bytes(nonce)));
        fs::create_dir(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }

    fn sides(&self) -> (PathBuf, PathBuf) {
        let left = self.0.join("left");
        let right = self.0.join("right");
        populate(&left, &right);
        (left, right)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn populate(left: &Path, right: &Path) {
    for side in [left, right] {
        for dir in ["nested", "empty", "ignored", "nested/deep"] {
            fs::create_dir_all(side.join(dir)).unwrap();
        }
        fs::write(side.join("same"), b"\xff\0\r\n").unwrap();
        fs::write(side.join("zero"), b"").unwrap();
        fs::write(side.join("nested/debug.log"), b"skip").unwrap();
    }
    fs::write(left.join("nested/deep/cache"), b"skip me").unwrap();
    fs::write(right.join("ignored/never-listed"), b"skip me").unwrap();
    fs::write(left.join("left"), b"only left").unwrap();
    fs::write(right.join("right"), b"only right").unwrap();
    fs::write(left.join("nested/file"), b"1234").unwrap();
    fs::write(right.join("nested/file"), b"4321").unwrap();
    fs::write(left.join("行"), b"\r\n").unwrap();
    fs::write(right.join("行"), b"\n").unwrap();
    fs::create_dir(left.join("type")).unwrap();
    fs::write(right.join("type"), b"new type").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("nested", left.join("same-link")).unwrap();
        symlink("nested", right.join("same-link")).unwrap();
        symlink("missing", left.join("changed-link")).unwrap();
        symlink("elsewhere", right.join("changed-link")).unwrap();
        symlink("nested", left.join("type-link")).unwrap();
        fs::create_dir(right.join("type-link")).unwrap();
    }
}

fn rules() -> FolderScanOptions {
    options("*.log, ignored\n nested/**/cache")
}

fn assert_complete(diff: FolderComparison) {
    use FolderDifferenceKind::*;
    let expected = vec![
        #[cfg(unix)]
        FolderDifference {
            regular_file_pair: false,
            deletable: [false; 2],
            ..row("changed-link", Content)
        },
        FolderDifference {
            missing_file_target: Some(1),
            ..row("left", LeftOnly)
        },
        row("nested/file", Content),
        FolderDifference {
            missing_file_target: Some(0),
            ..row("right", RightOnly)
        },
        row("type", Type),
        #[cfg(unix)]
        row("type-link", Type),
        row("行", Content),
    ];
    assert_eq!(diff.rows, expected);
    assert!(!diff.incomplete);
}

#[test]
fn missing_file_copy_requires_a_verified_file_and_an_existing_destination_parent() {
    let fixture = Fixture::new();
    let left = fixture.0.join("left");
    let right = fixture.0.join("right");
    fs::create_dir_all(left.join("shared")).unwrap();
    fs::create_dir_all(right.join("shared")).unwrap();
    fs::create_dir(left.join("one-side")).unwrap();
    fs::write(left.join("shared/eligible"), b"ok").unwrap();
    fs::write(left.join("one-side/nested"), b"missing parent").unwrap();
    fs::File::create(left.join("large"))
        .unwrap()
        .set_len(BIG)
        .unwrap();
    let diff = compare_folders(
        result(&scan_local_folder(left, options(""))),
        result(&scan_local_folder(right, options(""))),
    );
    assert_eq!(
        diff.rows
            .iter()
            .filter_map(|row| row
                .missing_file_target
                .map(|side| (row.path.as_str(), side)))
            .collect::<Vec<_>>(),
        [("shared/eligible", 1)]
    );
    assert_eq!(
        diff.rows
            .iter()
            .filter(|row| row.deletable[0])
            .map(|row| row.path.as_str())
            .collect::<Vec<_>>(),
        ["one-side/nested", "shared/eligible"]
    );
    assert!(diff.rows.iter().all(|row| !row.deletable[1]));
}

#[test]
fn folder_scan_local_classifies_bytes_types_and_ignore_globs() {
    let fixture = Fixture::new();
    let (left, right) = fixture.sides();
    assert_complete(compare_folders(
        result(&scan_local_folder(left, rules())),
        result(&scan_local_folder(right, rules())),
    ));
}

#[test]
fn folder_scan_ignore_rules_bound_and_anchor_patterns() {
    for bad in [
        "/root",
        "foo/../bar",
        "dir/",
        "a\\b",
        &"*".repeat(257),
        &"a,".repeat(33),
        &" ".repeat(4097),
    ] {
        assert!(FolderScanOptions::new(bad).is_err(), "{bad:?}");
    }
    let fixture = Fixture::new();
    let (left, right) = fixture.sides();
    for side in [&left, &right] {
        fs::write(
            side.join("nested/cache"),
            b"matches zero globstar components",
        )
        .unwrap();
    }
    fs::write(left.join("cache"), b"not inside nested").unwrap();
    fs::write(right.join("nested/a.log"), b"ignored basename").unwrap();
    let diff = compare_folders(
        result(&scan_local_folder(left, rules())),
        result(&scan_local_folder(
            right,
            options("nested/**/cache, ignored, *.log, *.log"),
        )),
    );
    assert!(!diff.incomplete);
    assert_eq!(
        diff.rows[0],
        FolderDifference {
            missing_file_target: Some(1),
            ..row("cache", FolderDifferenceKind::LeftOnly)
        }
    );
    assert!(
        !diff
            .rows
            .iter()
            .any(|r| r.path.starts_with("nested/") && r.path.ends_with("cache"))
    );
}

fn limits(left: &Path, right: &Path) {
    fs::create_dir_all(left).unwrap();
    fs::create_dir_all(right).unwrap();
    for root in [left, right] {
        fs::File::create(root.join("large"))
            .unwrap()
            .set_len(BIG)
            .unwrap();
    }
    fs::write(right.join("missing"), b"absence cannot be proven").unwrap();
    let mut path = left.to_path_buf();
    for _ in 0..17 {
        path.push("deep");
        fs::create_dir(&path).unwrap();
    }
}

#[test]
fn folder_scan_local_limits_keep_unverified_content_and_absence_visible() {
    use FolderDifferenceKind::*;
    let fixture = Fixture::new();
    let left = fixture.0.join("left");
    let right = fixture.0.join("right");
    limits(&left, &right);
    let diff = compare_folders(
        result(&scan_local_folder(left, options(""))),
        result(&scan_local_folder(right, options(""))),
    );
    assert!(diff.incomplete);
    assert!(diff.rows.contains(&row("large", Unverified)));
    assert!(diff.rows.contains(&row("missing", Unverified)));
    assert!(diff.rows.contains(&FolderDifference {
        deletable: [false; 2],
        ..row("deep", LeftOnly)
    }));
}

#[cfg(unix)]
#[test]
fn folder_scan_local_rejects_symlinks_as_root_or_ancestor() {
    let fixture = Fixture::new();
    let (left, _) = fixture.sides();
    let link = fixture.0.join("link");
    std::os::unix::fs::symlink(left, &link).unwrap();
    for root in [link.clone(), link.join("nested")] {
        assert!(
            scan_local_folder(root, rules())
                .recv_timeout(WAIT)
                .unwrap()
                .is_err()
        );
    }
}

#[test]
fn folder_scan_sftp_to_local_and_two_roots_on_the_same_connection() {
    let Some(h) = Harness::start("folder-scan-compare") else {
        return;
    };
    let (left, right) = (h.dir.join("remote/left"), h.dir.join("remote/right"));
    populate(&left, &right);
    let lhs = h.files.scan_folder(left.to_str().unwrap().into(), rules());
    let rhs = h.files.scan_folder(right.to_str().unwrap().into(), rules());
    assert_complete(compare_folders(result(&lhs), result(&rhs)));
    assert_complete(compare_folders(
        result(&scan_local_folder(left, rules())),
        result(&h.files.scan_folder(right.to_str().unwrap().into(), rules())),
    ));
}

#[test]
fn folder_scan_sftp_limit_keeps_content_and_absence_unverified() {
    use FolderDifferenceKind::*;
    let Some(h) = Harness::start("folder-scan-limit") else {
        return;
    };
    let (left, right) = (h.dir.join("remote/left"), h.dir.join("remote/right"));
    limits(&left, &right);
    let l = h
        .files
        .scan_folder(left.to_str().unwrap().into(), options(""));
    let r = h
        .files
        .scan_folder(right.to_str().unwrap().into(), options(""));
    let diff = compare_folders(result(&l), result(&r));
    assert!(diff.incomplete);
    assert!(diff.rows.contains(&row("missing", Unverified)));
    assert!(diff.rows.contains(&row("large", Unverified)));
    assert!(diff.rows.contains(&FolderDifference {
        deletable: [false; 2],
        ..row("deep", LeftOnly)
    }));
}

#[test]
fn folder_scan_entry_cap_counts_ignored_files_and_marks_absence_unverified() {
    let Some(h) = Harness::start("folder-scan-entry-cap") else {
        return;
    };
    for i in 0..8193 {
        fs::File::create(h.dir.join("remote").join(format!("{i}.tmp"))).unwrap();
    }
    fs::write(
        h.local().join("keep.txt"),
        b"only if the remote listing finished",
    )
    .unwrap();
    let diff = compare_folders(
        result(&scan_local_folder(h.local(), options("*.tmp"))),
        result(&h.files.scan_folder(h.remote(), options("*.tmp"))),
    );
    assert!(diff.incomplete);
    assert_eq!(
        diff.rows,
        [row("keep.txt", FolderDifferenceKind::Unverified)]
    );
}

#[cfg(unix)]
#[test]
fn folder_scan_sftp_rejects_symlinks_as_root_or_ancestor() {
    let Some(h) = Harness::start("folder-scan-symlink") else {
        return;
    };
    let target = h.dir.join("remote/target");
    fs::create_dir_all(target.join("sub")).unwrap();
    let link = h.dir.join("remote/link");
    std::os::unix::fs::symlink(target, &link).unwrap();
    for root in [link.clone(), link.join("sub")] {
        let job = h
            .files
            .scan_folder(root.to_str().unwrap().into(), options(""));
        assert!(job.recv_timeout(WAIT).unwrap().is_err());
    }
}

struct StalledChannels {
    server: PathBuf,
    opens: AtomicU64,
    started: sync_mpsc::Sender<u64>,
    stopped: sync_mpsc::Sender<u64>,
}

struct OnDrop(sync_mpsc::Sender<u64>, u64);
impl Drop for OnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(self.1);
    }
}

impl Channels for StalledChannels {
    fn is_ready(&self) -> bool {
        true
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async {
            let id = self.opens.fetch_add(1, Ordering::Relaxed);
            if matches!(id, 1 | 2) {
                let _guard = OnDrop(self.stopped.clone(), id);
                self.started.send(id).unwrap();
                return std::future::pending().await;
            }
            let stream = ChildIo::spawn(tokio::process::Command::new(&self.server))
                .map_err(OpenError::Failed)?;
            Ok(Box::new(stream) as Box<dyn SftpIo>)
        })
    }
    fn exec(
        &self,
        argv: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        assert_eq!(argv, ["hostname"], "folder scans must not use exec");
        Box::pin(async { Err("no shell".into()) })
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
}

#[test]
fn folder_scan_sftp_same_connection_runs_two_and_cancels_independently() {
    let Some(server) = sftp_server() else { return };
    let (started_tx, started) = sync_mpsc::channel();
    let (stopped_tx, stopped) = sync_mpsc::channel();
    let h = Harness::over(
        "folder-scan-concurrent",
        Transport::Channels(Arc::new(StalledChannels {
            server,
            opens: AtomicU64::new(0),
            started: started_tx,
            stopped: stopped_tx,
        })),
        Options::default(),
    );
    assert!(matches!(h.next(), Event::Ready { .. }));
    let first = h.files.scan_folder(h.remote(), options(""));
    assert_eq!(started.recv_timeout(WAIT).unwrap(), 1);
    let second = h.files.scan_folder(h.remote(), options(""));
    assert_eq!(
        started.recv_timeout(WAIT).unwrap(),
        2,
        "both jobs opened a subsystem"
    );
    first.cancel_handle().cancel();
    assert_eq!(stopped.recv_timeout(WAIT).unwrap(), 1);
    assert!(
        compare_folders(
            result(&first),
            result(&scan_local_folder(h.local(), options(""))),
        )
        .incomplete
    );
    assert!(stopped.try_recv().is_err());
    drop(second);
    assert_eq!(stopped.recv_timeout(WAIT).unwrap(), 2);
    let third = h.files.scan_folder(h.remote(), options(""));
    assert!(
        !compare_folders(
            result(&third),
            result(&scan_local_folder(h.local(), options(""))),
        )
        .incomplete
    );
}
