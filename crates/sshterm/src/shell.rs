//! An engine `Shell` as a terminal [`Stream`]: the tab's `Session::spawn_stream` runs [`stream_spec`]'s `connect` on
//! its reader thread, which drives the connect on the shared runtime, then reads with `block_on`. The session's writer
//! thread writes and resizes the same way. `close` (tab closed, from the UI thread) never blocks: it raises a flag
//! that wakes a pending read and drops the connection, whose `Drop` disconnects every hop on the runtime.

use crate::Target;
use crate::broker::{NoteAction, NoteLevel, Step, UiBroker};
use crate::files::EngineLink;
use bytes::Bytes;
use jettyterm_ssh::{
    ChannelCloseReason, ChannelEvent, ChannelReader, ChannelWriter, Connection, HopLabel, Pty,
    X11Forwarding, X11Mode, X11Outcome, X11Status,
};
use jettyterm_terminal::{Size, Stream, StreamControl, StreamSpec};
use std::io::{self, ErrorKind, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::watch;

/// Builds the stream for one SSH tab. `initial` is the PTY size requested with the shell; the session sends the real
/// grid size right after connecting.
pub fn stream_spec(target: &Target, broker: Arc<UiBroker>, initial: (u16, u16)) -> StreamSpec {
    stream_spec_linked(target, broker, initial, EngineLink::default())
}

/// [`stream_spec`], plus `link`: filled once the shell is open and ended when the connection goes (connect failed,
/// shell ended, tab closed), so the tab's Files panel can open SFTP on the same connection.
pub fn stream_spec_linked(
    target: &Target,
    broker: Arc<UiBroker>,
    initial: (u16, u16),
    link: EngineLink,
) -> StreamSpec {
    let label = target.label();
    stream_spec_with_banners(
        target,
        broker,
        initial,
        link,
        format!("Connecting to {label} (built-in SSH)…"),
        connected_line,
    )
}

/// Lets a front end supply its own connection messages while keeping them separate from remote shell output.
pub fn stream_spec_with_banners(
    target: &Target,
    broker: Arc<UiBroker>,
    initial: (u16, u16),
    link: EngineLink,
    connecting: String,
    connected: impl FnOnce(&Connection) -> String + Send + 'static,
) -> StreamSpec {
    let config = target.connect_config();
    let term = target.term.clone();
    let x11 = target.x11;
    let hop_count = target.jumps.len() + 1;
    let target_label = HopLabel {
        index: hop_count - 1,
        count: hop_count,
        host: target.hop.host.clone(),
        port: target.hop.port,
        user: target.hop.user.clone(),
    };
    StreamSpec {
        connecting: Some(connecting),
        connect: Box::new(move || {
            // Whatever ends this closure early (error, cancel) ends the link too; `Ctl` takes over once connected.
            let guard = EndOnDrop(Some(link.clone()));
            let rt = crate::runtime()?;
            // Detection on this (the session's reader) thread: it may probe localhost:6000 on Windows.
            let x11 = x11.map(|mode| x11_forwarding(mode, &broker));
            let b = broker.clone();
            let opened = rt.block_on(async move {
                let conn = tokio::select! {
                    r = jettyterm_ssh::connect(config, b.clone()) => r,
                    () = b.pane_closed() => return Err(io::Error::new(ErrorKind::Interrupted, "cancelled: the tab was closed")),
                };
                let conn = match conn {
                    Ok(c) => c,
                    Err(e) => {
                        b.failed(&e);
                        return Err(io::Error::other(e.to_string()));
                    }
                };
                b.progress(target_label, Step::OpeningShell);
                let pty = Pty::new(term, u32::from(initial.0), u32::from(initial.1));
                let shell = tokio::select! {
                    r = open_shell(&conn, pty, x11, &b) => r,
                    () = b.pane_closed() => return Err(io::Error::new(ErrorKind::Interrupted, "cancelled: the tab was closed")),
                };
                match shell {
                    Ok(s) => Ok((conn, s)),
                    Err(e) => {
                        b.failed(&e);
                        Err(io::Error::other(format!("couldn't open a shell: {e}")))
                    }
                }
            })?;
            let (conn, shell) = opened;
            let conn = Arc::new(conn);
            broker.connected(&conn);
            let banner = connected(&conn);
            let (reader, writer) = shell.split();
            let writer = Arc::new(writer);
            let (close_tx, close_rx) = watch::channel(false);
            let ctl = Arc::new(Ctl {
                rt: rt.handle().clone(),
                writer: writer.clone(),
                conn: Mutex::new(Some(conn.clone())),
                close: close_tx,
                read_timeout: Mutex::new(None),
                link: link.clone(),
            });
            link.set_up(&conn, rt.handle().clone());
            drop(conn); // the control holds the only strong reference
            guard.disarm();
            Ok(Stream {
                reader: Box::new(ShellRead {
                    rx: reader,
                    rt: rt.handle().clone(),
                    ctl: ctl.clone(),
                    close: close_rx,
                    cur: Bytes::new(),
                    exit: None,
                }),
                writer: Box::new(ShellWrite {
                    tx: writer,
                    rt: rt.handle().clone(),
                }),
                control: ctl,
                banner: Some(banner),
            })
        }),
    }
}

/// Why X11 forwarding can't be used, and whether starting XQuartz would fix it.
struct X11Unavailable {
    reason: String,
    start_xquartz: bool,
}

/// What X11 forwarding will use, or why it can't (reported as a note; the session connects anyway).
fn x11_forwarding(mode: X11Mode, broker: &Arc<UiBroker>) -> Result<X11Forwarding, X11Unavailable> {
    match jettyterm_ssh::x11::detect::detect(true) {
        X11Status::Available { display, .. } => {
            let mut f = X11Forwarding::new(mode, display);
            let weak = Arc::downgrade(broker);
            f.notify = Some(Arc::new(move |text| {
                if let Some(b) = weak.upgrade() {
                    b.note(NoteLevel::Warn, text);
                }
            }));
            Ok(f)
        }
        X11Status::Unavailable {
            reason,
            can_start_xquartz,
        } => Err(X11Unavailable {
            reason,
            start_xquartz: can_start_xquartz,
        }),
    }
}

/// Opens the shell, with X11 forwarding when the session asks for it. X11 problems become a note, never a failure.
async fn open_shell(
    conn: &Connection,
    pty: Pty,
    x11: Option<Result<X11Forwarding, X11Unavailable>>,
    b: &UiBroker,
) -> jettyterm_ssh::Result<jettyterm_ssh::Shell> {
    match x11 {
        None => conn.open_shell(pty).await,
        Some(Err(why)) => {
            let action = why.start_xquartz.then_some(NoteAction::StartXQuartz);
            b.note_with(
                NoteLevel::Warn,
                X11Outcome::Unavailable(why.reason).line(),
                action,
            );
            conn.open_shell(pty).await
        }
        Some(Ok(f)) => {
            let (shell, outcome) = conn.open_shell_x11(pty, &f).await?;
            let level = match &outcome {
                X11Outcome::Active {
                    cookie: true,
                    remote_display: false,
                    ..
                } => NoteLevel::Info,
                _ => NoteLevel::Warn,
            };
            b.note(level, outcome.line());
            Ok(shell)
        }
    }
}

/// "Connected to db (ssh-ed25519 SHA256:…, known host); signed in with publickey." Our text, from verified data.
fn connected_line(conn: &Connection) -> String {
    let Some(t) = conn.hops().last() else {
        return "Connected.".into();
    };
    let trust = if t.host_key_status == jettyterm_ssh::HostKeyStatus::Known {
        "known host"
    } else {
        "trusted on this connection"
    };
    let via = if conn.hops().len() > 1 {
        format!(" through {} jump host(s)", conn.hops().len() - 1)
    } else {
        String::new()
    };
    format!(
        "Connected to {}@{}{via} ({} {}, {trust}); signed in with {}.",
        t.label.user,
        t.label.host,
        t.host_key.algorithm(),
        t.host_key.fingerprint(),
        t.authenticated_with
    )
}

struct Ctl {
    rt: Handle,
    writer: Arc<ChannelWriter>,
    /// The only strong reference: the Files panel's link holds a `Weak`, so closing the tab closes everything.
    conn: Mutex<Option<Arc<Connection>>>,
    close: watch::Sender<bool>,
    read_timeout: Mutex<Option<Duration>>,
    link: EngineLink,
}

/// Ends the link if connecting never completes.
struct EndOnDrop(Option<EngineLink>);

impl EndOnDrop {
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        if let Some(l) = self.0.take() {
            l.end("the connection couldn't be opened");
        }
    }
}

