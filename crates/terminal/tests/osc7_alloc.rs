//! Counting-allocator check for the OSC 7 watcher on the PTY read path (ENGINEERING_RULES §4, design review R1 M6): after warm-up,
//! plain output, colour output and a flood of alternating reports allocate nothing on the observing thread.
//! The test's own `#[global_allocator]` lives in this test binary only.

use jettyterm_terminal::{CwdSlot, Osc7Watcher};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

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
fn the_watcher_allocates_nothing_in_steady_state() {
    let slot = CwdSlot::new();
    let mut w = Osc7Watcher::new(slot.clone(), Arc::new(|| {}));
    let plain = b"drwxr-xr-x  5 user staff  160 Nov 27 10:00 projects\r\n".repeat(64);
    let ansi = b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m\x1b]0;title\x07\r\n".repeat(64);
    let a = b"\x1b]7;file://web01/srv/app%20one/logs\x07".to_vec();
    let b = b"\x1b]7;file://web01/var/log\x1b\\".to_vec();
    // Warm-up: buffers grow to their working size once.
    for _ in 0..4 {
        w.observe(&plain);
        w.observe(&ansi);
        w.observe(&a);
        w.observe(&b);
    }
    let n = allocations(|| {
        for _ in 0..1000 {
            w.observe(&plain);
            w.observe(&ansi);
            w.observe(&a);
            w.observe(&b);
        }
    });
    assert_eq!(n, 0, "allocations on the PTY thread in steady state");
    assert_eq!(slot.latest().map(|d| d.path), Some("/var/log".into()));
}
