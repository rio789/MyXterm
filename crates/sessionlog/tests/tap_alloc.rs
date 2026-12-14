//! Counting-allocator check for the session-log producer on the PTY / stream read path (ENGINEERING_RULES §4): once its
//! queue buffers have grown, `Tap::observe` allocates nothing on the observing thread. The test's own
//! `#[global_allocator]` lives in this test binary only.

use jettyterm_sessionlog::{Config, Event, Format, Names, Timestamps};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        // SAFETY: forwarded to the system allocator with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        // SAFETY: forwarded to the system allocator.
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocations(f: impl FnOnce()) -> usize {
    let before = ALLOCS.with(Cell::get);
    f();
    ALLOCS.with(Cell::get) - before
}

#[test]
fn observing_allocates_nothing_in_steady_state() {
    let dir = tempfile::tempdir().expect("tmp");
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let cfg = Config {
        root: dir.path().to_path_buf(),
        template: "{session}.log".into(),
        format: Format::Plain,
        timestamps: Timestamps::Utc,
        rotate_bytes: None,
        input_lock: Some(Arc::default()),
        // Header lines are written when the file opens, never per chunk: the steady state stays allocation-free.
        header: true,
        if_exists: jettyterm_sessionlog::IfExists::New,
        resume: None,
    };
    let names = Names {
        session: "alloc".into(),
        ..Names::default()
    };
    let logger = jettyterm_sessionlog::start(cfg, names, move |e| {
        let _ = tx.lock().map(|t| t.send(e));
    })
    .expect("start");
    let mut tap = logger.tap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(Event::Opened { .. })
    ));
    let chunk = b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m  notes.txt\r\n".repeat(64);
    // Warm-up: both queue buffers grow to their working size once.
    for _ in 0..50 {
        tap.observe(&chunk);
        tap.observe(b"$ ");
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(50));
    let n = allocations(|| {
        for _ in 0..500 {
            tap.observe(&chunk);
            tap.observe(b"$ ");
            tap.observe(b"x");
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    assert_eq!(n, 0, "allocations on the observing thread in steady state");
    assert!(!logger.is_failed());
    drop(logger);
}

/// The writer thread's plain converter: once its line buffers have grown, converting output (colours, a command line
/// readline wraps and redraws, double-width, combining and tab characters, long wrapped lines) allocates nothing.
#[test]
fn the_plain_converter_allocates_nothing_in_steady_state() {
    use jettyterm_sessionlog::PlainText;
    use std::time::SystemTime;
    let mut stream = Vec::new();
    stream.extend_from_slice(b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m\tnotes.txt\r\n");
    stream.extend_from_slice(&b"p".repeat(79));
    stream.extend_from_slice(b"e \rcho one; echo two\x08\x1b[K\x1b[A\x1b[3C\x1b[1@x\r\n\r\n");
    stream.extend_from_slice("日本語 cafe\u{301} \u{2714}\u{fe0f}\r\n".as_bytes());
    stream.extend_from_slice(&b"w".repeat(300));
    stream.extend_from_slice(b"\r\n");
    let mut p = PlainText::new();
    p.set_columns(80);
    let t = SystemTime::UNIX_EPOCH;
    let mut seen = 0usize;
    for _ in 0..10 {
        p.feed(&stream, t, &mut |l, _| seen += l.len());
    }
    let n = allocations(|| {
        for _ in 0..500 {
            p.feed(&stream, t, &mut |l, _| seen += l.len());
        }
    });
    assert_eq!(n, 0, "allocations in the plain converter in steady state");
    assert!(seen > 0);
}