impl Drop for Ctl {
    fn drop(&mut self) {
        self.link.end("the terminal session ended");
    }
}

impl Ctl {
    /// Why the transport ended, if it did (keepalive timeout, server gone).
    fn transport_reason(&self) -> Option<String> {
        let fut = {
            let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
            let c = conn.as_ref()?;
            if !c.is_closed() {
                return None;
            }
            c.closed()
        };
        self.rt
            .block_on(async { tokio::time::timeout(Duration::from_millis(200), fut).await })
            .ok()
    }
}

impl StreamControl for Ctl {
    fn resize(&self, size: Size) {
        // Runs on the session's writer thread. A failure means the channel is gone; the reader reports it.
        let w = self.writer.clone();
        let _ = self
            .rt
            .block_on(async move { w.resize(u32::from(size.cols), u32::from(size.rows)).await });
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) {
        *self.read_timeout.lock().unwrap_or_else(|p| p.into_inner()) = timeout;
    }

    fn close(&self) {
        // Never blocks: wake the reader, then drop the connection (its Drop disconnects on the runtime).
        self.close.send_replace(true);
        self.link.end("the terminal session ended");
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner()).take();
        drop(conn);
    }
}

enum Got {
    Event(Option<ChannelEvent>),
    Closed,
    TimedOut,
}

