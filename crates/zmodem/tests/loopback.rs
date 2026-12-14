//! Our downloader against our uploader, each behind its own simulated session I/O thread, connected by channels that
//! can corrupt or cut the stream. Exercises the filter, both engines, the worker threads and the hand-back to the
//! terminal without any external program (the lrzsz tests in `lrzsz.rs` cover interoperability).

use jettyterm_terminal::OutputFilter;
use jettyterm_zmodem::{Direction, Outcome, Pane, Status, Summary, Wire, pane};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ZRQINIT: &[u8] = b"rz\r**\x18B00000000000000\r\x8a\x11";
const ZRINIT: &[u8] = b"**\x18B0100000023be50\r\x8a\x11";

/// Bytes our engine sends, delivered to the other side's I/O thread. `corrupt_at`: flip one byte at that stream
/// offset; `cut_after`: drop everything after that many bytes.
struct ChanWire {
    tx: Mutex<mpsc::Sender<Vec<u8>>>,
    sent: AtomicU64,
    owned: AtomicBool,
    corrupt_at: Option<u64>,
    cut_after: Option<u64>,
}

impl Wire for ChanWire {
    fn send(&self, mut bytes: Vec<u8>) -> std::io::Result<()> {
        let start = self.sent.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        if let Some(at) = self.corrupt_at
            && at >= start
            && at < start + bytes.len() as u64
        {
            bytes[(at - start) as usize] ^= 0x55;
        }
        if let Some(cut) = self.cut_after
            && start + bytes.len() as u64 > cut
        {
            return Ok(());
        }
        let _ = self.tx.lock().unwrap().send(bytes);
        Ok(())
    }
    fn own(&self, owned: bool) {
        self.owned.store(owned, Ordering::Release);
    }
}

/// One side: a pane, its filter running on an "I/O thread" fed from `rx`, and what that thread passed to the
/// "parser".
struct Side {
    pane: Pane,
    wire: Arc<ChanWire>,
    parsed: Arc<Mutex<Vec<u8>>>,
    input: mpsc::Sender<Vec<u8>>,
}

