//! Interoperability with the real lrzsz `sz` / `rz`, through real MyXterm sessions: the program runs on a PTY
//! (`Session::spawn`, the path local shells and system ssh take) or on pipes behind a stream session
//! (`Session::spawn_stream`, the path of the built-in SSH engine, telnet and serial).
//!
//! Skipped (with a note) when lrzsz isn't installed. The large cases (50 MiB, 200 files) run only with
//! `MYXTERM_LRZSZ_BIG=1` (Linux CI), to keep developer machines light.
#![cfg(unix)]

use jettyterm_terminal::{Command, Notice, Session, Size, Stream, StreamSpec};
use jettyterm_zmodem::{Offer, Outcome, Pane, Status, Summary, pane};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

fn find(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for n in names {
            let p = dir.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn tools() -> Option<(PathBuf, PathBuf)> {
    let t = find(&["sz", "lsz"]).zip(find(&["rz", "lrz"]));
    if t.is_none() {
        eprintln!("lrzsz not installed: skipped");
    }
    t
}

fn big() -> bool {
    std::env::var_os("MYXTERM_LRZSZ_BIG").is_some()
}

static SEQ: AtomicU64 = AtomicU64::new(0);

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "jettyterm-lrzsz-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn data(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

const SIZE: Size = Size {
    cols: 100,
    rows: 30,
    cell_width: 8,
    cell_height: 16,
};

enum Via {
    Pty,
    Pipes,
}

/// Starts `program args` in `cwd` as a session with the ZMODEM filter installed.
fn session(via: Via, program: &Path, args: &[String], cwd: &Path) -> (Session, Pane) {
    let (p, filter) = pane(|| {});
    let s = match via {
        Via::Pty => Session::spawn(
            &Command {
                program: Some(program.to_string_lossy().into_owned()),
                args: args.to_vec(),
                working_directory: Some(cwd.to_path_buf()),
                env: Vec::new(),
            },
            SIZE,
            |_: Notice| {},
        )
        .unwrap(),
        Via::Pipes => {
            let (program, args, cwd) = (program.to_path_buf(), args.to_vec(), cwd.to_path_buf());
            Session::spawn_stream(
                StreamSpec {
                    connecting: None,
                    connect: Box::new(move || {
                        let mut child = std::process::Command::new(program)
                            .args(args)
                            .current_dir(cwd)
                            .stdin(std::process::Stdio::piped())
                            .stdout(std::process::Stdio::piped())
                            .stderr(std::process::Stdio::null())
                            .spawn()?;
                        let reader = child.stdout.take().unwrap();
                        let writer = child.stdin.take().unwrap();
                        // The child is reaped by the OS when the test process ends.
                        std::mem::forget(child);
                        Ok(Stream {
                            reader: Box::new(reader),
                            writer: Box::new(writer),
                            control: Arc::new(jettyterm_terminal::NoControl),
                            banner: None,
                        })
                    }),
                },
                SIZE,
                |_: Notice| {},
            )
            .unwrap()
        }
    };
    s.set_output_filter(Some(Box::new(filter))).unwrap();
    (s, p)
}

fn wait(p: &Pane, what: &str, secs: u64, ok: impl Fn(&Status) -> bool) -> Status {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        let s = p.status();
        if ok(&s) {
            return s;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}: {s:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn done(p: &Pane, secs: u64) -> Summary {
    match wait(p, "the end of the transfer", secs, |s| {
        matches!(s, Status::Done(_))
    }) {
        Status::Done(s) => s,
        _ => unreachable!(),
    }
}

/// `sz` sends `files` (written into a fresh folder under their names); returns the summary and the destination.
fn download(via: Via, files: &[(String, Vec<u8>)], extra: &[&str]) -> (Summary, PathBuf) {
    let (sz, _) = tools().unwrap();
    let src = tmpdir("sz-src");
    let dest = tmpdir("sz-dst");
    let mut args: Vec<String> = extra.iter().map(|s| s.to_string()).collect();
    for (name, contents) in files {
        let p = src.join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, contents).unwrap();
        args.push(name.clone());
    }
    let (s, p) = session(via, &sz, &args, &src);
    wait(&p, "sz's offer", 20, |st| {
        matches!(
            st,
            Status::Offered {
                offer: Offer::Download,
                ..
            }
        )
    });
    p.start_download(Arc::new(s.raw_writer()), dest.clone())
        .unwrap();
    let secs = if big() { 300 } else { 60 };
    let sum = done(&p, secs);
    drop(s);
    let _ = std::fs::remove_dir_all(src);
    (sum, dest)
}

fn upload(via: Via, files: &[(String, Vec<u8>)]) -> (Summary, PathBuf) {
    let (_, rz) = tools().unwrap();
    let src = tmpdir("rz-src");
    let dest = tmpdir("rz-dst");
    let paths: Vec<PathBuf> = files
        .iter()
        .map(|(n, c)| {
            let p = src.join(n);
            std::fs::write(&p, c).unwrap();
            p
        })
        .collect();
    let (s, p) = session(via, &rz, &[], &dest);
    wait(&p, "rz's offer", 20, |st| {
        matches!(
            st,
            Status::Offered {
                offer: Offer::Upload,
                ..
            }
        )
    });
    p.start_upload(Arc::new(s.raw_writer()), paths).unwrap();
    let secs = if big() { 300 } else { 60 };
    let sum = done(&p, secs);
    // rz may still be closing its last file.
    std::thread::sleep(Duration::from_millis(300));
    drop(s);
    let _ = std::fs::remove_dir_all(src);
    (sum, dest)
}

fn check_download(sum: &Summary, files: &[(String, Vec<u8>)], expect_names: &[&str]) {
    assert!(sum.error.is_none(), "{:?}", sum.error);
    assert_eq!(sum.files.len(), files.len(), "{:?}", sum.files);
    for (((_, contents), res), want) in files.iter().zip(&sum.files).zip(expect_names) {
        let Outcome::Saved(path) = &res.outcome else {
            panic!("{res:?}")
        };
        assert_eq!(path.file_name().unwrap().to_string_lossy(), *want);
        assert!(std::fs::read(path).unwrap() == *contents, "{want} differs");
    }
}

fn small_set() -> Vec<(String, Vec<u8>)> {
    vec![
        ("empty.bin".into(), Vec::new()),
        ("one.bin".into(), vec![0x18]),
        (
            "escapes.txt".into(),
            b"\n~.\n~~\r\n~.\x1d\xff\xff\x11\x13\x18\x18\x18\x18\x18".repeat(100),
        ),
        ("random.bin".into(), data(1 << 20, 11)),
    ]
}

#[test]
fn sz_to_us_through_a_pty() {
    if tools().is_none() {
        return;
    }
    let files = small_set();
    let (sum, dest) = download(Via::Pty, &files, &[]);
    check_download(
        &sum,
        &files,
        &["empty.bin", "one.bin", "escapes.txt", "random.bin"],
    );
    std::fs::remove_dir_all(dest).unwrap();
}

#[test]
fn sz_to_us_through_a_stream() {
    if tools().is_none() {
        return;
    }
    let files = small_set();
    let (sum, dest) = download(Via::Pipes, &files, &[]);
    check_download(
        &sum,
        &files,
        &["empty.bin", "one.bin", "escapes.txt", "random.bin"],
    );
    std::fs::remove_dir_all(dest).unwrap();
}

#[test]
fn us_to_rz_through_a_pty_and_a_stream() {
    if tools().is_none() {
        return;
    }
    for via in [Via::Pty, Via::Pipes] {
        let files = small_set();
        let (sum, dest) = upload(via, &files);
        assert!(sum.error.is_none(), "{:?}", sum.error);
        assert!(
            sum.files.iter().all(|f| f.outcome == Outcome::Sent),
            "{:?}",
            sum.files
        );
        for (name, contents) in &files {
            assert!(
                std::fs::read(dest.join(name)).unwrap() == *contents,
                "{name} differs"
            );
        }
        std::fs::remove_dir_all(dest).unwrap();
    }
}

#[test]
fn hostile_names_from_sz_are_made_safe() {
    if tools().is_none() {
        return;
    }
    // `sz -f` sends the full path it was given; control characters and a leading dot are allowed on Unix.
    let files: Vec<(String, Vec<u8>)> = vec![
        ("sub/inner.txt".into(), b"a".to_vec()),
        (".bashrc".into(), b"b".to_vec()),
        ("evil\x1b[31m.txt".into(), b"c".to_vec()),
    ];
    let (sum, dest) = download(Via::Pty, &files, &["-f"]);
    check_download(&sum, &files, &["inner.txt", "_bashrc", "evil[31m.txt"]);
    std::fs::remove_dir_all(dest).unwrap();
}

#[test]
fn an_existing_file_is_never_replaced() {
    if tools().is_none() {
        return;
    }
    let (sz, _) = tools().unwrap();
    let src = tmpdir("exists-src");
    let dest = tmpdir("exists-dst");
    std::fs::write(src.join("a.txt"), b"new").unwrap();
    std::fs::write(dest.join("a.txt"), b"old").unwrap();
    let (s, p) = session(Via::Pty, &sz, &["a.txt".into()], &src);
    wait(&p, "offer", 20, |st| matches!(st, Status::Offered { .. }));
    p.start_download(Arc::new(s.raw_writer()), dest.clone())
        .unwrap();
    let sum = done(&p, 60);
    assert!(sum.error.is_none(), "{:?}", sum.error);
    assert_eq!(std::fs::read(dest.join("a.txt")).unwrap(), b"old");
    assert_eq!(std::fs::read(dest.join("a (1).txt")).unwrap(), b"new");
    std::fs::remove_dir_all(src).unwrap();
    std::fs::remove_dir_all(dest).unwrap();
}

#[test]
fn cancelling_a_download_stops_sz_and_leaves_nothing() {
    if tools().is_none() {
        return;
    }
    let (sz, _) = tools().unwrap();
    let src = tmpdir("cancel-src");
    let dest = tmpdir("cancel-dst");
    // Large enough that it is still running when we cancel (sz streams fast over a local PTY).
    let len = if big() { 50 << 20 } else { 4 << 20 };
    std::fs::write(src.join("big.bin"), data(len, 5)).unwrap();
    let (s, p) = session(Via::Pty, &sz, &["big.bin".into()], &src);
    wait(&p, "offer", 20, |st| matches!(st, Status::Offered { .. }));
    p.start_download(Arc::new(s.raw_writer()), dest.clone())
        .unwrap();
    wait(&p, "the first bytes", 30, |st| {
        matches!(st, Status::Running(pr) if pr.bytes > 0) || matches!(st, Status::Done(_))
    });
    p.cancel();
    let sum = done(&p, 30);
    // A tiny machine may finish 4 MiB before the cancel lands; then there is nothing to check.
    if sum.cancelled {
        assert!(sum.error.is_some());
        let left: Vec<_> = std::fs::read_dir(&dest).unwrap().collect();
        assert!(left.is_empty(), "partial file removed: {left:?}");
    }
    drop(s);
    std::fs::remove_dir_all(src).unwrap();
    std::fs::remove_dir_all(dest).unwrap();
}

#[test]
fn declining_ends_sz() {
    if tools().is_none() {
        return;
    }
    let (sz, _) = tools().unwrap();
    let src = tmpdir("decline");
    std::fs::write(src.join("x"), b"x").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (p, filter) = pane(|| {});
    let s = Session::spawn(
        &Command {
            program: Some(sz.to_string_lossy().into_owned()),
            args: vec!["x".into()],
            working_directory: Some(src.clone()),
            env: Vec::new(),
        },
        SIZE,
        move |n| {
            let _ = tx.send(n);
        },
    )
    .unwrap();
    s.set_output_filter(Some(Box::new(filter))).unwrap();
    wait(&p, "offer", 20, |st| matches!(st, Status::Offered { .. }));
    p.decline(&s.raw_writer());
    let end = Instant::now() + Duration::from_secs(20);
    let mut exited = false;
    while Instant::now() < end {
        if let Ok(Notice::Exited) = rx.recv_timeout(Duration::from_millis(200)) {
            exited = true;
            break;
        }
    }
    assert!(exited, "sz ended after the cancel sequence");
    std::fs::remove_dir_all(src).unwrap();
}

#[test]
fn big_transfers_both_ways() {
    if tools().is_none() || !big() {
        eprintln!("set MYXTERM_LRZSZ_BIG=1 to run the 50 MiB and 200-file cases");
        return;
    }
    let one = vec![("big.bin".to_string(), data(50 << 20, 21))];
    let started = Instant::now();
    let (sum, dest) = download(Via::Pty, &one, &[]);
    check_download(&sum, &one, &["big.bin"]);
    eprintln!("50 MiB sz -> us (PTY): {:?}", started.elapsed());
    std::fs::remove_dir_all(dest).unwrap();
    let started = Instant::now();
    let (sum, dest) = upload(Via::Pipes, &one);
    assert!(sum.error.is_none(), "{:?}", sum.error);
    assert!(std::fs::read(dest.join("big.bin")).unwrap() == one[0].1);
    eprintln!("50 MiB us -> rz (stream): {:?}", started.elapsed());
    std::fs::remove_dir_all(dest).unwrap();
    let many: Vec<(String, Vec<u8>)> = (0..200)
        .map(|i| (format!("f{i:03}.dat"), data(i * 131, i as u64)))
        .collect();
    let names: Vec<String> = many.iter().map(|(n, _)| n.clone()).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let (sum, dest) = download(Via::Pipes, &many, &[]);
    check_download(&sum, &many, &refs);
    std::fs::remove_dir_all(dest).unwrap();
    let (sum, dest) = upload(Via::Pty, &many);
    assert!(sum.error.is_none(), "{:?}", sum.error);
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 200);
    std::fs::remove_dir_all(dest).unwrap();
}
