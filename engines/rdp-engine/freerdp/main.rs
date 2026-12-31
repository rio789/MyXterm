//! Separate helper for explicitly selected Standard RDP sessions on macOS.
use jettyterm_helper::{Offer, Region};
use jettyterm_rdp::proto::{self, ClipboardMode, Command, ConnectRequest, Event, VERSION};
use jettyterm_rdp::{FailKind, FailPhase, NlaPolicy};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::{CString, c_char, c_void};
use std::io::{self, BufWriter, Write};
use std::ptr::NonNull;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const NAME: &str = "jettyterm-rdp-legacy-engine";
const MAX_SIDE: u16 = 4096;
const MAX_CONTROL: usize = 4 * proto::MAX_STRING;
const PASSWORD_TIMEOUT: Duration = Duration::from_secs(120);
const MOUSE_BUTTONS: [(u16, bool); 5] = [
    (0x1000, false),
    (0x4000, false),
    (0x2000, false),
    (0x0001, true),
    (0x0002, true),
];

unsafe extern "C" {
    fn jetty_legacy_open(
        host: *const c_char,
        port: u16,
        width: u16,
        height: u16,
        user: *mut c_void,
        paint: extern "C" fn(*mut c_void, *const u8, u32, u16, u16),
        username: *const c_char,
        domain: *const c_char,
        login: *mut c_void,
        password: Option<extern "C" fn(*mut c_void, *mut c_void) -> bool>,
        error: *mut u32,
    ) -> *mut c_void;
    fn jetty_legacy_set_password(
        settings: *mut c_void,
        password: *const c_char,
        length: usize,
    ) -> bool;
    fn jetty_legacy_poll(session: *mut c_void, error: *mut u32) -> i32;
    fn jetty_legacy_key(session: *mut c_void, scancode: u16, down: bool);
    fn jetty_legacy_unicode(session: *mut c_void, unit: u16, down: bool);
    fn jetty_legacy_pointer(session: *mut c_void, flags: u16, x: u16, y: u16, extended: bool);
    fn jetty_legacy_sync(session: *mut c_void, flags: u32);
    fn jetty_legacy_close(session: *mut c_void);
}

struct Output {
    pipe: BufWriter<io::StdoutLock<'static>>,
    size: (u16, u16),
    pixels: Vec<u8>,
    visible: bool,
    broken: bool,
}

impl Output {
    fn event(&mut self, event: Event) -> io::Result<()> {
        self.pipe.write_all(&event.encode())?;
        self.pipe.flush()
    }

    fn failure(&mut self, kind: FailKind, phase: FailPhase, message: String) -> io::Result<()> {
        self.event(Event::Failed {
            kind,
            phase,
            message,
        })
    }

    fn paint(&mut self, pixels: &[u8], stride: usize, width: u16, height: u16) -> io::Result<()> {
        let row_bytes = usize::from(width) * 4;
        let resized = self.size != (width, height);
        if resized {
            if self.size == (0, 0) {
                self.event(Event::Connected {
                    width,
                    height,
                    nla: false,
                })?;
            } else {
                self.event(Event::DesktopSize { width, height })?;
            }
            self.size = (width, height);
            self.pixels.resize(row_bytes * usize::from(height), 0);
        }
        let repaint = resized;
        let mut dirty = u16::MAX..0;
        for (y, row) in self.pixels.chunks_exact_mut(row_bytes).enumerate() {
            let start = y * stride;
            let incoming = &pixels[start..start + row_bytes];
            if repaint || row != incoming {
                row.copy_from_slice(incoming);
                dirty.start = dirty.start.min(y as u16);
                dirty.end = y as u16 + 1;
            }
        }
        if self.visible && !dirty.is_empty() {
            self.write_rows(dirty)?;
        }
        Ok(())
    }

