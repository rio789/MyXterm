//! Seeded random input and random chunking through the filter and both engines (design review ZMODEM_R1 Q1 / R2 N5):
//! nothing panics, nothing hangs, idle output passes byte for byte, and a transfer fed garbage ends cleanly with no
//! file left behind.

use jettyterm_terminal::OutputFilter;
use jettyterm_zmodem::{Status, Wire, pane};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() >> 24) as u8).collect()
    }
}

const HEADERS: [&[u8]; 4] = [
    b"**\x18B00000000000000\r\x8a\x11",
    b"**\x18B0100000023be50\r\x8a\x11",
    b"**\x18B0100000023be51\r\x8a\x11",    // bad CRC
    b"*\x18A\x00\x00\x00\x00\x00\x00\x00", // binary header
];

/// Random data with headers, CAN runs, `OO` and prompts mixed in.
fn hostile(r: &mut Rng, len: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(len + 64);
    while v.len() < len {
        match r.below(10) {
            0 => v.extend_from_slice(HEADERS[r.below(HEADERS.len())]),
            1 => v.extend(std::iter::repeat_n(0x18, r.below(12))),
            2 => v.extend_from_slice(b"OO\r\n$ "),
            _ => {
                let n = r.below(300);
                v.extend(r.bytes(n));
            }
        }
    }
    v
}

/// Feeds `data` in random chunk sizes; returns what the parser would get.
fn feed(f: &mut impl OutputFilter, r: &mut Rng, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let n = (1 + r.below(2000)).min(data.len() - i);
        let mut chunk = data[i..i + n].to_vec();
        let keep = f.filter(&mut chunk);
        assert!(keep <= n);
        out.extend_from_slice(&chunk[..keep]);
        i += n;
    }
    out
}

#[test]
fn idle_output_without_headers_passes_unchanged() {
    for seed in 1..=20u64 {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let (_p, mut f) = pane(|| {});
        let data = r.bytes(256 * 1024);
        assert_eq!(feed(&mut f, &mut r, &data), data, "seed {seed}");
    }
}

#[test]
fn hostile_streams_never_panic_or_grow() {
    for seed in 1..=30u64 {
        let mut r = Rng(seed.wrapping_mul(0xD1B5_4A32_D192_ED03));
        let (p, mut f) = pane(|| {});
        let data = hostile(&mut r, 128 * 1024);
        let out = feed(&mut f, &mut r, &data);
        assert!(out.len() <= data.len(), "seed {seed}");
        // Whatever state it ended in, the handle answers.
        let _ = p.status();
    }
}

struct Sink(AtomicBool);
impl Wire for Sink {
    fn send(&self, _: Vec<u8>) -> std::io::Result<()> {
        Ok(())
    }
    fn own(&self, owned: bool) {
        self.0.store(owned, Ordering::Release);
    }
}

fn wait_done(p: &jettyterm_zmodem::Pane, secs: u64) -> jettyterm_zmodem::Summary {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Status::Done(s) = p.status() {
            return s;
        }
        assert!(Instant::now() < end, "no end: {:?}", p.status());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn engines_fed_garbage_end_cleanly() {
    let dest = std::env::temp_dir().join(format!("jettyterm-zm-robust-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).unwrap();
    let src = dest.join("src.bin");
    for seed in 1..=8u64 {
        let mut r = Rng(seed.wrapping_mul(0xA076_1D64_78BD_642F));
        std::fs::write(&src, r.bytes(10_000)).unwrap();
        let out = dest.join(format!("out{seed}"));
        std::fs::create_dir_all(&out).unwrap();
        for upload in [false, true] {
            let (p, mut f) = pane(|| {});
            let wire = std::sync::Arc::new(Sink(AtomicBool::new(false)));
            let mut offer = if upload {
                HEADERS[1].to_vec()
            } else {
                HEADERS[0].to_vec()
            };
            assert_eq!(f.filter(&mut offer), 0);
            let started = if upload {
                p.start_upload(wire.clone(), vec![src.clone()])
            } else {
                p.start_download(wire.clone(), out.clone())
            };
            started.unwrap();
            let data = hostile(&mut r, 64 * 1024);
            let _ = feed(&mut f, &mut r, &data);
            p.cancel();
            let s = wait_done(&p, 10);
            assert!(
                s.error.is_some(),
                "seed {seed}: garbage can't complete a transfer"
            );
            // The terminal is handed back once the line is quiet.
            let mut tail = b"$ ".to_vec();
            std::thread::sleep(Duration::from_millis(350));
            let _ = f.filter(&mut tail);
            assert!(
                !wire.0.load(Ordering::Acquire),
                "seed {seed}: wire released"
            );
        }
        let left: Vec<PathBuf> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert!(
            left.is_empty(),
            "seed {seed}: nothing left behind: {left:?}"
        );
    }
    std::fs::remove_dir_all(&dest).unwrap();
}
