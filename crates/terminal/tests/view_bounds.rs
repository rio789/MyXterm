//! The view never reads outside the grid (REG-066, REG-067): output that pushes alacritty's view offset past the
//! scrollback, and a find match left outside the grid by a resize. A real stream [`Session`] fed from memory.

use jettyterm_terminal::export::Scope;
use jettyterm_terminal::{NoControl, Palette, SearchOptions, Session, Size, Stream, StreamSpec};
use std::io::{self, Read};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Progress {
    /// (bytes handed to the parser, bytes certainly parsed)
    state: Mutex<(u64, u64)>,
    cond: Condvar,
}

/// The stream reader parses a chunk completely, and lets go of the terminal lock, before it reads again: when
/// `read` is called with nothing left, everything handed out so far has been parsed.
struct MemReader {
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    progress: Arc<Progress>,
}

impl Read for MemReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            {
                let mut s = self.progress.state.lock().unwrap();
                s.1 = s.0;
                self.progress.cond.notify_all();
            }
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(b) => {
                    self.buf = b;
                    self.pos = 0;
                }
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        self.progress.state.lock().unwrap().0 += n as u64;
        Ok(n)
    }
}

struct Mem {
    session: Session,
    tx: Sender<Vec<u8>>,
    sent: u64,
    progress: Arc<Progress>,
}

fn size(cols: u16, rows: u16) -> Size {
    Size {
        cols,
        rows,
        cell_width: 8,
        cell_height: 16,
    }
}

impl Mem {
    fn open(cols: u16, rows: u16) -> Mem {
        let (tx, rx) = channel();
        let progress = Arc::new(Progress::default());
        let reader = MemReader {
            rx,
            buf: Vec::new(),
            pos: 0,
            progress: progress.clone(),
        };
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(Stream {
                    reader: Box::new(reader),
                    writer: Box::new(io::sink()),
                    control: Arc::new(NoControl),
                    banner: None,
                })
            }),
        };
        let session =
            Session::spawn_stream(spec, size(cols, rows), |_| {}).expect("stream session");
        Mem {
            session,
            tx,
            sent: 0,
            progress,
        }
    }

    /// Sends `bytes` and waits until they are parsed.
    fn write(&mut self, bytes: &[u8]) {
        self.sent += bytes.len() as u64;
        self.tx.send(bytes.to_vec()).expect("reader alive");
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut s = self.progress.state.lock().unwrap();
        while s.1 < self.sent {
            assert!(Instant::now() < deadline, "parser timed out");
            s = self
                .progress
                .cond
                .wait_timeout(s, Duration::from_millis(50))
                .unwrap()
                .0;
        }
    }
}

/// Everything a frame or a user action reads from the view.
fn read_the_view(s: &Session, cols: u16, rows: u16) {
    let palette = Palette::default();
    let snap = s.snapshot(&palette);
    assert!(
        snap.display_offset <= snap.history,
        "view offset {} past the scrollback {}",
        snap.display_offset,
        snap.history
    );
    assert_eq!(snap.lines.len(), usize::from(rows));
    let _ = s.capture_source().capture(Scope::Screen, &palette);
    let _ = s.visible_links();
    for row in 0..rows {
        let _ = s.link_at(0, row);
        let _ = s.link_at(cols - 1, row);
    }
    let _ = s.find("line", SearchOptions::default());
    let _ = s.find_step(true);
    let _ = s.find_step(false);
    s.find_clear();
    let _ = s.jump_prompt(true);
    let _ = s.jump_prompt(false);
}

/// REG-066 (BUG-003).
#[test]
fn a_region_scroll_while_scrolled_back_leaves_every_view_read_inside_the_grid() {
    let (cols, rows) = (20, 10);
    for scroll in [
        // SU inside a region that doesn't start at the top row.
        &b"\x1b[3;10r\x1b[5S\x1b[r"[..],
        // Line feeds at the bottom of such a region.
        &b"\x1b[3;10r\x1b[10;1H\n\n\n\n\n\n\n\x1b[r"[..],
        // Many times over, far past any scrollback.
        &b"\x1b[2;10r\x1b[500S\x1b[500S\x1b[500S\x1b[r"[..],
    ] {
        let mut m = Mem::open(cols, rows);
        m.write("line\r\n".repeat(14).as_bytes());
        m.session.scroll(1000);
        let before = m.session.snapshot(&Palette::default());
        assert!(before.display_offset > 0, "scrolled back");
        assert_eq!(before.display_offset, before.history, "at the oldest line");
        m.write(scroll);
        read_the_view(&m.session, cols, rows);
        // And again after more plain output and a scroll in each direction.
        m.write(b"more\r\n");
        m.session.scroll(1000);
        read_the_view(&m.session, cols, rows);
        m.session.scroll(-3);
        read_the_view(&m.session, cols, rows);
    }
}

/// REG-067 (BUG-004).
#[test]
fn find_next_after_a_resize_starts_again_instead_of_reading_outside_the_grid() {
    // Narrower: the current match's column no longer exists.
    let mut m = Mem::open(80, 10);
    for i in 0..40 {
        m.write(format!("{:<70}needle{i}\r\n", "x").as_bytes());
    }
    let status = m
        .session
        .find("needle", SearchOptions::default())
        .expect("valid query");
    assert!(status.total > 0);
    for _ in 0..5 {
        assert!(m.session.find_step(true).is_some());
    }
    m.session.resize(size(20, 10));
    for older in [true, false, true] {
        let _ = m.session.find_step(older);
        let _ = m.session.snapshot(&Palette::default());
    }

    // Wider: wrapped rows join, the scrollback shrinks, and the oldest match's line no longer exists.
    let mut m = Mem::open(10, 5);
    for i in 0..60 {
        m.write(format!("{:<35}needle{i}\r\n", "y").as_bytes());
    }
    m.session
        .find("needle", SearchOptions::default())
        .expect("valid query");
    for _ in 0..58 {
        assert!(m.session.find_step(true).is_some());
    }
    m.session.resize(size(200, 5));
    for older in [true, false, true] {
        let _ = m.session.find_step(older);
        let _ = m.session.snapshot(&Palette::default());
    }
    // The find still works after starting over.
    assert!(m.session.find_step(true).is_some());
}
