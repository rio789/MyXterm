//! A PTY wrapper that lets an [`Observer`] see every chunk of the child's output on its way to alacritty's VT parser.
//!
//! `alacritty_terminal` 0.26 ignores OSC 7 and exposes no hook for it, and its `EventLoop` is generic only over the
//! PTY. So the loop gets [`TapPty`] instead of the bare PTY: its reader owns the PTY and reads from the PTY's own
//! descriptor, handing each chunk to the observer before returning it, or letting it take them (see [`Observer`]): it
//! may parse them itself, or take protocol bytes out (in-band file transfers). Polling, writing, resizing and child
//! events go to the same PTY unchanged. No descriptor is duplicated: a tab costs no more descriptors than a bare
//! alacritty PTY (BUG-045; it used to read from a `dup` of the master, one more descriptor per tab). Unix only: on
//! Windows the ConPTY reader can't be wrapped.
//!
//! This crate exists so that the one `unsafe` item it needs, forwarding alacritty's `unsafe fn register`, lives in
//! ~100 reviewed lines and `jettyterm-terminal` stays `#![forbid(unsafe_code)]` (design review PTY_TAP_AND_FILES_R1,
//! minor 1). The long-term replacement is an own PTY loop (ADR-0001), which needs no `unsafe` at all.

#![deny(unsafe_code)]

#[cfg(unix)]
mod unix {
    use alacritty_terminal::event::{OnResize, WindowSize};
    use alacritty_terminal::tty::{ChildEvent, EventedPty, EventedReadWrite, Pty};
    use polling::{Event, PollMode, Poller};
    use std::fs::File;
    use std::io::{self, Read};
    use std::sync::Arc;