    fn write_rows(&mut self, rows: std::ops::Range<u16>) -> io::Result<()> {
        let (width, height) = self.size;
        if width == 0 || rows.is_empty() {
            return Ok(());
        }
        jettyterm_helper::write_region(
            &mut self.pipe,
            proto::tag::RECT,
            &self.pixels,
            usize::from(width) * 4,
            width,
            height,
            Region {
                x: 0,
                y: rows.start,
                width: width.into(),
                height: (rows.end - rows.start).into(),
            },
        )?;
        self.event(Event::FrameEnd)
    }
}

extern "C" fn paint(user: *mut c_void, data: *const u8, stride: u32, width: u16, height: u16) {
    // The C shim calls this synchronously on the session thread. It owns the GDI buffer for the duration of the call.
    let mut out = unsafe { &*user.cast::<RefCell<Output>>() }.borrow_mut();
    let stride = stride as usize;
    let row_bytes = usize::from(width) * 4;
    if out.broken {
        return;
    }
    if data.is_null()
        || !(1..=MAX_SIDE).contains(&width)
        || !(1..=MAX_SIDE).contains(&height)
        || !(row_bytes..=usize::from(MAX_SIDE) * 4).contains(&stride)
    {
        out.broken = true;
        return;
    }
    let len = stride * (usize::from(height) - 1) + row_bytes;
    let pixels = unsafe { std::slice::from_raw_parts(data, len) };
    out.broken = out.paint(pixels, stride, width, height).is_err();
}

struct Session {
    raw: NonNull<c_void>,
    keys: BTreeSet<u16>,
    unicode: BTreeSet<u16>,
    buttons: [bool; 5],
    pointer: (u16, u16),
}

impl Session {
    fn key(&mut self, scancode: u16, down: bool) {
        if down {
            self.keys.insert(scancode);
        } else {
            self.keys.remove(&scancode);
        }
        unsafe { jetty_legacy_key(self.raw.as_ptr(), scancode, down) };
    }

    fn unicode(&mut self, unit: u16, down: bool) {
        if down {
            self.unicode.insert(unit);
        } else {
            self.unicode.remove(&unit);
        }
        unsafe { jetty_legacy_unicode(self.raw.as_ptr(), unit, down) };
    }

    fn pointer(&self, flags: u16, extended: bool) {
        let (x, y) = self.pointer;
        unsafe { jetty_legacy_pointer(self.raw.as_ptr(), flags, x, y, extended) };
    }

    fn button(&mut self, index: usize, down: bool) {
        let (flag, extended) = MOUSE_BUTTONS[index];
        self.buttons[index] = down;
        self.pointer(if down { flag | 0x8000 } else { flag }, extended);
    }

    fn release_all(&mut self) {
        for scancode in std::mem::take(&mut self.keys) {
            unsafe { jetty_legacy_key(self.raw.as_ptr(), scancode, false) };
        }
        for unit in std::mem::take(&mut self.unicode) {
            unsafe { jetty_legacy_unicode(self.raw.as_ptr(), unit, false) };
        }
        for (index, down) in self.buttons.into_iter().enumerate() {
            if down {
                self.button(index, false);
            }
        }
    }

