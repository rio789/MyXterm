//! Counting-allocator check for the F-COR-1 credit path (FLOW_CONTROL_R1 M7, constitution section 4): taking queued
//! data from a channel reader, which returns window credit to russh (counter + session wake-up), allocates nothing on
//! the consuming thread. The test's own `#[global_allocator]` lives in this test binary only.

mod support;

use jettyterm_ssh::{
    AgentSource, CHANNEL_WINDOW, ChannelEvent, ConnectConfig, HopConfig, KnownHosts, connect,
};
use russh::MethodKind;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};
use support::*;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn taking_queued_data_and_crediting_allocates_nothing() {
    let key = ed25519(150);
    let server = TestServer::start(
        50,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            pattern: true,
            ..Default::default()
        },
    );
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).unwrap();
    let id = write_key(d.path(), "id", &key);
    let mut c = ConnectConfig::new(
        HopConfig::new("127.0.0.1", server.port(), "tester").with_identity_file(id),
        vec![kh],
    );
    c.agent = AgentSource::Disabled;
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    let w = u64::from(CHANNEL_WINDOW);
    let mut flood = conn
        .exec_command(&format!("pattern {} 32768", 4 * w))
        .await
        .unwrap();
    // Paused until one full window (64 events of 32 KiB) is queued here.
    let t = Instant::now();
    while server.sent.load(Ordering::SeqCst) < w || flood.reader.buffered() < w as usize {
        assert!(t.elapsed() < Duration::from_secs(5), "window never filled");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Take 60 queued events (about 1.9 MiB: several quarter-window credits) by polling once each, synchronously.
    let mut cx = Context::from_waker(Waker::noop());
    let mut taken = 0usize;
    for _ in 0..60 {
        let n = allocations(|| {
            let mut fut = pin!(flood.reader.recv());
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(Some(ChannelEvent::Data(d))) => taken += d.len(),
                other => panic!("queued data expected, got {other:?}"),
            }
        });
        assert_eq!(n, 0, "allocation on the take-and-credit path");
    }
    assert_eq!(taken, 60 * 32 * 1024);
    // The credits reached the server: it sends past the first window.
    let t = Instant::now();
    while server.sent.load(Ordering::SeqCst) <= w {
        assert!(t.elapsed() < Duration::from_secs(5), "credit never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