    /// Sees the PTY output, chunk by chunk, in stream order, exactly once, before the VT parser does.
    ///
    /// Contract: runs on the PTY thread inside alacritty's `pty_read`, where alacritty holds only the terminal's
    /// *lease* (`FairMutex::lease`), never its data lock, until a read returns bytes. It must be cheap, must not block
    /// and must not allocate per byte.
    ///
    /// For each chunk the observer returns a [`Verdict`]:
    /// - [`Verdict::Pass`]`(n)`: alacritty's parser gets the first `n` bytes of the chunk, which the observer may have
    ///   rewritten in place (an in-band transfer takes its protocol bytes out); `bytes.len()` passes it unchanged.
    /// - [`Verdict::Parsed`]: the observer parsed the chunk itself, under `FairMutex::lock_unfair` (never `lock`, which
    ///   would wait for the lease held by this very thread). Parsed bytes are never returned to alacritty: after up to
    ///   [`CONSUME_BUDGET`] bytes the read reports `WouldBlock`, so alacritty's loop has nothing to parse and goes back
    ///   to polling (level-triggered: remaining bytes wake it again).
    /// - [`Verdict::Taken`] (or `Pass(0)`): the chunk held nothing for any parser (a transfer is running). The read
    ///   returns `WouldBlock` at once, so alacritty's loop gets to write the transfer's replies or a cancel before it
    ///   reads on.
    pub trait Observer: Send + 'static {
        fn observe(&mut self, bytes: &mut [u8]) -> Verdict;
        /// Called once per read call that parsed bytes, before it returns (e.g. to send one redraw wake-up).
        fn consumed(&mut self) {}
    }

    /// What became of one chunk (see [`Observer`]).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Verdict {
        Pass(usize),
        Parsed,
        Taken,
    }

    /// Bytes a consuming observer takes per read call (alacritty's own `MAX_LOCKED_READ` is 64 KiB too).
    pub const CONSUME_BUDGET: usize = 64 * 1024;

    /// Where a [`TapReader`] reads from: the PTY's own master descriptor (or, in tests, any file).
    pub trait Source: Send + 'static {
        fn file(&mut self) -> &mut File;
    }

    impl Source for Pty {
        fn file(&mut self) -> &mut File {
            self.reader()
        }
    }

    impl Source for File {
        fn file(&mut self) -> &mut File {
            self
        }
    }

    pub struct TapReader<O, S = Pty> {
        source: S,
        observer: O,
    }

    impl<O: Observer> TapReader<O, File> {
        #[cfg(test)]
        pub(crate) fn new_for_test(file: File, observer: O) -> Self {
            TapReader {
                source: file,
                observer,
            }
        }
    }

    impl<O: Observer, S: Source> Read for TapReader<O, S> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut consumed = 0usize;
            loop {
                match self.source.file().read(buf) {
                    // EOF / EAGAIN / Linux EIO after consuming: report "nothing more now"; the next call sees the
                    // condition again (it persists) and passes it through untouched.
                    Ok(0) | Err(_) if consumed > 0 => {
                        self.observer.consumed();
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    // EOF and errors pass through untouched, before the observer sees anything.
                    Ok(0) => return Ok(0),
                    Err(e) => return Err(e),
                    Ok(n) => match self.observer.observe(&mut buf[..n]) {
                        Verdict::Pass(keep) if keep > 0 => {
                            if consumed > 0 {
                                self.observer.consumed();
                            }
                            return Ok(keep.min(n));
                        }
                        // The observer took the whole chunk. `Ok(0)` would mean end of file, and reading on here
                        // would keep alacritty's loop (and the terminal lease it holds) busy for as long as the remote
                        // keeps sending, with no chance to write a transfer's replies or a cancel. "Would block" hands
                        // control back to the loop; its poller is level-triggered, so pending data wakes it again.
                        Verdict::Pass(_) | Verdict::Taken => {
                            if consumed > 0 {
                                self.observer.consumed();
                            }
                            return Err(io::ErrorKind::WouldBlock.into());
                        }
                        Verdict::Parsed => {
                            consumed += n;
                            if consumed >= CONSUME_BUDGET {
                                self.observer.consumed();
                                return Err(io::ErrorKind::WouldBlock.into());
                            }
                        }
                    },
                }
            }
        }
    }

    /// The PTY lives inside the reader (`reader.source`), so the reader can read from the master descriptor itself
    /// while [`EventedReadWrite::reader`] hands out only the reader; every other call goes to the same PTY.
    pub struct TapPty<O> {
        reader: TapReader<O, Pty>,
    }

    impl<O: Observer> TapPty<O> {
        /// Wraps `pty`. Opens no descriptor (BUG-045).
        pub fn new(pty: Pty, observer: O) -> io::Result<TapPty<O>> {
            Ok(TapPty {
                reader: TapReader {
                    source: pty,
                    observer,
                },
            })
        }

        fn pty(&mut self) -> &mut Pty {
            &mut self.reader.source
        }
    }

    impl<O: Observer> EventedReadWrite for TapPty<O> {
        type Reader = TapReader<O>;
        type Writer = File;

        /// # Safety
        ///
        /// Same contract as the wrapped PTY's `register`: the registered sources (the PTY's own descriptors, owned
        /// by `self.reader.source`) must outlive their registration. They live exactly as long as `self`, as for a
        /// bare `Pty`.
        #[expect(
            unsafe_code,
            reason = "forwards alacritty's unsafe trait method; contract unchanged"
        )]
        unsafe fn register(
            &mut self,
            poll: &Arc<Poller>,
            interest: Event,
            mode: PollMode,
        ) -> io::Result<()> {
            // SAFETY: forwarded verbatim; the caller upholds the trait's contract for `self`, which owns the PTY
            // (`self.reader.source`).
            unsafe { self.pty().register(poll, interest, mode) }
        }

        fn reregister(
            &mut self,
            poll: &Arc<Poller>,
            interest: Event,
            mode: PollMode,
        ) -> io::Result<()> {
            self.pty().reregister(poll, interest, mode)
        }

        fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
            self.pty().deregister(poll)
        }

        fn reader(&mut self) -> &mut TapReader<O> {
            &mut self.reader
        }

        fn writer(&mut self) -> &mut File {
            self.pty().writer()
        }
    }

    impl<O: Observer> EventedPty for TapPty<O> {
        fn next_child_event(&mut self) -> Option<ChildEvent> {
            self.pty().next_child_event()
        }
    }

    impl<O: Observer> OnResize for TapPty<O> {
        fn on_resize(&mut self, window_size: WindowSize) {
            self.pty().on_resize(window_size)
        }
    }
}

#[cfg(unix)]
pub use unix::{CONSUME_BUDGET, Observer, Source, TapPty, TapReader, Verdict};

#[cfg(all(test, unix))]
mod tests {
    use super::unix::*;
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Seen(Arc<Mutex<(Vec<u8>, usize)>>);