    fn input(&mut self, command: Command, out: &mut Output) -> io::Result<()> {
        match command {
            Command::Key { scancode, down } => self.key(scancode, down),
            Command::Unicode { ch, down } => {
                for &mut unit in ch.encode_utf16(&mut [0; 2]) {
                    self.unicode(unit, down);
                }
            }
            Command::MouseMove { x, y } => {
                self.pointer = (
                    x.min(out.size.0.saturating_sub(1)),
                    y.min(out.size.1.saturating_sub(1)),
                );
                self.pointer(0x0800, false);
            }
            Command::MouseButton { button, down } => self.button(usize::from(button), down),
            Command::Wheel { vertical, units } => {
                let direction = if vertical { 0x0200 } else { 0x0400 };
                self.pointer(
                    direction | ((units.clamp(-255, 255) as u16) & 0x01ff),
                    false,
                );
            }
            Command::SyncLocks { caps, num, scroll } => {
                let flags = u32::from(scroll) | (u32::from(num) << 1) | (u32::from(caps) << 2);
                unsafe { jetty_legacy_sync(self.raw.as_ptr(), flags) };
            }
            Command::ReleaseAll => self.release_all(),
            Command::Visible(visible) => {
                out.visible = visible;
                if visible {
                    out.write_rows(0..out.size.1)?;
                }
            }
            Command::Refresh => out.write_rows(0..out.size.1)?,
            _ => {}
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.release_all();
        unsafe { jetty_legacy_close(self.raw.as_ptr()) };
    }
}

struct Login<'a> {
    output: &'a RefCell<Output>,
    commands: &'a Receiver<Command>,
}

fn wait_for_password(
    commands: &Receiver<Command>,
    nonce: u64,
    cancelled: impl Fn() -> bool,
) -> Option<proto::SecretText> {
    let deadline = Instant::now() + PASSWORD_TIMEOUT;
    while !cancelled() {
        match commands.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Command::Password {
                nonce: reply_nonce,
                secret,
            }) if reply_nonce == nonce && !cancelled() => {
                return Some(secret);
            }
            Ok(Command::Password { .. } | Command::Disconnect) | Err(_) => return None,
            Ok(_) if Instant::now() >= deadline => return None,
            Ok(_) => {}
        }
    }
    None
}