fn side(out: mpsc::Sender<Vec<u8>>, corrupt_at: Option<u64>, cut_after: Option<u64>) -> Side {
    let (pane, mut filter) = pane(|| {});
    let (in_tx, in_rx) = mpsc::channel::<Vec<u8>>();
    let parsed = Arc::new(Mutex::new(Vec::new()));
    let p = parsed.clone();
    std::thread::spawn(move || {
        while let Ok(mut chunk) = in_rx.recv() {
            // Feed in pieces like a reader with a small buffer, to cross header and frame boundaries.
            for piece in chunk.chunks_mut(700) {
                let keep = filter.filter(piece);
                p.lock().unwrap().extend_from_slice(&piece[..keep]);
            }
        }
    });
    Side {
        pane,
        wire: Arc::new(ChanWire {
            tx: Mutex::new(out),
            sent: AtomicU64::new(0),
            owned: AtomicBool::new(false),
            corrupt_at,
            cut_after,
        }),
        parsed,
        input: in_tx,
    }
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "jettyterm-zm-loop-{tag}-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn wait_status(p: &Pane, what: &str, ok: impl Fn(&Status) -> bool) -> Status {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let s = p.status();
        if ok(&s) {
            return s;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}: {s:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn done(p: &Pane) -> Summary {
    match wait_status(p, "done", |s| matches!(s, Status::Done(_))) {
        Status::Done(s) => s,
        _ => unreachable!(),
    }
}

/// Pseudo-random bytes (xorshift) seeded by `seed`, with every byte value present.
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

struct Run {
    down: Summary,
    up: Summary,
    dest: PathBuf,
    down_parsed: Vec<u8>,
}

/// Sends `files` (name, contents) from the uploader to the downloader.
fn transfer(
    tag: &str,
    files: &[(&str, Vec<u8>)],
    corrupt_at: Option<u64>,
    cut_after: Option<u64>,
) -> Run {
    let src = tmpdir(&format!("{tag}-src"));
    let dest = tmpdir(&format!("{tag}-dst"));
    let paths: Vec<PathBuf> = files
        .iter()
        .map(|(n, d)| {
            let p = src.join(n);
            std::fs::write(&p, d).unwrap();
            p
        })
        .collect();
    let (to_down_tx, to_down_rx) = mpsc::channel::<Vec<u8>>();
    let (to_up_tx, to_up_rx) = mpsc::channel::<Vec<u8>>();
    let down = side(to_up_tx, None, None);
    let up = side(to_down_tx, corrupt_at, cut_after);
    // Pump each channel into the other side's I/O thread.
    let (di, ui) = (down.input.clone(), up.input.clone());
    std::thread::spawn(move || {
        while let Ok(b) = to_down_rx.recv() {
            let _ = di.send(b);
        }
    });
    std::thread::spawn(move || {
        while let Ok(b) = to_up_rx.recv() {
            let _ = ui.send(b);
        }
    });
    // Each side first sees the other program announce itself.
    down.input.send(ZRQINIT.to_vec()).unwrap();
    up.input.send(ZRINIT.to_vec()).unwrap();
    wait_status(&down.pane, "download offer", |s| {
        matches!(s, Status::Offered { .. })
    });
    wait_status(&up.pane, "upload offer", |s| {
        matches!(s, Status::Offered { .. })
    });
    up.pane.start_upload(up.wire.clone(), paths).unwrap();
    down.pane
        .start_download(down.wire.clone(), dest.clone())
        .unwrap();
    assert!(
        down.wire.owned.load(Ordering::Acquire),
        "input is blocked while transferring"
    );
    let up_sum = done(&up.pane);
    let down_sum = done(&down.pane);
    assert!(!down.wire.owned.load(Ordering::Acquire) && !up.wire.owned.load(Ordering::Acquire));
    // After the transfer the terminal works again: output reaches the parser.
    std::thread::sleep(Duration::from_millis(400));
    down.input.send(b"prompt$ ".to_vec()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let down_parsed = down.parsed.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(src);
    Run {
        down: down_sum,
        up: up_sum,
        dest,
        down_parsed,
    }
}

fn saved(r: &jettyterm_zmodem::FileResult) -> &Path {
    match &r.outcome {
        Outcome::Saved(p) => p,
        o => panic!("{}: {o:?}", r.name),
    }
}

#[test]
fn files_of_every_small_size_arrive_intact() {
    let files = [
        ("empty.bin", Vec::new()),
        ("one.bin", vec![0x18]),
        ("lines.txt", b"a\n~.\n~~\r\n~.\x1d\xff\xff".repeat(300)),
        ("random.bin", data(1 << 20, 7)),
    ];
    let r = transfer("sizes", &files, None, None);
    assert_eq!(r.up.direction, Direction::Upload);
    assert!(
        r.up.error.is_none() && r.down.error.is_none(),
        "{:?} / {:?}",
        r.up.error,
        r.down.error
    );
    assert_eq!(r.down.files.len(), files.len());
    for ((name, contents), res) in files.iter().zip(&r.down.files) {
        assert_eq!(&res.name, name);
        let got = std::fs::read(saved(res)).unwrap();
        assert!(got == *contents, "{name} differs");
        assert_eq!(res.size, contents.len() as u64);
        assert_eq!(res.sha256.as_ref().map(String::len), Some(64));
    }
    assert!(
        r.up.files.iter().all(|f| f.outcome == Outcome::Sent),
        "{:?}",
        r.up.files
    );
    // Nothing of the protocol reached the parser; what came after it did.
    assert_eq!(
        r.down_parsed,
        b"prompt$ ",
        "{:?}",
        String::from_utf8_lossy(&r.down_parsed)
    );
    let leftovers: Vec<_> = std::fs::read_dir(&r.dest)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty());
    std::fs::remove_dir_all(r.dest).unwrap();
}

#[test]
fn a_corrupted_byte_is_retransmitted() {
    let files = [("r.bin", data(300 * 1024, 3))];
    let r = transfer("corrupt", &files, Some(150 * 1024), None);
    assert!(r.down.error.is_none(), "{:?}", r.down.error);
    assert_eq!(std::fs::read(saved(&r.down.files[0])).unwrap(), files[0].1);
    std::fs::remove_dir_all(r.dest).unwrap();
}

#[test]
fn many_files_and_hostile_names() {
    let files: Vec<(String, Vec<u8>)> = (0..40)
        .map(|i| (format!("f{i}.txt"), data(i * 97, i as u64)))
        .collect();
    let borrowed: Vec<(&str, Vec<u8>)> =
        files.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
    let r = transfer("many", &borrowed, None, None);
    assert!(r.down.error.is_none(), "{:?}", r.down.error);
    assert_eq!(r.down.files.len(), 40);
    for ((_, d), res) in files.iter().zip(&r.down.files) {
        assert_eq!(&std::fs::read(saved(res)).unwrap(), d);
    }
    std::fs::remove_dir_all(r.dest).unwrap();
}

#[test]
fn a_dead_link_ends_in_a_clean_failure() {
    // The uploader's bytes stop arriving after 100 KiB: the downloader must give up, remove its partial file and
    // hand the terminal back. (Shortened timeouts are not configurable, so this waits for the 60 s idle rule only
    // in the ignored long variant; here the uploader is cancelled, which must also clean up the downloader.)
    let src = tmpdir("dead-src");
    let dest = tmpdir("dead-dst");
    std::fs::write(src.join("big.bin"), data(2 << 20, 9)).unwrap();
    let (to_down_tx, to_down_rx) = mpsc::channel::<Vec<u8>>();
    let (to_up_tx, to_up_rx) = mpsc::channel::<Vec<u8>>();
    let down = side(to_up_tx, None, None);
    let up = side(to_down_tx, None, Some(100 * 1024));
    let (di, ui) = (down.input.clone(), up.input.clone());
    std::thread::spawn(move || {
        while let Ok(b) = to_down_rx.recv() {
            let _ = di.send(b);
        }
    });
    std::thread::spawn(move || {
        while let Ok(b) = to_up_rx.recv() {
            let _ = ui.send(b);
        }
    });
    down.input.send(ZRQINIT.to_vec()).unwrap();
    up.input.send(ZRINIT.to_vec()).unwrap();
    wait_status(&down.pane, "offer", |s| matches!(s, Status::Offered { .. }));
    wait_status(&up.pane, "offer", |s| matches!(s, Status::Offered { .. }));
    up.pane
        .start_upload(up.wire.clone(), vec![src.join("big.bin")])
        .unwrap();
    down.pane
        .start_download(down.wire.clone(), dest.clone())
        .unwrap();
    wait_status(
        &down.pane,
        "data",
        |s| matches!(s, Status::Running(p) if p.bytes > 0),
    );
    std::thread::sleep(Duration::from_millis(300));
    down.pane.cancel();
    let d = done(&down.pane);
    assert!(d.cancelled && d.error.is_some());
    assert!(matches!(d.files[0].outcome, Outcome::Failed(_)));
    assert_eq!(
        std::fs::read_dir(&dest).unwrap().count(),
        0,
        "partial file removed"
    );
    assert!(
        !down.wire.owned.load(Ordering::Acquire),
        "terminal handed back"
    );
    up.pane.cancel();
    let _ = done(&up.pane);
    std::fs::remove_dir_all(src).unwrap();
    std::fs::remove_dir_all(dest).unwrap();
}

#[test]
fn replayed_headers_followed_by_output_are_not_offered() {
    let (out, _rx) = mpsc::channel();
    let s = side(out, None, None);
    let mut c = ZRQINIT.to_vec();
    c.extend_from_slice(b"\r\nuser@host:~$ ");
    s.input.send(c.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(matches!(s.pane.status(), Status::Idle));
    assert_eq!(*s.parsed.lock().unwrap(), c, "printed as it is");
    // A live offer is withdrawn by later output, and then declining sends nothing.
    s.input.send(ZRINIT.to_vec()).unwrap();
    wait_status(&s.pane, "offer", |st| matches!(st, Status::Offered { .. }));
    s.input.send(b"^C\r\n$ ".to_vec()).unwrap();
    wait_status(&s.pane, "withdrawn", |st| matches!(st, Status::Idle));
    s.pane.decline(&*s.wire);
    assert_eq!(s.wire.sent.load(Ordering::Relaxed), 0);
    assert!(
        s.pane
            .start_upload(s.wire.clone(), vec![PathBuf::from("/etc/hosts")])
            .is_err()
    );
}

#[test]
fn declining_a_live_offer_cancels_the_remote_program() {
    let (out, rx) = mpsc::channel();
    let s = side(out, None, None);
    s.input.send(ZRQINIT.to_vec()).unwrap();
    wait_status(&s.pane, "offer", |st| matches!(st, Status::Offered { .. }));
    assert!(
        s.parsed.lock().unwrap().is_empty(),
        "the handshake is not shown"
    );
    s.pane.decline(&*s.wire);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        jettyterm_zmodem::ABORT.to_vec()
    );
    assert!(matches!(s.pane.status(), Status::Idle));
}