struct ShellRead {
    rx: ChannelReader,
    rt: Handle,
    ctl: Arc<Ctl>,
    close: watch::Receiver<bool>,
    cur: Bytes,
    exit: Option<String>,
}

impl Read for ShellRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if !self.cur.is_empty() {
                let n = self.cur.len().min(buf.len());
                buf[..n].copy_from_slice(&self.cur.split_to(n));
                return Ok(n);
            }
            let timeout = *self
                .ctl
                .read_timeout
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let (rx, close) = (&mut self.rx, &mut self.close);
            let got = self.rt.block_on(async move {
                let sleep = async {
                    match timeout {
                        Some(t) => tokio::time::sleep(t).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    ev = rx.recv() => Got::Event(ev),
                    _ = close.wait_for(|c| *c) => Got::Closed,
                    () = sleep => Got::TimedOut,
                }
            });
            match got {
                Got::Closed => return Ok(0),
                Got::TimedOut => return Err(ErrorKind::TimedOut.into()),
                Got::Event(Some(ChannelEvent::Data(d) | ChannelEvent::Stderr(d))) => self.cur = d,
                Got::Event(Some(ChannelEvent::ExitStatus(s))) => {
                    self.exit = Some(format!("the remote shell exited with status {s}"));
                }
                Got::Event(Some(ChannelEvent::ExitSignal { signal, .. })) => {
                    self.exit = Some(format!("the remote shell was killed by {signal}"));
                }
                Got::Event(Some(ChannelEvent::Eof)) => {}
                Got::Event(None) => {
                    if let Some(why) = self
                        .rx
                        .close_reason()
                        .as_ref()
                        .and_then(ChannelCloseReason::describe)
                    {
                        return Err(io::Error::other(format!("shell: {why}")));
                    }
                    if let Some(e) = self.exit.take() {
                        return Err(io::Error::other(e));
                    }
                    if let Some(r) = self.ctl.transport_reason() {
                        return Err(io::Error::other(format!("connection lost: {r}")));
                    }
                    return Ok(0);
                }
            }
        }
    }
}

struct ShellWrite {
    tx: Arc<ChannelWriter>,
    rt: Handle,
}

impl Write for ShellWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let tx = self.tx.clone();
        self.rt
            .block_on(async move { tx.write(buf).await })
            .map_err(|e| io::Error::new(ErrorKind::BrokenPipe, e.to_string()))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