extern "C" fn password(login: *mut c_void, settings: *mut c_void) -> bool {
    // The C shim calls this once on the session thread, within jetty_legacy_open.
    let login = unsafe { &*login.cast::<Login<'_>>() };
    let Some(nonce) = jettyterm_helper::nonce_from(|bytes| {
        rustls::crypto::aws_lc_rs::default_provider()
            .secure_random
            .fill(bytes)
            .map_err(|_| ())
    }) else {
        return false;
    };
    if jettyterm_helper::disconnecting()
        || login
            .output
            .borrow_mut()
            .event(Event::NeedPassword { nonce, nla: false })
            .is_err()
    {
        return false;
    }
    let Some(secret) = wait_for_password(login.commands, nonce, jettyterm_helper::disconnecting)
    else {
        return false;
    };
    let bytes = secret.0.as_bytes();
    if bytes.is_empty() || bytes.len() > proto::MAX_PASSWORD || bytes.contains(&0) {
        return false;
    }
    unsafe { jetty_legacy_set_password(settings, bytes.as_ptr().cast(), bytes.len()) }
}

fn run(output: &RefCell<Output>, commands: Receiver<Command>) -> io::Result<()> {
    if !matches!(commands.recv(), Ok(Command::Hello { version: VERSION })) {
        return Ok(());
    }
    output
        .borrow_mut()
        .event(Event::HelloAck { version: VERSION })?;
    let Ok(Command::Connect(request)) = commands.recv() else {
        return Ok(());
    };
    let ConnectRequest {
        address_host,
        address_port,
        width,
        height,
        ..
    } = *request;
    let host = CString::new(address_host.as_bytes()).ok();
    let Some(host) = host.filter(|_| {
        !address_host.is_empty()
            && !address_host.chars().any(char::is_control)
            && address_port != 0
            && request.policy == NlaPolicy::Prefer
            && request.pin.is_none()
            && (!request.username.is_empty() || request.domain.is_empty())
            && !request.username.chars().any(char::is_control)
            && !request.domain.chars().any(char::is_control)
            && request.clipboard == ClipboardMode::Off
    }) else {
        return output.borrow_mut().failure(
            FailKind::Engine,
            FailPhase::Engine,
            "Invalid legacy RDP request".into(),
        );
    };

    let username = CString::new(request.username).expect("username contains no control characters");
    let domain = CString::new(request.domain).expect("domain contains no control characters");
    let login = Login {
        output,
        commands: &commands,
    };
    let request_password = (!username.as_bytes().is_empty())
        .then_some(password as extern "C" fn(*mut c_void, *mut c_void) -> bool);
    let mut error = 0;
    // The borrowed output stays on this thread and outlives the C session, including its last callback in close.
    let raw = unsafe {
        jetty_legacy_open(
            host.as_ptr(),
            address_port,
            width.clamp(proto::MIN_SIZE, MAX_SIDE) & !1,
            height.clamp(proto::MIN_SIZE, MAX_SIDE),
            std::ptr::from_ref(output).cast_mut().cast(),
            paint,
            username.as_ptr(),
            domain.as_ptr(),
            std::ptr::from_ref(&login).cast_mut().cast(),
            request_password,
            &mut error,
        )
    };
    let Some(raw) = NonNull::new(raw) else {
        let mut out = output.borrow_mut();
        let phase = if out.size == (0, 0) {
            FailPhase::Connect
        } else {
            FailPhase::Session
        };
        return out.failure(
            FailKind::Network,
            phase,
            format!("FreeRDP connection error 0x{error:08X}"),
        );
    };
    let mut session = Session {
        raw,
        keys: BTreeSet::new(),
        unicode: BTreeSet::new(),
        buttons: [false; 5],
        pointer: (0, 0),
    };
    while !output.borrow().broken && !jettyterm_helper::disconnecting() {
        for command in commands.try_iter().take(64) {
            if jettyterm_helper::disconnecting() {
                break;
            }
            session.input(command, &mut output.borrow_mut())?;
        }
        match unsafe { jetty_legacy_poll(raw.as_ptr(), &mut error) } {
            1 => {}
            0 => {
                return output.borrow_mut().event(Event::Closed {
                    reason: "the server closed the connection".into(),
                });
            }
            _ => {
                let mut out = output.borrow_mut();
                let phase = if out.size == (0, 0) {
                    FailPhase::Connect
                } else {
                    FailPhase::Session
                };
                return out.failure(
                    FailKind::Network,
                    phase,
                    format!("FreeRDP session error 0x{error:08X}"),
                );
            }
        }
    }
    Ok(())
}

fn main() {
    jettyterm_helper::start(NAME);
    let (tx, rx) = mpsc::sync_channel(128);
    jettyterm_helper::spawn_commands(
        MAX_CONTROL,
        Command::decode,
        |cmd| matches!(cmd, Command::Disconnect),
        move |cmd| match tx.try_send(cmd) {
            Ok(()) => Offer::Sent,
            Err(mpsc::TrySendError::Full(cmd)) => Offer::Full(cmd),
            Err(mpsc::TrySendError::Disconnected(_)) => Offer::Closed,
        },
        || {},
    );
    let out = RefCell::new(Output {
        pipe: BufWriter::new(io::stdout().lock()),
        size: (0, 0),
        pixels: Vec::new(),
        visible: true,
        broken: false,
    });
    let _ = run(&out, rx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroize::Zeroizing;

    fn reply(nonce: u64) -> Command {
        Command::Password {
            nonce,
            secret: proto::SecretText(Zeroizing::new("test password".into())),
        }
    }

    #[test]
    fn password_wait_requires_a_matching_reply_and_live_attempt() {
        let (tx, rx) = mpsc::channel();
        tx.send(reply(1)).unwrap();
        assert!(wait_for_password(&rx, 1, || false).is_some());
        tx.send(reply(2)).unwrap();
        assert!(wait_for_password(&rx, 1, || false).is_none());
        tx.send(reply(1)).unwrap();
        assert!(wait_for_password(&rx, 1, || true).is_none());
        let (tx, rx) = mpsc::channel();
        tx.send(Command::Disconnect).unwrap();
        assert!(wait_for_password(&rx, 1, || false).is_none());
    }
}
