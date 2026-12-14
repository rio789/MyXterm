//! Hostile input: a crafted header that claims huge KDF memory is refused before any allocation, and random or
//! mutated files never panic and stay within a bounded allocation. This test binary has its own
//! `#[global_allocator]` that records the largest single allocation on the current thread.

mod common;

use common::{PASSWORD, SeqRng, fix_crc, off, small};
use jettyterm_vault_format::{self as vf, Error, Limits};
use proptest::prelude::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Tracking;

thread_local! {
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

fn note(size: usize) {
    let _ = LARGEST.try_with(|c| {
        if size > c.get() {
            c.set(size);
        }
    });
}

unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        // SAFETY: forwarded to the system allocator with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        // SAFETY: forwarded to the system allocator with the caller's layout.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        note(new);
        // SAFETY: forwarded to the system allocator.
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static GLOBAL: Tracking = Tracking;

/// Run `f` and return its result with the largest single allocation it made on this thread.
fn largest<T>(f: impl FnOnce() -> T) -> (T, usize) {
    LARGEST.with(|c| c.set(0));
    let out = f();
    (out, LARGEST.with(Cell::get))
}

fn valid_file() -> Vec<u8> {
    let mut rng = SeqRng(11);
    let (_, mut v) = vf::create(PASSWORD, small(), &mut rng).expect("create");
    let d = vf::DeviceKey::generate(&mut rng).expect("device");
    v.add_device_slot(&d, b"payload", &mut rng).expect("slot")
}

fn claim(bytes: &mut [u8], m_kib: u32, t: u32, p: u8) {
    bytes[off::M_KIB..off::M_KIB + 4].copy_from_slice(&m_kib.to_le_bytes());
    bytes[off::T..off::T + 4].copy_from_slice(&t.to_le_bytes());
    bytes[off::P] = p;
    fix_crc(bytes);
}

#[test]
fn crafted_header_claiming_4_gib_is_refused_before_any_allocation() {
    let base = valid_file();
    for (m_kib, t, p) in [
        (4 << 20, 3, 1),
        (u32::MAX, 3, 1),
        (4 << 20, 16, 8),
        (1 << 20, u32::MAX, 1),
    ] {
        let mut b = base.clone();
        claim(&mut b, m_kib, t, p);
        let (r, max) = largest(|| vf::open(&b, PASSWORD).map(drop));
        assert_eq!(r, Err(Error::ParamsOutOfRange), "m {m_kib} t {t}");
        assert!(
            max < 64 * 1024,
            "largest allocation {max} bytes for a refused header"
        );
        let (r, max) = largest(|| vf::peek(&b).map(drop));
        assert_eq!(r, Err(Error::ParamsOutOfRange));
        assert!(max < 64 * 1024);
    }
}

#[test]
fn a_tighter_limit_refuses_ceiling_params_before_allocation() {
    let mut b = valid_file();
    claim(&mut b, 1 << 20, 3, 1); // exactly the 1 GiB ceiling
    let limits = Limits {
        max_m_kib: 1024,
        ..Limits::default()
    };
    let (r, max) = largest(|| vf::open_with_limits(&b, PASSWORD, &limits).map(drop));
    assert_eq!(r, Err(Error::ParamsOutOfRange));
    assert!(max < 64 * 1024);
}

#[test]
fn kdf_memory_is_what_the_header_says_and_no_more() {
    let b = valid_file(); // m = 64 KiB
    let (r, max) = largest(|| vf::open(&b, PASSWORD).map(drop));
    r.expect("opens");
    assert!(max <= 64 * 1024 + 4096, "largest allocation {max}");
}

/// Limits for random input: at most 1 MiB of KDF memory, so a mutated header can never ask for more.
fn fuzz_limits() -> Limits {
    Limits {
        max_m_kib: 1024,
        max_t: 2,
        max_p: 2,
        max_file_len: 1 << 20,
    }
}

fn bounded(bytes: &[u8]) -> (Result<(), Error>, usize) {
    largest(|| vf::open_with_limits(bytes, PASSWORD, &fuzz_limits()).map(drop))
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// Arbitrary bytes: never a panic, an error, and no allocation beyond the input size plus a small constant.
    #[test]
    fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..20_000)) {
        let (r, max) = bounded(&bytes);
        prop_assert!(r.is_err());
        prop_assert!(max <= bytes.len() + 64 * 1024, "largest allocation {}", max);
    }

    /// Bytes that start like a vault (magic, format 1, a header length), so the parser gets past the preamble.
    #[test]
    fn random_after_the_magic(header_len in 0u16..5000, rest in proptest::collection::vec(any::<u8>(), 0..9000), fix in any::<bool>()) {
        let mut bytes = b"MYXVAULT\x01\x00".to_vec();
        bytes.extend_from_slice(&header_len.to_le_bytes());
        bytes.extend_from_slice(&rest);
        if fix && usize::from(header_len) >= 12 && bytes.len() >= usize::from(header_len) + 4 {
            fix_crc(&mut bytes);
        }
        let (r, max) = bounded(&bytes);
        prop_assert!(r.is_err());
        prop_assert!(max <= bytes.len() + 1024 * 1024 + 64 * 1024, "largest allocation {}", max);
    }

    /// A valid file with random byte edits and the checksum recomputed, so the edits reach the deep checks, the KDF
    /// and the AEAD. Only the unchanged file may open.
    #[test]
    fn mutated_valid_file_never_panics(edits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..8), fix in any::<bool>()) {
        let original = valid_file();
        let mut bytes = original.clone();
        for (i, v) in &edits {
            let at = i.index(bytes.len());
            bytes[at] = *v;
        }
        if fix {
            let n = common::header_len(&bytes);
            if (12..=4096).contains(&n) && bytes.len() >= n + 4 {
                fix_crc(&mut bytes);
            }
        }
        let (r, max) = bounded(&bytes);
        if bytes == original {
            prop_assert!(r.is_ok());
        } else {
            prop_assert!(r.is_err());
        }
        prop_assert!(max <= bytes.len() + 1024 * 1024 + 64 * 1024, "largest allocation {}", max);
    }
}