    struct Consume(Seen);
    impl Observer for Consume {
        fn observe(&mut self, bytes: &mut [u8]) -> Verdict {
            self.0.0.lock().unwrap().0.extend_from_slice(bytes);
            Verdict::Parsed
        }
        fn consumed(&mut self) {
            self.0.0.lock().unwrap().1 += 1;
        }
    }

    struct Watch(Seen);
    impl Observer for Watch {
        fn observe(&mut self, bytes: &mut [u8]) -> Verdict {
            self.0.0.lock().unwrap().0.extend_from_slice(bytes);
            Verdict::Pass(bytes.len())
        }
    }

    /// An in-band transfer: drops every `#` and moves what is left to the front; takes chunks of `#` only.
    struct Transfer(Seen);
    impl Observer for Transfer {
        fn observe(&mut self, bytes: &mut [u8]) -> Verdict {
            self.0.0.lock().unwrap().0.extend_from_slice(bytes);
            let mut keep = 0;
            for i in 0..bytes.len() {
                if bytes[i] != b'#' {
                    bytes[keep] = bytes[i];
                    keep += 1;
                }
            }
            if keep == 0 {
                Verdict::Taken
            } else {
                Verdict::Pass(keep)
            }
        }
        fn consumed(&mut self) {
            self.0.0.lock().unwrap().1 += 1;
        }
    }

    fn pair() -> (UnixStream, std::fs::File) {
        let (a, b) = UnixStream::pair().unwrap();
        b.set_nonblocking(true).unwrap();
        (a, std::fs::File::from(OwnedFd::from(b)))
    }

    #[test]
    fn a_consuming_observer_never_hands_bytes_to_the_caller() {
        let (mut w, file) = pair();
        let seen = Seen::default();
        let mut r = TapReader::new_for_test(file, Consume(seen.clone()));
        let data = vec![b'x'; 3 * CONSUME_BUDGET + 17];
        let writer = {
            let d = data.clone();
            std::thread::spawn(move || {
                w.write_all(&d).unwrap();
                w
            })
        };
        let mut buf = vec![0u8; 1 << 20];
        let mut calls = 0;
        loop {
            calls += 1;
            match r.read(&mut buf) {
                Ok(n) => panic!("returned {n} bytes to the parser"),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if seen.0.lock().unwrap().0.len() == data.len() {
                        break;
                    }
                    std::thread::yield_now();
                }
                Err(e) => panic!("{e}"),
            }
            assert!(calls < 10_000_000);
        }
        let (bytes, wakeups) = seen.0.lock().unwrap().clone();
        assert_eq!(bytes, data);
        assert!(wakeups >= 1 && wakeups <= calls);
        // End of stream passes through as Ok(0) once nothing was consumed in that call.
        drop(writer.join().unwrap());
        assert_eq!(r.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn a_watching_observer_passes_bytes_on_unchanged() {
        let (mut w, file) = pair();
        let seen = Seen::default();
        let mut r = TapReader::new_for_test(file, Watch(seen.clone()));
        w.write_all(b"hello").unwrap();
        let mut buf = [0u8; 64];
        let n = r.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"hello");
        assert_eq!(seen.0.lock().unwrap().0, b"hello");
        assert_eq!(r.read(&mut buf).unwrap_err().kind(), ErrorKind::WouldBlock);
    }

    #[test]
    fn a_transfer_observer_rewrites_or_takes_chunks_and_yields_at_once() {
        let (mut w, file) = pair();
        let seen = Seen::default();
        let mut r = TapReader::new_for_test(file, Transfer(seen.clone()));
        let mut buf = [0u8; 64];
        // Protocol bytes only: nothing for the parser, and the read yields after this one chunk (no EOF, no loop).
        w.write_all(b"####").unwrap();
        assert_eq!(r.read(&mut buf).unwrap_err().kind(), ErrorKind::WouldBlock);
        assert_eq!(seen.0.lock().unwrap().0, b"####");
        // A chunk that ends a transfer: the text after it is moved to the front and only it reaches the parser.
        w.write_all(b"##$ ").unwrap();
        let n = r.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"$ ");
        // Nothing was parsed by the observer, so no wake-up.
        assert_eq!(seen.0.lock().unwrap().1, 0);
        drop(w);
        assert_eq!(r.read(&mut buf).unwrap(), 0);
    }
}
