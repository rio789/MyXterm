//! A VNC session in a MyXterm tab (PROTO-004, ADR-0014 step 5, design review VNC-UI-R4). The RFB bytes are parsed
//! by the separate `jettyterm-vnc-engine` process; this view only shows what `jettyterm_vnc::Session` let through and
//! asks the user what `jettyterm_vnc::policy` says to ask. The pane's drawing, capture and strip pieces are shared with
//! the RDP tab (`remote_view`).
//!
//! The order of a connection, as the user sees it: (PROD only: a start card that needs two presses) → connecting →
//! (confirmation for an explicit retry without TLS or use of OS Kerberos) →
//! (a certificate the system does not trust: the trust card; a changed pinned certificate: a hard stop) →
//! (a password card) → the desktop. PROD never connects without TLS and opens view-only. A failure is a card in
//! MyXterm's words, with what the server said under Details.

#[cfg(target_os = "macos")]
mod files;

use crate::i18n::text as tr;
use crate::remote_view::capture::{is_release_chord, mods, os_reserved, plain_tab};
use crate::remote_view::chrome;
#[cfg(test)]
use crate::remote_view::tiles::tile_image;
use crate::remote_view::tiles::{self, Tile};
use crate::remote_view::toolbar::{self, Shortcut, ToolbarAction};
use crate::remote_view::viewport::Scroll;
use crate::secure_input::SecureInput;
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::toasts::ToastLevel;
use crate::workspace::{ButtonKind, Workspace};
use gpui::{
    App, Bounds, Context, ElementInputHandler, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, KeyDownEvent, KeyUpEvent, Keystroke, ModifiersChangedEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderImage, Role, ScrollDelta,
    ScrollEvent, Subscription, Task, UTF16Selection, Window, canvas, div, prelude::*, px,
    size as gsize,
};
use jettyterm_remote_display::framebuffer::Rect;
use jettyterm_remote_display::supervisor::Update;
use jettyterm_sessions::{Entry, VNC_PORT};
use jettyterm_tlstrust::{CertInfo, CertPin};
use jettyterm_vnc::input::{Keyboard, Mouse, button as mouse_button, is_text_key};
use jettyterm_vnc::policy::{self, Button, Card, CardKind, Narrowed, Question};
use jettyterm_vnc::proto::{
    Auth, CredentialKind, DEFAULT_MAX_PIXELS, Event, FailKind, MAX_CLIPBOARD_TEXT, MAX_PIXELS,
    MAX_SIDE, Quality, Request, Secret, Stage, Transport, security,
};
use jettyterm_vnc::records::{Records, Word, pin_scope, via_host};
use jettyterm_vnc::sequence::{Route, Sequence};
use jettyterm_vnc::session::{Pipe, Session};
use std::cell::Cell;
use std::fs::{self, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long the first press of a PROD confirmation stays armed.
const ARM: Duration = Duration::from_secs(5);
/// The slot of a card's Details toggle (the last Tab stop when the card has a detail).
const DETAILS: usize = 7;
/// The bell plate shows this long, at most once per this interval (no animation: reduced motion is respected).
const BELL: Duration = Duration::from_millis(1500);
/// The line on a card whose restarted attempt asked a different question (review VNC-VIEW-R1 M2).
const ASKS_ELSE: &str = "The server now asks for something else.";
const STANDARD_COPY_WINDOW: Duration = Duration::from_secs(2);
const APPLE_COPY_DELAY: Duration = Duration::from_millis(150);
const LOGIN_LOG_LIMIT: u64 = 1024 * 1024;

fn append_login_log(line: std::fmt::Arguments<'_>, cx: &Context<VncView>) -> io::Result<()> {
    let Some(dir) = jettyterm_paths::logs_dir() else {
        return Ok(());
    };
    fs::create_dir_all(&dir)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("vnc-login.log"))?;
    if file.metadata()?.len() >= LOGIN_LOG_LIMIT {
        file.set_len(0)?;
    }
    let time_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let tab = cx.entity_id();
    file.write_all(format!("unix_ms={time_ms} tab={tab:?} {line}\n").as_bytes())
}

/// The per-host record of which identities used TLS, next to the pins. None in demo mode (nothing is written).
pub(crate) fn records_path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    jettyterm_sessions::data_dir().map(|d| d.join("vnc_security.txt"))
}

fn pins_path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    jettyterm_sessions::data_dir().map(|d| d.join("cert_pins.txt"))
}

/// What MyXterm remembers about a VNC identity's TLS, for the session editor (VNC-UI-R4 B2, M2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TlsKnown {
    /// The record says `tls`.
    pub tls: bool,
    /// The record says `plain-ok`.
    pub plain_ok: bool,
    /// A certificate is pinned.
    pub pinned: bool,
    /// The record or pin file can't be read (the tab connects to nothing; the editor says so).
    pub unreadable: bool,
}

impl TlsKnown {
    /// Something "Forget TLS record…" would remove.
    pub fn any(&self) -> bool {
        self.tls || self.plain_ok || self.pinned
    }
}

/// What is recorded for the identity `(via, host, port)`; `via` is the tunnel's SSH `host:port`
/// ([`jettyterm_vnc::records::via_addr`]), `None` for a direct route (review VNC-TUNNEL-R1 B2).
pub(crate) fn tls_known(via: Option<&str>, host: &str, port: u16) -> TlsKnown {
    tls_known_in(
        records_path().as_deref(),
        pins_path().as_deref(),
        via,
        host,
        port,
    )
}

fn tls_known_in(
    records: Option<&std::path::Path>,
    pins: Option<&std::path::Path>,
    via: Option<&str>,
    host: &str,
    port: u16,
) -> TlsKnown {
    let mut k = TlsKnown::default();
    let Some(scope) = pin_scope(via) else {
        // A via that can't be keyed: nothing can be told about it, so nothing is assumed.
        k.unreadable = true;
        return k;
    };
    if let Some(p) = records {
        match Records::open(p).map(|r| r.lookup(via, host, port)) {
            Ok(Ok(w)) => {
                k.tls = w == Some(Word::Tls);
                k.plain_ok = w == Some(Word::PlainOk);
            }
            _ => k.unreadable = true,
        }
    }
    if let Some(p) = pins {
        match crate::rdp_view::pin_in_scope(p, &scope, host, port) {
            Ok(pin) => k.pinned = pin.is_some(),
            Err(_) => k.unreadable = true,
        }
    }
    k
}

/// "Forget TLS record…": removes the identity's record word (and its damaged lines) and its VNC pin, for exactly
/// this via; another tunnel to the same target keeps its own. Never for PROD (the editor doesn't offer it).
pub(crate) fn forget_tls(via: Option<&str>, host: &str, port: u16) -> Result<(), String> {
    forget_tls_in(
        records_path().as_deref(),
        pins_path().as_deref(),
        via,
        host,
        port,
    )
}

fn forget_tls_in(
    records: Option<&std::path::Path>,
    pins: Option<&std::path::Path>,
    via: Option<&str>,
    host: &str,
    port: u16,
) -> Result<(), String> {
    let scope = pin_scope(via).ok_or("the SSH tunnel's host can't be part of a record")?;
    if let Some(p) = records {
        Records::open(p)
            .and_then(|mut r| r.forget(via, host, port))
            .map_err(|e| format!("the TLS record couldn't be changed: {e}"))?;
    }
    if let Some(p) = pins {
        jettyterm_tlstrust::pins::PinStore::open(p)
            .and_then(|mut s| s.remove(&scope, host, port))
            .map_err(|e| format!("the trusted certificate couldn't be removed: {e}"))?;
    }
    Ok(())
}

/// The host never elides below this many characters.
const HOST_MIN_CHARS: f32 = 12.0;

/// What the stage of a connection is called on the connecting card and in the strip.
fn stage_text(s: Stage, cx: &App) -> String {
    match s {
        Stage::Connecting => tr(cx, "vnc-stage-connecting", "Connecting…"),
        Stage::Negotiating => tr(cx, "vnc-stage-negotiating", "Agreeing on security…"),
        Stage::Tls => tr(cx, "vnc-stage-tls", "Starting TLS…"),
        Stage::Authenticating => tr(cx, "vnc-stage-auth", "Signing in…"),
        Stage::Initializing => tr(cx, "vnc-stage-opening", "Opening the desktop…"),
    }
}

/// The helper's exit as a card body (the title already names the engine): "It stopped unexpectedly (<status>)."
fn engine_stopped_text(why: Option<&str>) -> String {
    let status = why
        .map(|w| {
            let w = w
                .strip_prefix("the VNC engine stopped:")
                .or_else(|| w.strip_prefix("the VNC engine exited unexpectedly"))
                .unwrap_or(w)
                .trim();
            w.strip_prefix('(')
                .and_then(|x| x.strip_suffix(')'))
                .unwrap_or(w)
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty());
    match status {
        Some(s) => format!("It stopped unexpectedly ({s})."),
        None => "It stopped unexpectedly.".into(),
    }
}

/// The buttons a card shows on this tab: never a way around the policy for PROD (review VNC-VIEW-R1 M1), also for
/// a card that was built before the tab became PROD.
fn card_buttons(prod: bool, card: &Card) -> Vec<Button> {
    let shown: Vec<Button> = card
        .buttons
        .iter()
        .copied()
        .filter(|b| !(prod && matches!(b, Button::SystemClient | Button::ConnectWithoutTls)))
        .collect();
    if shown.is_empty() {
        vec![Button::Close]
    } else {
        shown
    }
}

/// The first 4 bytes of a fingerprint in hex, for the password card's transport line.
fn short_fingerprint(sha: &[u8; 32]) -> String {
    sha[..4].iter().map(|b| format!("{b:02X}")).collect()
}

#[derive(Clone, Debug)]
enum Phase {
    /// Not dialled yet. A non-PROD tab dials when it is first shown; PROD waits for the start card.
    Start,
    Connecting(Stage),
    /// No TLS on a direct route and no `plain-ok` record: nothing is sent until the user answers.
    Unencrypted,
    Password(CredentialKind),
    AppleSessionChoice {
        nonce: u64,
        share: bool,
        separate: bool,
    },
    AppleSessionSubmitted,
    AppleSessionWaiting,
    Trust(Box<CertInfo>),
    Changed {
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    },
    Connected,
    Ended {
        card: Card,
        /// Text from the server (a failure reason), shown only under Details.
        detail: Option<String>,
    },
}

/// How an attempt starts.
enum Attempt {
    /// Connect, Reconnect, the first show: the request from the policy. `arm`: the start card's press, which on
    /// PROD only arms the first time.
    New { arm: bool },
    /// A card answered after the server stopped waiting: this attempt's request again, its answers given once.
    Again,
    /// "Trust once" or "Always trust for this host and port": the request `Sequence::retry_trusting` built.
    Trusting(Request),
    /// "Connect without TLS…": the request `Sequence::retry_without_tls` built. It never writes a record.
    WithoutTls(Request),
}

/// What the shown card says about the server. Kept in the view, so a card the helper ended under keeps its facts
/// (review VNC-VIEW-R1 M2).
#[derive(Clone, Copy, Debug, Default)]
struct Facts {
    minor: u8,
    chosen: Option<u8>,
    unencrypted: bool,
    auth: Option<Auth>,
    /// The attempt's request pinned a certificate.
    pinned: bool,
}

/// Tests: makes a fake helper for a request (`None`: as if the engine were not installed).
#[cfg(test)]
pub(crate) type FakeDial = Rc<dyn Fn(&Request) -> Option<Box<dyn Pipe>>>;

/// Starts the helper for a request: the VNC engine next to the app, or (tests) a fake pipe.
enum Dial {
    Engine,
    #[cfg(test)]
    Fake(FakeDial),
}

/// What a PROD confirmation's first press armed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Armed {
    Connect,
    Control,
    CtrlAltDel,
}

pub enum VncEvent {
    StatusChanged,
    #[cfg(target_os = "macos")]
    FileProgress(Option<String>),
    Notice(crate::workspace::toasts::ToastLevel, String),
    /// Open the session in the system VNC app.
    OpenInSystemClient(Box<Entry>),
    /// Open the session editor.
    EditSession(String),
    /// Close this tab (through the workspace's close, which asks for a live session).
    Close,
}

pub struct VncView {
    /// The saved session as it is now (the editor's changes arrive through [`Self::set_entry`]).
    entry: Entry,
    /// The identity of the current attempt; a new attempt takes it from `entry` again.
    host: String,
    port: u16,
    /// The tunnel's SSH session as `host:port` (review VNC-TUNNEL-R1 B2), part of the identity for the pin, the
    /// record and the cards; `None` on a direct route. Read at a new attempt and kept for retries like `host`.
    via: Option<String>,
    /// How this attempt reaches the server (review VNC-TUNNEL-R1 B1), from `via` and `host`.
    path: policy::Path,
    prod: bool,
    focus: FocusHandle,
    phase: Phase,
    session: Option<Session<Box<dyn Pipe>>>,
    dial: Dial,
    records_file: Option<PathBuf>,
    pins_file: Option<PathBuf>,
    /// Why this attempt's allowed set is narrowed, for the cards.
    narrowed: Narrowed,
    /// The record for this identity when the attempt started.
    record: Option<Word>,
    /// This attempt came from "Connect without TLS…": no record is written and the card has no tick (review
    /// VNC-VIEW-R1 M3). Cleared by a new attempt.
    no_record: bool,
    /// The certificate this connection verified (TLS only).
    verified: Option<[u8; 32]>,
    /// The next attempt with the larger desktop limit ("Reconnect once with the larger limit").
    larger_once: bool,
    /// The request "Trust" or "Connect without TLS…" starts, prepared when the card came.
    retry: Option<Request>,
    /// The current attempt's request (a restart after the server stopped waiting sends it again).
    request: Option<Request>,
    /// The card's answer restarts the connection at the next frame (it needs the window).
    pending_restart: bool,
    /// A card outlived the server's wait (VNC-UI-R4 M5): the question it asked. The answer starts a new attempt,
    /// which is answered by itself once if it asks exactly the same.
    stopped_waiting: Option<Question>,
    /// The answers the restarted attempt gives by itself, each once (review VNC-VIEW-R1 M2).
    answer_go: Option<Question>,
    answer_password: Option<Question>,
    /// The security confirmation this attempt answered (carried into a restart from the password card).
    answered_go: Option<Question>,
    /// This attempt is a restart after the server stopped waiting: another stop ends with the normal card.
    restarted: bool,
    /// The question the shown card asks.
    asking: Option<Question>,
    facts: Facts,
    user: gpui::Entity<TextInput>,
    editor_password: Option<jettyterm_ssh::Secret>,
    vault_task: Option<gpui::Task<()>>,
    submitted_password: Option<CredentialKind>,
    /// A username/password pair offered to this VNC connection. SFTP can use it only after VNC connects.
    sftp_login: Option<(Secret, Secret)>,
    #[cfg(test)]
    test_vault: Option<crate::credentials_view::Store>,
    password: gpui::Entity<SecureInput>,
    card_error: Option<String>,
    /// A neutral line on the card ([`ASKS_ELSE`]).
    card_note: Option<&'static str>,
    /// Focus the card's default stop at the next frame.
    focus_card: bool,
    /// The card buttons' focus handles, in order (Tab cycles them), then the tick and the Details toggle.
    stops: Vec<FocusHandle>,
    /// How many of `stops` the shown card's buttons use.
    stop_count: Cell<usize>,
    details_open: bool,
    keyboard: Keyboard,
    mouse: Mouse,
    mouse_buttons: u8,
    captured: bool,
    /// PROD opens view-only; turning it off there is a confirmed step. Every tab can turn it on.
    view_only: bool,
    armed: Option<(Armed, Instant)>,
    toolbar_pinned: bool,
    toolbar_visible: bool,
    toolbar_slide: toolbar::Slide,
    toolbar_drag_focus: FocusHandle,
    toolbar_pending: bool,
    toolbar_reveal_generation: u64,
    toolbar_menu: Option<toolbar::Menu>,
    toolbar_zoom: Option<u16>,
    viewport_scroll: Scroll,
    toolbar_position: (f32, f32),
    toolbar_hit_areas: toolbar::HitAreas,
    toolbar_drag_pointer: Option<(f32, f32)>,
    quality: Quality,
    visible: bool,
    shown_once: bool,
    remote: (u16, u16),
    tiles: Vec<Tile>,
    retired: Vec<Arc<RenderImage>>,
    generation: u64,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// An input-method composition in progress.
    marked: Option<String>,
    notice: Option<(String, bool)>,
    cut_text_noted: bool,
    #[cfg(target_os = "macos")]
    files: files::Files,
    /// Remote clipboard text stays in the session until the user explicitly copies it locally.
    remote_clipboard_text: Option<String>,
    clipboard_utf8: bool,
    apple_clipboard_fetch: bool,
    apple_clipboard_pending: Option<ClipboardFetch>,
    apple_copy_task: Option<Task<()>>,
    standard_copy_pending: Option<(Instant, Option<gpui::ClipboardItem>)>,
    // Avoid pushing stale local text back into the same remote clipboard after a remote copy.
    remote_copy_local_hash: Option<u64>,
    bell: Option<Instant>,
    wake: futures::channel::mpsc::UnboundedSender<()>,
    drain: futures::channel::mpsc::UnboundedSender<()>,
    _wake_task: Task<()>,
    _drain_task: Task<()>,
    _subs: Vec<Subscription>,
    #[cfg(test)]
    pub(crate) sent_for_test: Vec<String>,
}

enum ClipboardFetch {
    Manual,
    AfterCopy(Option<gpui::ClipboardItem>),
}

fn clipboard_text_hash(text: Option<&str>) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn shift_primary(key: &Keystroke) -> bool {
    let modifiers = mods(&key.modifiers);
    let primary_only = if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control
    } else {
        modifiers.control && !modifiers.platform
    };
    primary_only && modifiers.shift && !modifiers.alt
}

impl EventEmitter<VncEvent> for VncView {}

impl Focusable for VncView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The manual sign-in field can use the account name from already loaded credential metadata.
fn login_username(entry: &Entry) -> String {
    entry
        .user
        .clone()
        .or_else(|| {
            let id = entry.credential.as_deref()?;
            let credential = crate::vault_io::cached(id)?;
            if credential.hosts.is_empty()
                || credential.hosts.iter().any(|pattern| {
                    jettyterm_vault::credentials::host_matches(pattern, entry.host.trim())
                })
            {
                credential.username
            } else {
                None
            }
        })
        .filter(|user| crate::remote_desktop::valid_desktop_user(user))
        .unwrap_or_default()
}

impl VncView {
    pub fn new(
        entry: &Entry,
        password: Option<jettyterm_ssh::Secret>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VncView {
        let mut view = Self::with(entry, Dial::Engine, records_path(), pins_path(), window, cx);
        view.editor_password = password;
        view
    }

    /// Tests: a view whose helpers are fake pipes from `dial` (`None`: no engine), with its records and pins in
    /// the given files.
    #[cfg(test)]
    pub(crate) fn new_for_test(
        entry: &Entry,
        dial: FakeDial,
        records: PathBuf,
        pins: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VncView {
        Self::with(
            entry,
            Dial::Fake(dial),
            Some(records),
            Some(pins),
            window,
            cx,
        )
    }

    fn with(
        entry: &Entry,
        dial: Dial,
        records_file: Option<PathBuf>,
        pins_file: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VncView {
        let host = entry.host.trim().to_string();
        let port = entry.port.unwrap_or(VNC_PORT);
        let prod = entry
            .environment
            .as_deref()
            .is_some_and(jettyterm_sessions::is_prod_env);
        let username = login_username(entry);
        let user = cx.new(|cx| TextInput::new("Username", &username, cx));
        let password = cx.new(|cx| SecureInput::new("Password", cx));
        let focus = cx.focus_handle();
        let toolbar_drag_focus = cx.focus_handle();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let wake_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while rx.next().await.is_some() {
                if this.update(cx, |v, cx| v.pump(cx)).is_err() {
                    break;
                }
            }
        });
        let (drain_tx, mut drain_rx) = futures::channel::mpsc::unbounded::<()>();
        let drain_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while drain_rx.next().await.is_some() {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(4))
                        .await;
                    match this.update(cx, |v, _| v.flush()) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(_) => return,
                    }
                }
                while drain_rx.try_recv().is_ok() {}
            }
        });
        let weak = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |ev, window, cx| {
            let took = weak
                .update(cx, |v, cx| v.intercept(&ev.keystroke, window, cx))
                .unwrap_or(false);
            if took {
                cx.stop_propagation();
            }
        });
        let blur = cx.on_focus_out(&focus, window, |this, _, _, cx| {
            this.release_keyboard(cx);
            this.toolbar_menu = None;
            cx.notify();
        });
        // The 8-byte note follows what is typed.
        let typed = cx.observe(&password, |_, _, cx| cx.notify());
        VncView {
            entry: entry.clone(),
            host,
            port,
            via: None,
            path: policy::Path::Direct,
            prod,
            focus,
            phase: Phase::Start,
            session: None,
            dial,
            records_file,
            pins_file,
            narrowed: Narrowed::default(),
            record: None,
            no_record: false,
            verified: None,
            larger_once: false,
            retry: None,
            request: None,
            pending_restart: false,
            stopped_waiting: None,
            answer_go: None,
            answer_password: None,
            answered_go: None,
            restarted: false,
            asking: None,
            facts: Facts::default(),
            user,
            editor_password: None,
            vault_task: None,
            submitted_password: None,
            sftp_login: None,
            #[cfg(test)]
            test_vault: None,
            password,
            card_error: None,
            card_note: None,
            focus_card: true,
            stops: (0..=DETAILS).map(|_| cx.focus_handle()).collect(),
            stop_count: Cell::new(0),
            details_open: false,
            keyboard: Keyboard::new(),
            mouse: Mouse::new(),
            mouse_buttons: 0,
            captured: false,
            view_only: prod,
            armed: None,
            toolbar_pinned: false,
            toolbar_visible: false,
            toolbar_slide: toolbar::Slide::default(),
            toolbar_drag_focus,
            toolbar_pending: false,
            toolbar_reveal_generation: 0,
            toolbar_menu: None,
            toolbar_zoom: None,
            viewport_scroll: Scroll::default(),
            toolbar_position: (-1.0, 12.0),
            toolbar_hit_areas: toolbar::HitAreas::default(),
            toolbar_drag_pointer: None,
            quality: Quality::Auto,
            visible: false,
            shown_once: false,
            remote: (0, 0),
            tiles: Vec::new(),
            retired: Vec::new(),
            generation: 0,
            bounds: Rc::new(Cell::new(Bounds::default())),
            marked: None,
            notice: None,
            cut_text_noted: false,
            #[cfg(target_os = "macos")]
            files: files::Files::default(),
            remote_clipboard_text: None,
            clipboard_utf8: false,
            apple_clipboard_fetch: false,
            apple_clipboard_pending: None,
            apple_copy_task: None,
            standard_copy_pending: None,
            remote_copy_local_hash: None,
            bell: None,
            wake: tx,
            drain: drain_tx,
            _wake_task: wake_task,
            _drain_task: drain_task,
            _subs: vec![intercept, blur, typed],
            #[cfg(test)]
            sent_for_test: Vec::new(),
        }
    }

    pub fn title(&self) -> String {
        self.entry.name.clone()
    }

    pub fn environment(&self) -> Option<String> {
        self.entry.environment.clone()
    }

    pub fn is_prod(&self) -> bool {
        self.prod
    }

    fn address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// What the close confirmation names.
    pub fn close_label(&self) -> String {
        format!("{} (VNC)", self.address())
    }

    /// Whether a helper runs for this tab (every state that holds one: closing asks first).
    pub fn is_live(&self) -> bool {
        self.session.is_some() && !matches!(self.phase, Phase::Start | Phase::Ended { .. })
    }

    pub(crate) fn sftp_host(&self) -> Option<&str> {
        matches!(self.phase, Phase::Connected).then_some(self.host.as_str())
    }

    pub(crate) fn sftp_login(&self) -> Option<(&str, &str)> {
        self.sftp_host()?;
        self.sftp_login
            .as_ref()
            .map(|(user, password)| (user.expose(), password.expose()))
    }

    #[cfg(test)]
    pub(crate) fn mark_connected_for_sftp_test(&mut self) {
        self.phase = Phase::Connected;
    }

    /// The saved session was edited (review VNC-VIEW-R1 minor 8). The next attempt (Reconnect) uses its host, port
    /// and Require TLS; a live connection keeps the identity it dialled. The environment applies at once.
    pub fn set_entry(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        if self.entry.host != entry.host
            || self.entry.port != entry.port
            || self.entry.user != entry.user
            || self.entry.desktop != entry.desktop
            || self.entry.credential != entry.credential
        {
            self.editor_password = None;
            self.vault_task = None;
        }
        let environment = entry.primary_environment().map(str::to_owned);
        self.entry = Entry {
            environment: self.entry.environment.clone(),
            ..entry.clone()
        };
        self.set_environment(environment, cx);
        cx.notify();
    }

    /// The session's environment changed in the editor. Becoming PROD on a live connection without TLS, or under a
    /// card that would connect without it, ends it with the policy card (VNC-UI-R4 M1); PROD also turns view-only
    /// on.
    pub fn set_environment(&mut self, environment: Option<String>, cx: &mut Context<Self>) {
        let prod = jettyterm_sessions::is_prod_tag(environment.as_deref());
        if self.prod == prod && self.entry.environment == environment {
            return;
        }
        self.entry.environment = environment;
        cx.emit(VncEvent::StatusChanged);
        if self.prod != prod {
            self.armed = None;
            self.prod = prod;
            if prod {
                self.view_only = true;
                self.release_keyboard(cx);
                let waiting = self.stopped_waiting.is_some();
                let plain = match &self.session {
                    Some(s) => s.sequence().unencrypted(),
                    None => waiting && self.facts.unencrypted,
                };
                if (self.is_live() || waiting) && plain && policy::prod_needs_tls(prod, self.path) {
                    let card = if matches!(self.phase, Phase::Connected) {
                        Card {
                            body: "This session is now marked PROD, and PROD never connects without encryption. \
                                   This connection has no TLS, so JettyTerm ended it."
                                .into(),
                            ..policy::prod_unencrypted_card()
                        }
                    } else {
                        policy::prod_unencrypted_card()
                    };
                    self.end(card, None, cx);
                }
            }
        }
        cx.notify();
    }

    /// The tab was shown or hidden. Hidden tabs draw nothing and tell the server to stop sending; the first show of
    /// a non-PROD tab dials.
    pub fn set_visible(&mut self, v: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible == v {
            return;
        }
        self.visible = v;
        if v && !self.shown_once {
            self.shown_once = true;
            if !self.prod && matches!(self.phase, Phase::Start) {
                self.connect(window, cx);
            }
        }
        if !v {
            self.standard_copy_pending = None;
            self.apple_clipboard_pending = None;
            self.apple_copy_task = None;
            self.release_keyboard(cx);
            self.toolbar_menu = None;
            for t in self.tiles.drain(..) {
                let _ = window.drop_image(t.image);
            }
            for img in self.retired.drain(..) {
                let _ = window.drop_image(img);
            }
        }
        if let Some(s) = &mut self.session
            && s.sequence().connected()
        {
            s.visible(v);
            if v {
                s.with_framebuffer(|fb| fb.damage_all());
            }
            let _ = self.drain.unbounded_send(());
        }
        cx.notify();
    }

    /// Waiting for the picture after the tab was shown again (input is off until it comes).
    fn refreshing(&self) -> bool {
        matches!(self.phase, Phase::Connected)
            && self.visible
            && self.session.as_ref().is_some_and(|s| {
                let q = s.sequence();
                q.connected() && !q.input_allowed()
            })
    }

    /// Ends the attempt with `card`. The typed password is wiped and no answer is carried any further.
    fn end(&mut self, card: Card, detail: Option<String>, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        self.cancel_files(cx);
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.session = None;
        self.remote_clipboard_text = None;
        self.clipboard_utf8 = false;
        self.apple_clipboard_fetch = false;
        self.apple_clipboard_pending = None;
        self.apple_copy_task = None;
        self.remote_copy_local_hash = None;
        self.standard_copy_pending = None;
        self.vault_task = None;
        self.submitted_password = None;
        self.sftp_login = None;
        self.captured = false;
        self.marked = None;
        self.keyboard.release_all();
        self.mouse.release_all();
        self.mouse_buttons = 0;
        self.toolbar_menu = None;
        self.armed = None;
        self.details_open = false;
        self.stopped_waiting = None;
        self.answer_go = None;
        self.answer_password = None;
        self.answered_go = None;
        self.restarted = false;
        self.pending_restart = false;
        self.card_note = None;
        self.password.update(cx, |p, cx| p.clear(cx));
        self.editor_password = None;
        self.phase = Phase::Ended { card, detail };
        cx.emit(VncEvent::StatusChanged);
        self.focus_card = true;
    }

    /// Dials (Reconnect on a non-PROD tab, the first show).
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start(Attempt::New { arm: false }, window, cx);
    }

    /// Reconnect (and once with the larger limit): PROD goes back to its start card, which needs two presses
    /// (review VNC-VIEW-R1 M1); others dial.
    fn reconnect(&mut self, larger: bool, window: &mut Window, cx: &mut Context<Self>) {
        if larger {
            self.larger_once = true;
        }
        if self.prod {
            self.phase = Phase::Start;
            self.armed = None;
            self.focus_card = true;
            cx.notify();
        } else {
            self.connect(window, cx);
        }
    }

    /// The pin scope of this identity (direct or through the via). A via that can't be keyed connects to nothing.
    fn scope(&self) -> Result<String, String> {
        pin_scope(self.via.as_deref()).ok_or_else(|| {
            "The SSH tunnel's host can't be part of a trusted-certificate record, so nothing was sent. Edit the \
             SSH session."
                .to_string()
        })
    }

    /// Reads this identity's pin. An unreadable file connects to nothing.
    fn read_pin(&self) -> Result<Option<[u8; 32]>, String> {
        let scope = self.scope()?;
        match &self.pins_file {
            None => Ok(None),
            Some(p) => crate::rdp_view::pin_in_scope(p, &scope, &self.host, self.port),
        }
    }

    /// Reads this identity's record (VNC-UI-R4 M2). An unreadable file connects to nothing.
    fn read_record(&self) -> Result<Option<Word>, String> {
        let Some(p) = &self.records_file else {
            return Ok(None);
        };
        Records::open(p)
            .map_err(|e| e.to_string())
            .and_then(|r| {
                r.lookup(self.via.as_deref(), &self.host, self.port)
                    .map_err(|d| d.to_string())
            })
            .map_err(|e| {
                format!(
                    "JettyTerm can't read which VNC hosts used TLS before ({}): {e}. Without it JettyTerm can't tell \
                     whether {} may connect without TLS, so nothing was sent. Repair the file, or remove it to \
                     start over: JettyTerm then forgets which hosts used TLS, so every VNC host may connect without \
                     TLS again until it uses TLS once more.",
                    p.display(),
                    self.address()
                )
            })
    }

    /// Starts the helper for `request`.
    fn spawn(&self, request: &Request) -> Result<Box<dyn Pipe>, Card> {
        let missing = || {
            ended_card(
                "VNC engine missing",
                format!(
                    "JettyTerm's VNC engine ({}) isn't installed next to the app.",
                    jettyterm_vnc::ENGINE_NAME
                ),
                &[Button::SystemClient, Button::Close],
            )
        };
        match &self.dial {
            Dial::Engine => {
                let engine = jettyterm_vnc::engine_path().ok_or_else(missing)?;
                let wake = self.wake.clone();
                jettyterm_vnc::Client::spawn(
                    &engine,
                    request.clone(),
                    Box::new(move || {
                        let _ = wake.unbounded_send(());
                    }),
                )
                .map(|cl| Box::new(cl) as Box<dyn Pipe>)
                .map_err(|e| {
                    ended_card(
                        "VNC engine error",
                        format!("Couldn't start the VNC engine: {e}"),
                        &[Button::Reconnect, Button::Close],
                    )
                })
            }
            #[cfg(test)]
            Dial::Fake(f) => f(request).ok_or_else(missing),
        }
    }

    /// The card when a retry's request has nothing left once the record and pin read now are applied (another tab
    /// may have recorded TLS or trusted a certificate since the card came; review VNC-VIEW-R1 M3).
    fn nothing_left_card(&self) -> Card {
        Card {
            kind: CardKind::Policy,
            title: "Not connected: TLS required".into(),
            body: format!(
                "Since this card came, {} was marked as using TLS (it connected with TLS, a certificate was trusted \
                 for it, or Require TLS was turned on), and this attempt had no TLS. JettyTerm stopped before \
                 sending a password or any input.",
                self.address()
            ),
            buttons: vec![Button::Reconnect, Button::Close],
        }
    }

    /// Starts an attempt. The order (VNC-UI-R4 M1): the pin, the record, the PROD arm, the engine; an unreadable
    /// pin or record file stops before anything else.
    fn start(&mut self, how: Attempt, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        self.cancel_files(cx);
        self.vault_task = None;
        self.submitted_password = None;
        self.sftp_login = None;
        // A new attempt takes the edited session's identity; a retry keeps the one it retries.
        if matches!(how, Attempt::New { .. }) {
            self.host = self.entry.host.trim().to_string();
            self.port = self.entry.port.unwrap_or(VNC_PORT);
            #[cfg(target_os = "macos")]
            if matches!(self.dial, Dial::Engine) {
                self.files.set_endpoint(&self.address());
            }
            let username = login_username(&self.entry);
            self.user
                .update(cx, |field, cx| field.set_text(&username, cx));
            // The tab dials directly until the relay lands (step 6): a tunnelled session is refused just below, so
            // there is no via yet. With the relay, the via session's `records::via_addr` goes here.
            self.via = None;
            self.path = policy::path_for(self.via.as_deref().map(via_host), &self.host);
        }
        // The tab dials directly only. A session edited to use an SSH tunnel while the tab was open dials nothing
        // here, never the host directly (review VNC-VIEW-R1 round 2, N1); tunnels in the tab come with step 6.
        if self.entry.desktop.tunnel_via.is_some() {
            self.end(
                ended_card(
                    "This session now uses an SSH tunnel",
                    "The JettyTerm tab can't use SSH tunnels yet, so it connects to nothing. The system VNC app can \
                     open it through the tunnel.",
                    &[Button::SystemClient, Button::Close],
                ),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        if let Err(m) = crate::remote_desktop::target(&self.entry) {
            self.end(
                ended_card(
                    "Can't connect",
                    format!("{m}. Edit the session."),
                    &[Button::EditSession, Button::Close],
                ),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        let pin = match self.read_pin() {
            Ok(pin) => pin,
            Err(m) => {
                self.end(ended_card("Not connected", m, &[Button::Close]), None, cx);
                cx.notify();
                return;
            }
        };
        let record = match self.read_record() {
            Ok(w) => w,
            Err(m) => {
                self.end(ended_card("Not connected", m, &[Button::Close]), None, cx);
                cx.notify();
                return;
            }
        };
        if matches!(how, Attempt::New { arm: true })
            && self.prod
            && !self.confirm(Armed::Connect, cx)
        {
            return;
        }
        let (allowed, narrowed) = policy::allowed_for(
            self.prod,
            self.path,
            self.entry.desktop.require_tls,
            record,
            pin.is_some(),
        );
        let again = matches!(how, Attempt::Again);
        let (retried, no_record) = match how {
            Attempt::New { .. } => (None, false),
            Attempt::Again => (self.request.clone(), self.no_record),
            Attempt::Trusting(r) => (Some(r), false),
            Attempt::WithoutTls(r) => (Some(r), true),
        };
        let request = match retried {
            // A retry never allows more than the record and pin read now (review VNC-VIEW-R1 M3).
            Some(mut r) => {
                r.allowed &= allowed;
                if pin.is_some() {
                    r.pin = pin;
                }
                if r.allowed == 0 {
                    let card = self.nothing_left_card();
                    self.end(card, None, cx);
                    cx.notify();
                    return;
                }
                r
            }
            None => Request {
                transport: Transport::Tcp,
                host: self.host.clone(),
                port: self.port,
                tls_name: self.host.clone(),
                allowed,
                max_width: MAX_SIDE,
                max_height: MAX_SIDE,
                max_pixels: if std::mem::take(&mut self.larger_once) {
                    MAX_PIXELS
                } else {
                    DEFAULT_MAX_PIXELS
                },
                pin,
            },
        };
        self.armed = None;
        self.card_error = None;
        self.card_note = None;
        self.notice = None;
        self.details_open = false;
        self.verified = None;
        self.asking = None;
        self.retry = None;
        self.facts = Facts::default();
        self.stopped_waiting = None;
        self.restarted = again;
        if !again {
            // A restart keeps the card's answers for the same questions; anything else starts over,
            // the typed password included (round 2, N2).
            self.answer_go = None;
            self.answer_password = None;
            self.password.update(cx, |p, cx| p.clear(cx));
        }
        self.answered_go = None;
        self.no_record = no_record;
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.session = None;
        self.record = record;
        self.narrowed = narrowed;
        let route = Route {
            prod: self.prod,
            path: self.path,
        };
        let sequence = Sequence::new(request.clone(), route);
        self.login_log(format_args!("start"), cx);
        match self.spawn(&request) {
            Ok(pipe) => {
                self.session = Some(Session::new(pipe, sequence));
                self.request = Some(request);
                self.phase = Phase::Connecting(Stage::Connecting);
                cx.emit(VncEvent::StatusChanged);
                self.remote = (0, 0);
                self.focus_card = true;
                window.focus(&self.focus, cx);
            }
            Err(card) => {
                self.login_log(format_args!("engine_start_failed"), cx);
                self.end(card, None, cx);
            }
        }
        cx.notify();
    }

    fn context(&self, has_detail: bool) -> policy::Context {
        let seq = self.session.as_ref().map(|s| s.sequence());
        policy::Context {
            prod: self.prod,
            narrowed: self.narrowed,
            offered: seq.and_then(|s| s.offered()),
            can_retry_without_tls: seq.is_some_and(|s| s.retry_without_tls().is_some()),
            minor: seq.map_or(self.facts.minor, |s| s.minor()),
            has_detail,
        }
    }

    /// What the shown card asks: the choice, the security it will have and the certificate.
    fn question(&self) -> Option<Question> {
        let s = self.session.as_ref()?.sequence();
        Some(Question {
            chosen: s.chosen()?,
            auth: s.auth(),
            tls: self.verified.is_some(),
            sha256: self.verified,
        })
    }

    /// Copies what the live sequence knows into [`Facts`], for the cards.
    fn note_facts(&mut self) {
        if let Some(s) = &self.session {
            let q = s.sequence();
            self.facts = Facts {
                minor: q.minor(),
                chosen: q.chosen(),
                unencrypted: q.unencrypted(),
                auth: q.auth(),
                pinned: q.request().pin.is_some(),
            };
        }
    }

    /// The restarted attempt asked something else than the answer it carries: the answer is dropped, the password
    /// wiped and the card says why it asks again.
    fn asks_else(&mut self, cx: &mut Context<Self>) {
        self.answer_go = None;
        self.answer_password = None;
        self.password.update(cx, |p, cx| p.clear(cx));
        self.card_note = Some(ASKS_ELSE);
    }

    /// Everything the helper sent since the last wake-up.
    fn pump(&mut self, cx: &mut Context<Self>) {
        let mut ups = Vec::new();
        match &mut self.session {
            Some(s) => s.poll(&mut ups),
            None => return,
        }
        for u in ups {
            if self.session.is_none() {
                break;
            }
            match u {
                Update::Event(e) => self.event(e, cx),
                Update::Exited(why) => self.exited(why, cx),
            }
        }
        self.flush();
        cx.notify();
    }

    fn exited(&mut self, why: Option<String>, cx: &mut Context<Self>) {
        self.login_log(
            format_args!("engine_exited has_error={}", why.is_some()),
            cx,
        );
        match &self.phase {
            // These cards stay: the helper ended under them, the answer starts a new attempt.
            Phase::Trust(_) | Phase::Changed { .. } | Phase::Ended { .. } => {
                if let Some(s) = &mut self.session {
                    s.disconnect();
                }
                self.session = None;
            }
            Phase::Unencrypted | Phase::Password(_) if self.stopped_waiting.is_some() => {
                self.session = None;
            }
            _ => self.end(
                ended_card(
                    "VNC engine stopped",
                    engine_stopped_text(why.as_deref()),
                    &[Button::Reconnect, Button::Close],
                ),
                None,
                cx,
            ),
        }
    }

    fn login_log(&self, line: std::fmt::Arguments<'_>, cx: &Context<Self>) {
        if matches!(self.dial, Dial::Engine) && std::env::var_os("MYXTERM_DEMO").is_none() {
            let _ = append_login_log(line, cx);
        }
    }

    fn log_login_event(&self, event: &Event, cx: &Context<Self>) {
        // Only log protocol metadata. Server text, certificate data, and credentials stay out of the file.
        match event {
            Event::Stage(stage) => self.login_log(format_args!("stage={stage:?}"), cx),
            Event::Security {
                minor,
                offered,
                chosen,
                ..
            } => self.login_log(
                format_args!("security rfb_minor={minor} offered={offered:?} chosen={chosen}"),
                cx,
            ),
            Event::TlsSubtype { subtype } => {
                self.login_log(format_args!("tls_subtype={subtype}"), cx)
            }
            Event::TlsVerified { .. } => self.login_log(format_args!("tls_verified"), cx),
            Event::CertUntrusted(_) => self.login_log(format_args!("certificate_untrusted"), cx),
            Event::CertChanged { .. } => self.login_log(format_args!("certificate_changed"), cx),
            Event::NeedPassword { kind, .. } => {
                self.login_log(format_args!("credentials_requested kind={kind:?}"), cx);
            }
            Event::AppleSessionChoice {
                share, separate, ..
            } => self.login_log(
                format_args!("apple_session_choice_requested share={share} separate={separate}"),
                cx,
            ),
            Event::AppleSessionWaiting => {
                self.login_log(format_args!("apple_session_waiting"), cx);
            }
            Event::Connected {
                width,
                height,
                tls,
                auth,
                ..
            } => self.login_log(
                format_args!("connected size={width}x{height} tls={tls} auth={auth:?}"),
                cx,
            ),
            Event::Failed {
                phase,
                kind,
                numbers,
                ..
            } => self.login_log(
                format_args!("failed phase={phase:?} kind={kind:?} numbers={numbers:?}"),
                cx,
            ),
            Event::Closed { reason } => {
                self.login_log(format_args!("closed reason={reason:?}"), cx)
            }
            Event::ClipboardUtf8 { send } => {
                self.login_log(format_args!("clipboard_peer utf8_send={send}"), cx)
            }
            Event::RemoteText(_) => {
                self.login_log(format_args!("clipboard_remote_received format=latin1"), cx)
            }
            Event::RemoteUtf8(text) => self.login_log(
                format_args!("clipboard_remote_utf8 text_present={}", text.is_some()),
                cx,
            ),
            Event::CutTextDropped { .. } => {
                self.login_log(format_args!("clipboard_remote_dropped"), cx)
            }
            _ => {}
        }
    }

    fn event(&mut self, e: Event, cx: &mut Context<Self>) {
        self.log_login_event(&e, cx);
        self.note_facts();
        match e {
            Event::HelloAck { .. } | Event::TlsSubtype { .. } | Event::FrameEnd => {}
            Event::Stage(s) => {
                if matches!(self.phase, Phase::Connecting(_)) {
                    self.phase = Phase::Connecting(s);
                }
            }
            Event::Security { .. } => self.security(cx),
            Event::TlsVerified { sha256 } => self.verified = Some(sha256),
            Event::CertUntrusted(info) => {
                self.editor_password = None;
                self.retry = self
                    .session
                    .as_ref()
                    .and_then(|s| s.sequence().retry_trusting());
                self.phase = Phase::Trust(info);
                self.focus_card = true;
            }
            Event::CertChanged { pinned, presented } => {
                self.editor_password = None;
                self.phase = Phase::Changed { pinned, presented };
                self.focus_card = true;
            }
            Event::NeedPassword { kind, .. } => {
                let q = self.question();
                self.asking = q;
                self.phase = Phase::Password(kind);
                // Sequence has validated the requested credential shape and any required TLS verdict.
                if let Some(secret) = self.editor_password.take() {
                    self.password.update(cx, |p, cx| p.prefill(secret, cx));
                    if kind == CredentialKind::Password
                        || !self.user.read(cx).text().trim().is_empty()
                    {
                        self.submit_password(cx);
                    }
                    self.focus_card = true;
                    return;
                }
                match self.answer_password.take() {
                    Some(a) if Some(a) == q => {
                        self.submit_password(cx);
                        return;
                    }
                    Some(_) => self.asks_else(cx),
                    None if !self.restarted => self.submit_saved_password(true, cx),
                    None => {}
                }
                self.focus_card = true;
            }
            Event::AppleSessionChoice {
                nonce,
                share,
                separate,
            } => {
                if matches!(self.phase, Phase::Connecting(_)) {
                    self.phase = Phase::AppleSessionChoice {
                        nonce,
                        share,
                        separate,
                    };
                    self.focus_card = true;
                }
            }
            Event::AppleSessionWaiting => {
                if matches!(self.phase, Phase::AppleSessionSubmitted) {
                    self.phase = Phase::AppleSessionWaiting;
                    self.focus_card = true;
                }
            }
            Event::Connected {
                width, height, tls, ..
            } => {
                self.remote_clipboard_text = None;
                self.clipboard_utf8 = false;
                self.apple_clipboard_fetch = false;
                self.apple_clipboard_pending = None;
                self.apple_copy_task = None;
                self.remote_copy_local_hash = None;
                self.standard_copy_pending = None;
                self.editor_password = None;
                self.submitted_password = None;
                self.connected(width, height, tls);
                cx.emit(VncEvent::StatusChanged);
                // The field is wiped. Only the successful login pair can be reused by this tab's SFTP connection.
                self.password.update(cx, |p, cx| p.clear(cx));
                self.focus_card = true;
            }
            Event::Resize { width, height } => self.remote = (width, height),
            Event::Bell => {
                let now = Instant::now();
                if self.bell.is_none_or(|b| now.duration_since(b) >= BELL) {
                    self.bell = Some(now);
                    cx.emit(VncEvent::StatusChanged);
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(BELL).await;
                        let _ = this.update(cx, |_, cx| cx.emit(VncEvent::StatusChanged));
                    })
                    .detach();
                }
            }
            Event::CutTextDropped { .. } => {
                if !self.cut_text_noted {
                    self.cut_text_noted = true;
                    self.notice = Some((
                        "The remote clipboard text exceeded the VNC size limit.".into(),
                        false,
                    ));
                }
            }
            Event::RemoteText(text) => {
                if text.len() <= MAX_CLIPBOARD_TEXT {
                    let text: String = text.into_iter().map(char::from).collect();
                    self.receive_remote_clipboard(Some(text), cx);
                }
            }
            Event::ClipboardUtf8 { send } => self.clipboard_utf8 = send,
            Event::AppleClipboardFetch => {
                self.apple_clipboard_fetch = true;
                self.login_log(format_args!("clipboard_peer_apple fetch=true"), cx);
                cx.notify();
            }
            Event::AppleClipboardText(text) => {
                if let Some(fetch) = self.apple_clipboard_pending.take()
                    && self.visible
                {
                    if let ClipboardFetch::AfterCopy(before) = &fetch
                        && cx.read_from_clipboard() != *before
                    {
                        self.login_log(format_args!("clipboard_copy local_clipboard_changed"), cx);
                        return;
                    }
                    if let Some(text) = text {
                        self.remote_copy_local_hash = Some(clipboard_text_hash(Some(&text)));
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        self.login_log(format_args!("clipboard_copy apple_text_written"), cx);
                    } else {
                        self.login_log(format_args!("clipboard_copy apple_text_unavailable"), cx);
                    }
                }
            }
            Event::RemoteUtf8(text) => {
                self.receive_remote_clipboard(text, cx);
            }
            // Input waits for the picture: `refreshing()` and `input_on()` read the sequence.
            Event::Refreshed { .. } => cx.emit(VncEvent::StatusChanged),
            Event::Closed { .. } => self.end(
                ended_card(
                    "Disconnected",
                    SERVER_CLOSED,
                    &[Button::Reconnect, Button::Close],
                ),
                None,
                cx,
            ),
            Event::Failed {
                kind,
                numbers,
                detail,
                ..
            } => self.failed(kind, &numbers, detail.as_str(), cx),
        }
    }

    /// Continue with the negotiated security type, asking only for a fallback or OS Kerberos.
    fn security(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.session else { return };
        let unencrypted = s.sequence().unencrypted();
        if unencrypted && policy::prod_needs_tls(self.prod, self.path) {
            // PROD never connects without TLS past the SSH server (the Sequence refuses `Go` as well).
            self.end(policy::prod_unencrypted_card(), None, cx);
            return;
        }
        // A plain VNC consent cannot authorize use of the OS Kerberos ticket.
        if s.sequence().chosen() == Some(security::APPLE_GSS) || (unencrypted && self.no_record) {
            let q = self.question();
            self.asking = q;
            match self.answer_go.take() {
                Some(a) if Some(a) == q => {
                    self.go(cx);
                    return;
                }
                Some(_) => self.asks_else(cx),
                None => {}
            }
            self.phase = Phase::Unencrypted;
            self.focus_card = true;
            return;
        }
        self.answer_go = None;
        self.go(cx);
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &mut self.session else { return };
        match s.go() {
            Ok(()) => {
                self.answered_go = self.asking;
                self.phase = Phase::Connecting(Stage::Negotiating);
                // Connecting focuses the pane, not a vanished button (round 2, N3).
                self.focus_card = true;
                self.note_facts();
                let _ = self.drain.unbounded_send(());
            }
            // The Sequence refuses: PROD without TLS past the SSH server, or nothing to proceed with. Nothing more
            // is sent either way.
            Err(_) => {
                let card = if policy::prod_needs_tls(self.prod, self.path) || self.narrowed.prod {
                    policy::prod_unencrypted_card()
                } else {
                    Card {
                        kind: CardKind::Policy,
                        title: "Not connected".into(),
                        body: "JettyTerm's checks refused to go on with this connection. JettyTerm stopped before \
                               sending a password or any input."
                            .into(),
                        buttons: vec![Button::Reconnect, Button::Close],
                    }
                };
                self.end(card, None, cx);
            }
        }
    }

    fn connected(&mut self, width: u16, height: u16, tls: bool) {
        self.phase = Phase::Connected;
        self.remote = (width, height);
        if let Some(session) = &mut self.session {
            session.quality(self.quality);
        }
        self.asking = None;
        self.stopped_waiting = None;
        self.answer_go = None;
        self.answer_password = None;
        self.answered_go = None;
        self.restarted = false;
        self.card_note = None;
        if self.prod {
            self.view_only = true;
        }
        // A tab hidden while it connected says so now (the Sequence starts shown; review VNC-VIEW-R1 M4).
        if !self.visible
            && let Some(s) = &mut self.session
        {
            s.visible(false);
            let _ = self.drain.unbounded_send(());
        }
        let verified = tls && self.verified.is_some();
        if let Some(word) =
            policy::record_to_write(self.prod, self.record, verified, self.no_record)
            && let Some(p) = &self.records_file
        {
            let saved = Records::open(p)
                .and_then(|mut r| r.record(self.via.as_deref(), &self.host, self.port, word));
            if let Err(e) = saved {
                self.notice = Some((
                    format!(
                        "Connected, but JettyTerm couldn't note that {} uses {}: {e}",
                        self.address(),
                        if word == Word::Tls { "TLS" } else { "no TLS" }
                    ),
                    true,
                ));
            }
        }
    }

    fn failed(
        &mut self,
        kind: FailKind,
        numbers: &[u32; 10],
        detail: &str,
        cx: &mut Context<Self>,
    ) {
        if kind == FailKind::AuthFailed
            && numbers[0] == 0
            && let Some(credential_kind) = self.submitted_password.take()
            && let Some(question) = self.asking
        {
            if let Some(mut session) = self.session.take() {
                session.disconnect();
            }
            self.stopped_waiting = Some(question);
            self.sftp_login = None;
            self.phase = Phase::Password(credential_kind);
            self.card_error = Some(tr(
                cx,
                "vnc-login-rejected",
                "The server rejected the login. Check the credentials and try again.",
            ));
            self.focus_card = true;
            return;
        }
        // A card waiting for the user outlives the server's wait once (VNC-UI-R4 M5); a second stop in a row, or
        // MyXterm's own 5-minute wait, ends with the normal card.
        if matches!(self.phase, Phase::Unencrypted | Phase::Password(_))
            && policy::server_stopped_waiting(kind, numbers)
            && !self.restarted
            && self.asking.is_some()
        {
            self.stopped_waiting = self.asking;
            self.vault_task = None;
            self.focus_card = true;
            return;
        }
        // The trust card stays: its answer is a new attempt.
        if matches!(self.phase, Phase::Trust(_) | Phase::Changed { .. }) {
            return;
        }
        if kind == FailKind::VeNCryptNoX509 {
            self.retry = self
                .session
                .as_ref()
                .and_then(|s| s.sequence().retry_without_tls());
        }
        let detail = (!detail.is_empty()).then(|| detail.to_string());
        let card = policy::card_for(kind, numbers, &self.context(detail.is_some()));
        self.end(card, detail, cx);
    }

    fn submit_unencrypted(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Unencrypted) {
            return;
        }
        if self.stopped_waiting.is_some() || self.session.is_none() {
            self.restart_after_wait(cx);
            return;
        }
        self.go(cx);
        cx.notify();
    }

    /// The server stopped waiting while the card was up: the answer starts a new attempt with the same request,
    /// which gives this answer (and the security confirmation this attempt gave) by itself once.
    fn restart_after_wait(&mut self, cx: &mut Context<Self>) {
        let q = self.stopped_waiting.or(self.asking);
        match self.phase {
            Phase::Unencrypted => {
                self.answer_go = q;
                self.answer_password = None;
            }
            Phase::Password(_) => {
                self.answer_go = self.answered_go;
                self.answer_password = q;
            }
            _ => {}
        }
        self.pending_restart = true;
        cx.notify();
    }

    fn saved_login(&self) -> Option<(&str, CredentialKind)> {
        let Phase::Password(kind) = self.phase else {
            return None;
        };
        if self.stopped_waiting.is_some()
            || self.session.is_none()
            || self.entry.host.trim() != self.host
            || self.entry.port.unwrap_or(VNC_PORT) != self.port
            || self.entry.desktop.tunnel_via.is_some()
        {
            return None;
        }
        let id = self.entry.credential.as_deref()?;
        (!jettyterm_vault::is_ssh_key_id(id)).then_some((id, kind))
    }

    fn submit_saved_password(&mut self, automatic: bool, cx: &mut Context<Self>) {
        let Some((id, kind)) = self.saved_login() else {
            return;
        };
        if self.vault_task.is_some() || !self.password.read(cx).is_empty() {
            return;
        }
        let id = id.to_owned();
        let host = self.host.clone();
        let encrypted = self.verified.is_some();
        let prod = self.prod;
        let username = self.user.read(cx).text();
        let read_id = id.clone();
        #[cfg(test)]
        let test_vault = self.test_vault.take();
        let read = cx.background_executor().spawn(async move {
            #[cfg(not(test))]
            let store = crate::ssh_tab::opened_store()?;
            #[cfg(test)]
            let store = test_vault.expect("isolated VNC credential store");
            if automatic && store.details(&read_id)?.require_presence {
                return Ok(None);
            }
            store
                .release_to(
                    &read_id,
                    &jettyterm_vault::Destination {
                        host: &host,
                        encrypted,
                        prod,
                        exact_scope: false,
                    },
                )
                .map(Some)
        });
        self.card_error = None;
        self.vault_task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |v, cx| {
                v.vault_task = None;
                v.focus_card = true;
                if v.saved_login() != Some((id.as_str(), kind))
                    || prod != v.prod
                    || encrypted != v.verified.is_some()
                    || username != v.user.read(cx).text()
                    || !v.password.read(cx).is_empty()
                {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(None) => {}
                    Ok(Some(release)) => {
                        let user = release.username.as_deref().unwrap_or(username.trim());
                        let user = if kind == CredentialKind::UserPassword {
                            crate::remote_desktop::valid_desktop_user(user)
                                .then(|| Secret::new(zeroize::Zeroizing::new(user.to_owned())))
                                .flatten()
                        } else {
                            None
                        };
                        let secret = std::str::from_utf8(release.secret.expose())
                            .ok()
                            .and_then(|s| Secret::new(zeroize::Zeroizing::new(s.to_owned())));
                        if let Some(secret) = secret
                            && (kind == CredentialKind::Password || user.is_some())
                        {
                            v.send_credentials(user, secret, cx);
                            return;
                        }
                        v.card_error = Some(tr(cx, "vnc-saved-login-invalid", "The saved login needs a valid username and password. Enter them manually to sign in."));
                    }
                    Err(jettyterm_vault::Error::Unencrypted { .. }) => {
                        v.card_error = Some(tr(cx, "vnc-saved-login-unencrypted", "This connection has no verified TLS. The saved credential must allow unencrypted use and be scoped to this host. You can enter the password manually."));
                    }
                    Err(_) => {
                        v.card_error = Some(tr(cx, "vnc-saved-login-unavailable", "Could not use the saved credential for this host. You can enter the password manually."));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        if self.saved_login().is_some() && self.password.read(cx).is_empty() {
            self.submit_saved_password(false, cx);
        } else {
            self.submit_password(cx);
        }
    }

    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let Phase::Password(kind) = self.phase else {
            return;
        };
        self.vault_task = None;
        if let Some(why) = self.password.read(cx).input_problem() {
            self.card_error = Some(crate::secure_input::problem_text(why).into());
            cx.notify();
            return;
        }
        // An empty password is an answer too (some servers take one).
        if self.stopped_waiting.is_some() || self.session.is_none() {
            // The field keeps the password for the new attempt's same question.
            self.restart_after_wait(cx);
            return;
        }
        let user = if kind == CredentialKind::UserPassword {
            let u = self.user.read(cx).text();
            if u.trim().is_empty() {
                self.card_error = Some("Type the user name.".into());
                cx.notify();
                return;
            }
            match Secret::new(zeroize::Zeroizing::new(u.trim().to_string())) {
                Some(s) => Some(s),
                None => {
                    self.card_error = Some("The user name is too long.".into());
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let secret = self.password.update(cx, |p, cx| p.take_zeroizing(cx));
        let Some(secret) = Secret::new(secret) else {
            self.card_error = Some("The password is too long.".into());
            cx.notify();
            return;
        };
        self.send_credentials(user, secret, cx);
    }

    fn send_credentials(&mut self, user: Option<Secret>, secret: Secret, cx: &mut Context<Self>) {
        let Phase::Password(kind) = self.phase else {
            return;
        };
        let Some(s) = &mut self.session else { return };
        let sftp_login = user.as_ref().and_then(|user| {
            let user = Secret::new(zeroize::Zeroizing::new(user.expose().to_owned()))?;
            let password = Secret::new(zeroize::Zeroizing::new(secret.expose().to_owned()))?;
            Some((user, password))
        });
        match s.credentials(user, secret) {
            Ok(()) => {
                self.sftp_login = sftp_login;
                self.login_log(format_args!("credentials_submitted kind={kind:?}"), cx);
                self.submitted_password = Some(kind);
                self.card_error = None;
                self.card_note = None;
                self.phase = Phase::Connecting(Stage::Authenticating);
                self.focus_card = true;
                let _ = self.drain.unbounded_send(());
            }
            Err(v) => self.end(
                ended_card(
                    "VNC engine error",
                    format!("The password could not be sent ({}).", v.0),
                    &[Button::Reconnect, Button::Close],
                ),
                None,
                cx,
            ),
        }
        cx.notify();
    }

    fn choose_apple_session(&mut self, nonce: u64, separate: bool, cx: &mut Context<Self>) {
        let Phase::AppleSessionChoice {
            nonce: current,
            share,
            separate: can_separate,
        } = self.phase
        else {
            return;
        };
        if nonce != current || !(if separate { can_separate } else { share }) {
            return;
        }
        let Some(s) = &mut self.session else { return };
        match s.choose_apple_session(separate) {
            Ok(()) => {
                self.login_log(
                    format_args!("apple_session_choice_submitted separate={separate}"),
                    cx,
                );
                self.phase = Phase::AppleSessionSubmitted;
                self.focus_card = true;
                let _ = self.drain.unbounded_send(());
            }
            Err(v) => {
                self.login_log(
                    format_args!("apple_session_choice_failed reason={}", v.0),
                    cx,
                );
                self.end(
                    ended_card(
                        &tr(
                            cx,
                            "vnc-apple-session-error-title",
                            "Could not choose a session",
                        ),
                        tr(
                            cx,
                            "vnc-apple-session-error-body",
                            "Reconnect and choose a screen sharing session again.",
                        ),
                        &[Button::Reconnect, Button::Close],
                    ),
                    None,
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// "Always trust for this host and port" (`save`): pin it (first use only) and connect again with exactly that
    /// certificate. "Trust once": the same attempt, nothing written; the next connection asks again.
    fn trust(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Trust(info) = &self.phase else {
            return;
        };
        if !save {
            match self.retry.take() {
                Some(r) => self.start(Attempt::Trusting(r), window, cx),
                None => self.end(
                    ended_card(
                        &tr(cx, "vnc-cert-not-connected", "Not connected"),
                        tr(cx, "vnc-cert-retry", "This attempt can't be retried with the certificate. Reconnect to see it again."),
                        &[Button::Reconnect, Button::Close],
                    ),
                    None,
                    cx,
                ),
            }
            cx.notify();
            return;
        }
        let sha = info.sha256;
        let saved = self
            .pins_file
            .clone()
            .ok_or_else(|| "no data folder".to_string())
            .and_then(|p| Ok((p, self.scope()?)))
            .and_then(|(p, scope)| {
                jettyterm_tlstrust::pins::PinStore::open(&p)
                    .and_then(|mut s| s.insert_new(&scope, &self.host, self.port, CertPin(sha)))
                    .map_err(|e| e.to_string())
            });
        match saved {
            // The pin narrows the next attempts to TLS (the record follows once it connects).
            Ok(true) => match self.retry.take() {
                Some(r) => self.start(Attempt::Trusting(r), window, cx),
                None => self.end(
                    ended_card(
                        &tr(cx, "vnc-cert-trusted-title", "Certificate trusted"),
                        tr(cx, "vnc-cert-trusted-reconnect", "The certificate is trusted for this host and port. Reconnect to use it."),
                        &[Button::Reconnect, Button::Close],
                    ),
                    None,
                    cx,
                ),
            },
            Ok(false) => self.end(
                ended_card(
                    &tr(cx, "vnc-cert-not-connected", "Not connected"),
                    tr(cx, "vnc-cert-already-trusted", "A certificate is already trusted for %host%. This action cannot replace it.")
                        .replace("%host%", &self.address()),
                    &[Button::Close],
                ),
                None,
                cx,
            ),
            Err(e) => self.end(
                ended_card(
                    &tr(cx, "vnc-cert-not-connected", "Not connected"),
                    tr(cx, "remote-cert-save-error", "Couldn't save the trusted certificate: %detail%").replace("%detail%", &e),
                    &[Button::Close],
                ),
                None,
                cx,
            ),
        }
        cx.notify();
    }

    /// The user ended the session (strip, a card's Cancel or Disconnect, Escape on a card).
    fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.end(
            ended_card(
                "Disconnected",
                USER_ENDED,
                &[Button::Reconnect, Button::Close],
            ),
            None,
            cx,
        );
        cx.notify();
    }

    fn press(&mut self, b: Button, window: &mut Window, cx: &mut Context<Self>) {
        match b {
            Button::Disconnect => self.disconnect(cx),
            Button::Close => cx.emit(VncEvent::Close),
            Button::Reconnect => self.reconnect(false, window, cx),
            Button::ReconnectLarger => self.reconnect(true, window, cx),
            Button::EditSession => cx.emit(VncEvent::EditSession(self.entry.id.clone())),
            // Never for PROD (not shown there either).
            Button::SystemClient if self.prod => {}
            Button::SystemClient => {
                cx.emit(VncEvent::OpenInSystemClient(Box::new(self.entry.clone())))
            }
            Button::ConnectWithoutTls if self.prod => self.reconnect(false, window, cx),
            Button::ConnectWithoutTls => match self.retry.take() {
                Some(r) => self.start(Attempt::WithoutTls(r), window, cx),
                None => self.connect(window, cx),
            },
        }
    }

    /// A PROD confirmation: true on the second press within [`ARM`].
    fn confirm(&mut self, what: Armed, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        if self
            .armed
            .is_some_and(|(a, at)| a == what && now.duration_since(at) < ARM)
        {
            self.armed = None;
            return true;
        }
        self.armed = Some((what, now));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ARM).await;
            let _ = this.update(cx, |v, cx| {
                if v.armed.is_some_and(|(_, at)| at.elapsed() >= ARM) {
                    v.armed = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
        false
    }

    fn is_armed(&self, what: Armed) -> bool {
        self.armed
            .is_some_and(|(a, at)| a == what && at.elapsed() < ARM)
    }

    /// The start card's Connect: on PROD the first press arms (after the pin and the record were read).
    fn start_pressed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start(Attempt::New { arm: true }, window, cx);
    }

    fn toggle_view_only(&mut self, cx: &mut Context<Self>) {
        if self.view_only {
            if self.prod && !self.confirm(Armed::Control, cx) {
                return;
            }
            self.view_only = false;
        } else {
            self.release_keyboard(cx);
            self.view_only = true;
        }
        self.toolbar_menu = None;
        cx.emit(VncEvent::StatusChanged);
        cx.notify();
    }

    fn ctrl_alt_del(&mut self, cx: &mut Context<Self>) {
        if !self.input_on() {
            return;
        }
        if self.prod && !self.confirm(Armed::CtrlAltDel, cx) {
            return;
        }
        self.toolbar_menu = None;
        let out = self.keyboard.ctrl_alt_del();
        self.send(&out);
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.session {
            s.refresh();
            cx.emit(VncEvent::StatusChanged);
            let _ = self.drain.unbounded_send(());
        }
        self.toolbar_menu = None;
        cx.notify();
    }

    fn toolbar_action(
        &mut self,
        action: ToolbarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ToolbarAction::TogglePinned => {
                self.toolbar_pinned = !self.toolbar_pinned;
                self.toolbar_visible = self.toolbar_pinned;
                if !self.toolbar_pinned {
                    self.toolbar_menu = None;
                }
                self.toolbar_pending = false;
                self.toolbar_reveal_generation = self.toolbar_reveal_generation.wrapping_add(1);
            }
            ToolbarAction::ToggleCollapsed => {
                self.toolbar_visible = !self.toolbar_visible;
                self.toolbar_pending = false;
                self.toolbar_reveal_generation = self.toolbar_reveal_generation.wrapping_add(1);
                self.toolbar_menu = None;
                window.focus(&self.toolbar_drag_focus, cx);
            }
            ToolbarAction::MoveBy(dx, dy) => {
                let bounds = self.bounds.get();
                let (x, y) = toolbar::constrain_position(
                    self.toolbar_position,
                    (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                );
                self.toolbar_position = (
                    (x + f32::from(dx) * 8.0).clamp(
                        0.0,
                        (f32::from(bounds.size.width) - toolbar::FULL_WIDTH).max(0.0),
                    ),
                    (y + f32::from(dy) * 8.0)
                        .clamp(0.0, (f32::from(bounds.size.height) - 48.0).max(0.0)),
                );
            }
            ToolbarAction::DismissMenus => {
                self.toolbar_menu = None;
                window.focus(&self.toolbar_drag_focus, cx);
            }
            ToolbarAction::Fullscreen => window.toggle_fullscreen(),
            ToolbarAction::ToggleInput => {
                if self.captured {
                    self.release_keyboard(cx);
                } else if self.view_only {
                    self.toggle_view_only(cx);
                    if !self.view_only && self.input_on() {
                        self.capture(window, cx);
                    }
                } else if self.input_on() {
                    self.capture(window, cx);
                }
            }
            ToolbarAction::Shortcuts => {
                self.toolbar_menu = (self.toolbar_menu != Some(toolbar::Menu::Shortcuts))
                    .then_some(toolbar::Menu::Shortcuts);
            }
            ToolbarAction::SendShortcut(shortcut) => self.send_toolbar_shortcut(shortcut, cx),
            ToolbarAction::More => {
                self.toolbar_menu =
                    (self.toolbar_menu != Some(toolbar::Menu::More)).then_some(toolbar::Menu::More);
            }
            ToolbarAction::Refresh => self.refresh(cx),
            ToolbarAction::Reconnect => self.reconnect(false, window, cx),
            ToolbarAction::Disconnect => self.disconnect(cx),
            ToolbarAction::SendFiles => {
                #[cfg(target_os = "macos")]
                self.choose_files(window, cx);
            }
            ToolbarAction::ToggleViewOnly => self.toggle_view_only(cx),
            ToolbarAction::Quality => {
                self.toolbar_menu = (self.toolbar_menu != Some(toolbar::Menu::Quality))
                    .then_some(toolbar::Menu::Quality);
            }
            ToolbarAction::SetQuality(q) => self.set_quality(q, cx),
            ToolbarAction::Clipboard => self.send_local_clipboard(cx),
            ToolbarAction::CopyRemoteClipboard => self.copy_remote_clipboard(cx),
            ToolbarAction::SetZoom(zoom) => {
                self.toolbar_zoom = zoom;
                self.viewport_scroll = Scroll::default();
                self.toolbar_menu = None;
                window.focus(&self.toolbar_drag_focus, cx);
            }
            ToolbarAction::Zoom => {
                self.toolbar_menu =
                    (self.toolbar_menu != Some(toolbar::Menu::Zoom)).then_some(toolbar::Menu::Zoom);
            }
            ToolbarAction::Screenshot if matches!(self.phase, Phase::Connected) => {
                let frame = self.session.as_ref().and_then(|session| {
                    session.with_framebuffer(|frame| {
                        (frame.width(), frame.height(), frame.data().to_vec())
                    })
                });
                if let Some((width, height, pixels)) = frame {
                    crate::remote_view::screenshot::save_pixels(
                        cx,
                        width,
                        height,
                        pixels,
                        &self.host,
                        |view, result, cx| {
                            view.notice = Some((
                                match result {
                                    Ok(path) => format!("Saved screenshot to {}", path.display()),
                                    Err(error) => error,
                                },
                                false,
                            ));
                            cx.notify();
                        },
                    );
                }
            }
            ToolbarAction::Screenshot => {}
        }
        if matches!(
            action,
            ToolbarAction::SendShortcut(_) | ToolbarAction::Reconnect
        ) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn set_quality(&mut self, quality: Quality, cx: &mut Context<Self>) {
        self.quality = quality;
        if let Some(session) = &mut self.session {
            session.quality(quality);
        }
        self.toolbar_menu = None;
        cx.notify();
    }

    fn send_local_clipboard(&mut self, cx: &mut Context<Self>) {
        if !self.input_on() {
            self.login_log(format_args!("clipboard_send input_unavailable"), cx);
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.login_log(format_args!("clipboard_send local_text_unavailable"), cx);
            return;
        };
        self.send_clipboard_text(&text, false, cx);
    }

    fn send_clipboard_text(
        &mut self,
        text: &str,
        paste_utf8: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let latin1_compatible = text.chars().all(|ch| u8::try_from(ch).is_ok());
        let accepted = self.session.as_mut().is_some_and(|session| {
            if paste_utf8 {
                session.paste_utf8(text)
            } else if self.clipboard_utf8 {
                session.cut_utf8(text)
            } else {
                session.cut_text(text)
            }
        });
        self.login_log(
            format_args!(
                "clipboard_send utf8={} latin1_compatible={} queued={accepted}",
                self.clipboard_utf8, latin1_compatible
            ),
            cx,
        );
        if accepted {
            let _ = self.drain.unbounded_send(());
            return true;
        }
        let (key, fallback) = match (self.clipboard_utf8, latin1_compatible) {
            (false, false) => (
                "vnc-clipboard-latin1-unsupported",
                "Text not pasted. This VNC connection uses Latin-1 and cannot send characters such as Chinese or emoji.",
            ),
            (true, _) if text.contains('\0') => (
                "vnc-clipboard-null-character",
                "Text not pasted. The clipboard contains a null character.",
            ),
            _ => (
                "vnc-clipboard-size-limit",
                "Text not pasted. JettyTerm can send up to 64 KiB of VNC clipboard text.",
            ),
        };
        self.clipboard_warning(key, fallback, cx);
        false
    }

    fn clipboard_warning(&self, key: &str, fallback: &str, cx: &mut Context<Self>) {
        cx.emit(VncEvent::Notice(ToastLevel::Warning, tr(cx, key, fallback)));
    }

    fn receive_remote_clipboard(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        if let Some(text) = &text
            && let Some((at, before)) = self.standard_copy_pending.take()
            && at.elapsed() <= STANDARD_COPY_WINDOW
            && self.visible
            && before == cx.read_from_clipboard()
        {
            self.remote_copy_local_hash = Some(clipboard_text_hash(Some(text)));
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
            self.login_log(format_args!("clipboard_copy standard_text_written"), cx);
        }
        self.remote_clipboard_text = text;
        cx.notify();
    }

    fn expect_standard_copy(&mut self, cx: &mut Context<Self>) {
        let before = cx.read_from_clipboard();
        let text = before.as_ref().and_then(gpui::ClipboardItem::text);
        self.remote_copy_local_hash = Some(clipboard_text_hash(text.as_deref()));
        let started = Instant::now();
        self.standard_copy_pending = Some((started, before));
        self.login_log(format_args!("clipboard_copy standard_waiting"), cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STANDARD_COPY_WINDOW).await;
            let _ = this.update(cx, |view, cx| {
                if view.standard_copy_pending.as_ref().is_some_and(|(at, _)| *at == started) {
                    view.standard_copy_pending = None;
                    view.login_log(format_args!("clipboard_copy standard_no_reply"), cx);
                    view.clipboard_warning(
                        "vnc-clipboard-no-remote-text",
                        "No new clipboard text arrived from the remote desktop. Select text in the remote app and copy it again.",
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn copy_remote_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.apple_clipboard_fetch {
            self.apple_copy_task = None;
            self.fetch_apple_clipboard(ClipboardFetch::Manual, cx);
            return;
        }
        if matches!(self.phase, Phase::Connected)
            && self.visible
            && let Some(text) = &self.remote_clipboard_text
        {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
            self.login_log(format_args!("clipboard_copy remote_text_written"), cx);
        } else {
            self.login_log(format_args!("clipboard_copy remote_text_unavailable"), cx);
            self.clipboard_warning(
                "vnc-clipboard-no-remote-text",
                "No new clipboard text arrived from the remote desktop. Select text in the remote app and copy it again.",
                cx,
            );
        }
    }

    fn fetch_apple_clipboard(&mut self, fetch: ClipboardFetch, cx: &mut Context<Self>) {
        if self.input_on()
            && let Some(session) = &mut self.session
        {
            session.fetch_clipboard();
            self.apple_clipboard_pending = Some(fetch);
            let _ = self.drain.unbounded_send(());
            self.login_log(format_args!("clipboard_copy apple_fetch_queued"), cx);
        }
    }

    fn fetch_after_remote_copy(&mut self, cx: &mut Context<Self>) {
        let before = cx.read_from_clipboard();
        let text = before.as_ref().and_then(gpui::ClipboardItem::text);
        self.remote_copy_local_hash = Some(clipboard_text_hash(text.as_deref()));
        self.apple_clipboard_pending = None;
        self.apple_copy_task = Some(cx.spawn(async move |this, cx| {
            // The remote application handles the copy key before we request its pasteboard.
            cx.background_executor().timer(APPLE_COPY_DELAY).await;
            let _ = this.update(cx, |view, cx| {
                view.fetch_apple_clipboard(ClipboardFetch::AfterCopy(before), cx);
            });
        }));
    }

    fn send_toolbar_shortcut(&mut self, shortcut: Shortcut, cx: &mut Context<Self>) {
        if !self.input_on() {
            return;
        }
        if shortcut == Shortcut::CtrlAltDelete {
            self.ctrl_alt_del(cx);
            self.toolbar_menu = None;
            return;
        }
        use jettyterm_remote_display::input::Mods;
        let out = match shortcut {
            Shortcut::CtrlAltDelete => unreachable!(),
            Shortcut::Escape => self.keyboard.key_down("escape", None, Mods::default()),
            Shortcut::AltTab => self.keyboard.key_down(
                "tab",
                None,
                Mods {
                    alt: true,
                    ..Default::default()
                },
            ),
            Shortcut::CtrlAltTab => self.keyboard.key_down(
                "tab",
                None,
                Mods {
                    control: true,
                    alt: true,
                    ..Default::default()
                },
            ),
            Shortcut::AltF4 => self.keyboard.key_down(
                "f4",
                None,
                Mods {
                    alt: true,
                    ..Default::default()
                },
            ),
            Shortcut::Windows => self.keyboard.tap_platform_key(),
        };
        self.send(&out);
        self.toolbar_menu = None;
        cx.notify();
    }

    /// Whether input goes to the remote (VNC-UI-R4 M8): connected, shown, the picture up to date
    /// (`input_allowed`), not view-only.
    fn input_on(&self) -> bool {
        matches!(self.phase, Phase::Connected)
            && !self.view_only
            && self.visible
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.sequence().input_allowed())
    }

    /// Sends input commands. A refused command resets the keyboard (VNC-UI-R4 M3): a modifier the view believes
    /// held may never have reached the server.
    fn send(&mut self, cmds: &[jettyterm_vnc::proto::Command]) {
        if cmds.is_empty() {
            return;
        }
        #[cfg(test)]
        self.sent_for_test
            .extend(cmds.iter().map(|c| format!("{c:?}")));
        let Some(s) = &mut self.session else { return };
        if !s.input(cmds) {
            let reset = self.keyboard.release_all();
            s.input(&reset);
            if s.take_refused() > 0 {
                self.notice = Some((
                    "Input faster than the connection accepts: some keys were not sent.".into(),
                    true,
                ));
            }
        }
        if s.backlog() > 0 {
            let _ = self.drain.unbounded_send(());
        }
    }

    /// Sends what waits; true while something still waits.
    fn flush(&mut self) -> bool {
        match &mut self.session {
            Some(s) => {
                s.flush();
                s.backlog() > 0
            }
            None => false,
        }
    }

    fn intercept(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.focus.is_focused(window) || self.marked.is_some() {
            return false;
        }
        if shift_primary(k) {
            match k.key.as_str() {
                // Let the workspace handle its Files shortcut even during remote input capture.
                "l" => return false,
                "c" if self.visible && matches!(self.phase, Phase::Connected) => {
                    self.copy_remote_clipboard(cx);
                    return true;
                }
                "v" if self.input_on() => {
                    self.send_local_clipboard(cx);
                    return true;
                }
                _ => {}
            }
        }
        if !self.captured || !self.input_on() {
            return false;
        }
        if k.key == "f6" && !k.modifiers.modified() {
            return false;
        }
        self.keyboard.note_down(&k.key);
        if is_release_chord(k) {
            self.release_keyboard(cx);
            return true;
        }
        #[cfg(target_os = "macos")]
        if self.file_chord(k, window, cx) {
            return true;
        }
        if os_reserved(k) {
            return false;
        }
        // Text goes through the OS text-input system (see `replace_text_in_range`).
        if is_text_key(&k.key, k.key_char.as_deref(), mods(&k.modifiers)) {
            return false;
        }
        let mut modifiers = mods(&k.modifiers);
        let command_clipboard = modifiers.platform
            && !modifiers.alt
            && !modifiers.shift
            && !modifiers.control
            && matches!(k.key.as_str(), "c" | "v");
        let apple_clipboard = command_clipboard && self.apple_clipboard_fetch;
        let standard_clipboard = cfg!(target_os = "macos")
            && command_clipboard
            && !self.apple_clipboard_fetch
            && self.session.as_ref().is_some_and(|session| {
                matches!(
                    session.sequence().auth(),
                    Some(
                        Auth::None
                            | Auth::VncAuth
                            | Auth::X509None
                            | Auth::X509Vnc
                            | Auth::X509Plain
                    )
                )
            });
        if standard_clipboard {
            modifiers.platform = false;
            modifiers.control = true;
            if k.key == "c" {
                self.expect_standard_copy(cx);
            }
        }
        if ((apple_clipboard && self.clipboard_utf8) || standard_clipboard)
            && k.key == "v"
            && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            && self.remote_copy_local_hash != Some(clipboard_text_hash(Some(&text)))
        {
            let paste_utf8 = standard_clipboard && self.clipboard_utf8;
            if paste_utf8 {
                let releases = self.keyboard.modifiers_changed(Default::default());
                self.send(&releases);
            }
            let queued = self.send_clipboard_text(&text, paste_utf8, cx);
            if paste_utf8 {
                return true;
            }
            if standard_clipboard && !queued {
                return true;
            }
        }
        let out = self
            .keyboard
            .key_down(&k.key, k.key_char.as_deref(), modifiers);
        self.send(&out);
        if apple_clipboard && k.key == "c" {
            self.fetch_after_remote_copy(cx);
        }
        true
    }

    fn capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.input_on() && !self.captured {
            self.captured = true;
            cx.emit(VncEvent::StatusChanged);
            self.keyboard.begin_capture();
            cx.notify();
        }
    }

    fn release_keyboard(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        self.files.input();
        self.armed = None;
        self.marked = None;
        let out = self.keyboard.release_all();
        self.mouse.release_all();
        self.mouse_buttons = 0;
        if matches!(self.phase, Phase::Connected) {
            self.send(&out);
            self.send(&[jettyterm_vnc::proto::Command::ReleaseAll]);
        }
        if self.captured {
            self.captured = false;
            cx.emit(VncEvent::StatusChanged);
            cx.notify();
        }
    }

    fn remote_point(&self, pos: gpui::Point<Pixels>) -> Option<(u16, u16)> {
        if !matches!(self.phase, Phase::Connected) || self.remote.0 == 0 {
            return None;
        }
        let b = self.bounds.get();
        let viewport = self
            .viewport_scroll
            .layout(b, self.remote, self.toolbar_zoom);
        Some(
            viewport
                .fit
                .to_remote(f32::from(pos.x - b.origin.x), f32::from(pos.y - b.origin.y)),
        )
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        self.files.input();
        if self.toolbar_hit_areas.contains(ev.position) {
            return;
        }
        if matches!(self.phase, Phase::Connected) {
            let viewport =
                self.viewport_scroll
                    .layout(self.bounds.get(), self.remote, self.toolbar_zoom);
            if !viewport.content.contains(&ev.position) {
                if self.viewport_scroll.press(
                    &viewport,
                    ev.position,
                    ev.button == MouseButton::Left,
                ) {
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
        }
        self.toolbar_menu = None;
        if matches!(self.phase, Phase::Connected) || !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        let Some((x, y)) = self.remote_point(ev.position) else {
            return;
        };
        if !self.input_on() {
            return;
        }
        if !self.captured {
            // The first click takes the keyboard; it is also delivered.
            self.capture(window, cx);
        }
        if let Some(b) = vnc_button(ev.button) {
            let c = self.mouse.button(b, true, x, y);
            self.mouse_buttons |= b;
            self.send(&[c]);
            if b == mouse_button::RIGHT {
                self.login_log(format_args!("pointer_right down=true"), cx);
            }
        }
        cx.stop_propagation();
    }

    fn mouse_up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.button == MouseButton::Left && self.viewport_scroll.release() {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let Some(b) = vnc_button(ev.button) else {
            return;
        };
        if !self.captured || self.mouse_buttons & b == 0 {
            return;
        }
        self.mouse_buttons &= !b;
        let Some((x, y)) = self.remote_point(ev.position) else {
            return;
        };
        let c = self.mouse.button(b, false, x, y);
        self.send(&[c]);
        if b == mouse_button::RIGHT {
            self.login_log(format_args!("pointer_right down=false"), cx);
        }
        cx.stop_propagation();
    }

    fn toolbar_pointer(&mut self, pointer: Option<gpui::Point<Pixels>>, cx: &mut Context<Self>) {
        if self.toolbar_pinned || !self.visible || !matches!(self.phase, Phase::Connected) {
            return;
        }
        if !self.toolbar_visible
            || pointer.is_some_and(|point| self.toolbar_hit_areas.contains(point))
        {
            if self.toolbar_pending {
                self.toolbar_pending = false;
                self.toolbar_reveal_generation = self.toolbar_reveal_generation.wrapping_add(1);
            }
            return;
        }
        if self.toolbar_pending {
            return;
        }

        self.toolbar_pending = true;
        self.toolbar_reveal_generation = self.toolbar_reveal_generation.wrapping_add(1);
        let generation = self.toolbar_reveal_generation;
        let delay = toolbar::hide_delay(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |view, cx| {
                if view.toolbar_reveal_generation != generation {
                    return;
                }
                view.toolbar_pending = false;
                if !view.visible || !matches!(view.phase, Phase::Connected) {
                    return;
                }
                view.toolbar_visible = false;
                view.toolbar_menu = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, _: &mut Context<Self>) {
        if self.viewport_scroll.dragging() {
            return;
        }
        // No hover moves before capture (VNC-UI-R4 M1): passing over a tab never moves the remote pointer.
        if !self.captured || !self.input_on() {
            return;
        }
        if self.toolbar_hit_areas.contains(ev.position) {
            return;
        }
        if self.mouse_buttons == 0
            && !self
                .viewport_scroll
                .layout(self.bounds.get(), self.remote, self.toolbar_zoom)
                .content
                .contains(&ev.position)
        {
            return;
        }
        let Some((x, y)) = self.remote_point(ev.position) else {
            return;
        };
        let c = self.mouse.moved(x, y);
        self.send(&[c]);
    }

    fn scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let viewport =
            self.viewport_scroll
                .layout(self.bounds.get(), self.remote, self.toolbar_zoom);
        if self.viewport_scroll.dragging() || !viewport.content.contains(&ev.position) {
            return;
        }
        if self.toolbar_hit_areas.contains(ev.position)
            || !self.captured
            || !self.input_on()
            || self.remote_point(ev.position).is_none()
        {
            return;
        }
        let out = match ev.delta {
            ScrollDelta::Pixels(p) => self.mouse.scroll(f32::from(p.x), f32::from(p.y), false),
            ScrollDelta::Lines(p) => self.mouse.scroll(p.x, p.y, true),
        };
        self.send(&out);
        cx.stop_propagation();
    }

    /// Escape on a card that holds the server (or a hard stop) means Cancel / Disconnect (VNC-UI-R4).
    fn escape_cancels(&self) -> bool {
        match &self.phase {
            Phase::Connecting(_)
            | Phase::Unencrypted
            | Phase::Password(_)
            | Phase::AppleSessionChoice { .. }
            | Phase::AppleSessionSubmitted
            | Phase::AppleSessionWaiting
            | Phase::Trust(_)
            | Phase::Changed { .. } => true,
            Phase::Ended { card, .. } => card.kind == CardKind::Downgrade,
            Phase::Start | Phase::Connected => false,
        }
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        if key == "f6"
            && !ev.keystroke.modifiers.modified()
            && matches!(self.phase, Phase::Connected)
        {
            let focus_toolbar = if self.toolbar_pinned && self.toolbar_visible {
                !self.toolbar_drag_focus.contains_focused(window, cx)
            } else {
                self.toolbar_visible = !self.toolbar_visible;
                self.toolbar_visible
            };
            if focus_toolbar {
                self.release_keyboard(cx);
                window.focus(&self.toolbar_drag_focus, cx);
            } else {
                self.toolbar_menu = None;
                window.focus(&self.focus, cx);
            }
            self.toolbar_pending = false;
            self.toolbar_reveal_generation = self.toolbar_reveal_generation.wrapping_add(1);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        match &self.phase {
            Phase::Connected
                if !self.captured
                    && self.focus.is_focused(window)
                    && key == "enter"
                    && self.input_on() =>
            {
                self.capture(window, cx);
                cx.stop_propagation();
            }
            Phase::Password(_)
                if key == "enter" && self.vault_task.is_none() && !self.on_card_button(window) =>
            {
                self.sign_in(cx);
                cx.stop_propagation();
            }
            _ if key == "escape" && self.escape_cancels() => {
                self.disconnect(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn key_up(&mut self, ev: &KeyUpEvent, window: &mut Window, _: &mut Context<Self>) {
        if !self.captured
            || self.marked.is_some()
            || !self.input_on()
            || !self.focus.is_focused(window)
        {
            return;
        }
        let out = self
            .keyboard
            .key_up(&ev.keystroke.key, mods(&ev.keystroke.modifiers));
        self.send(&out);
    }

    fn modifiers_changed(
        &mut self,
        ev: &ModifiersChangedEvent,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        if self.captured && self.input_on() {
            let out = self.keyboard.modifiers_changed(mods(&ev.modifiers));
            self.send(&out);
        }
    }

    fn takes_text(&self) -> bool {
        self.captured && self.input_on()
    }

    fn card_shown(&self) -> bool {
        !matches!(self.phase, Phase::Connected)
    }

    fn on_card_button(&self, window: &Window) -> bool {
        self.stops[..self.stop_count.get()]
            .iter()
            .any(|s| s.is_focused(window))
    }

    /// The card's Tab stops in visual order: the password card's fields, then
    /// the buttons, then a Details toggle.
    fn card_stops(&self, cx: &App) -> Vec<FocusHandle> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Password(kind) if self.vault_task.is_none() => {
                if kind == CredentialKind::UserPassword {
                    out.push(self.user.read(cx).focus_handle(cx));
                }
                out.push(self.password.read(cx).focus_handle(cx));
            }
            _ => {}
        }
        out.extend(self.stops[..self.stop_count.get()].iter().cloned());
        if matches!(
            &self.phase,
            Phase::Ended {
                detail: Some(_),
                ..
            }
        ) {
            out.push(self.stops[DETAILS].clone());
        }
        out
    }

    /// Tab and Shift+Tab stay on the shown card.
    fn tab_card(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.card_stops(cx);
        if stops.is_empty() {
            return;
        }
        let at = stops.iter().position(|s| s.contains_focused(window, cx));
        let next = match (at, back) {
            (None, false) => 0,
            (None, true) => stops.len() - 1,
            (Some(i), false) => (i + 1) % stops.len(),
            (Some(i), true) => (i + stops.len() - 1) % stops.len(),
        };
        window.focus(&stops[next], cx);
    }

    fn tab_action(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.card_shown()
            && !matches!(
                self.phase,
                Phase::Connecting(_) | Phase::AppleSessionSubmitted
            )
        {
            self.tab_card(back, window, cx);
        } else {
            cx.propagate();
        }
    }

    fn card_key_capture(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if matches!(self.phase, Phase::Password(_)) && k.key == "tab" && plain_tab(&k.modifiers) {
            self.tab_card(k.modifiers.shift, window, cx);
            cx.stop_propagation();
        }
    }

    /// The card's default focus (VNC-UI-R4, review VNC-VIEW-R1 B1): the password field (the user name only when it
    /// is empty); the pane while connecting (Escape cancels); else the first button, which is Cancel on the
    /// security confirmation and trust cards, so Enter never grants consent or trusts a certificate.
    fn focus_first_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = match self.phase {
            Phase::Password(_) if self.vault_task.is_some() => None,
            Phase::Password(kind) => {
                let user_empty = self.user.read(cx).text().trim().is_empty();
                Some(if kind == CredentialKind::UserPassword && user_empty {
                    self.user.read(cx).focus_handle(cx)
                } else {
                    self.password.read(cx).focus_handle(cx)
                })
            }
            Phase::Connecting(_) | Phase::AppleSessionSubmitted | Phase::Connected => None,
            _ => (self.stop_count.get() > 0).then(|| self.stops[0].clone()),
        };
        match first {
            Some(s) => window.focus(&s, cx),
            None => window.focus(&self.focus, cx),
        }
    }

    fn upload(&mut self) {
        let Some(s) = &self.session else { return };
        let tiles = &mut self.tiles;
        let retired = &mut self.retired;
        let generation = &mut self.generation;
        s.with_framebuffer(|fb| tiles::upload(fb, tiles, retired, generation));
    }

    #[cfg(test)]
    pub(crate) fn ended_for_test(&mut self, card: Card, cx: &mut Context<Self>) {
        self.end(card, Some("text from the server".into()), cx);
    }

    #[cfg(test)]
    pub(crate) fn add_tile_for_test(
        &mut self,
        fb: &jettyterm_remote_display::Framebuffer,
        rect: Rect,
    ) {
        let image = tile_image(fb, rect).expect("tile");
        self.tiles.push(Tile { rect, image });
    }
}

fn vnc_button(b: MouseButton) -> Option<u8> {
    match b {
        MouseButton::Left => Some(mouse_button::LEFT),
        MouseButton::Middle => Some(mouse_button::MIDDLE),
        MouseButton::Right => Some(mouse_button::RIGHT),
        _ => None,
    }
}

const USER_ENDED: &str = "You ended the session.";
const SERVER_CLOSED: &str = "The server closed the connection (the computer was shut down, the user logged out, or the \
                     VNC server stopped).";

fn localized_protocol_error(body: &str, cx: &App) -> Option<String> {
    let code = body
        .strip_prefix("The server sent something JettyTerm can't read (error ")?
        .strip_suffix(").")?;
    Some(tr(cx, "vnc-card-protocol-body", body).replace("%code%", code))
}

fn localized_card_text(card: &Card, cx: &App) -> (String, String) {
    let certificate_policy_body = localized_certificate_policy_body(&card.body, cx);
    let title = match card.title.as_str() {
        "Not a VNC server" => tr(cx, "vnc-card-not-vnc-title", &card.title),
        "The server refused the connection" => tr(cx, "vnc-card-refused-title", &card.title),
        "Connection closed" => tr(cx, "vnc-card-closed-title", &card.title),
        "TLS did not start" => tr(cx, "vnc-card-tls-start-title", &card.title),
        "TLS failed" => tr(cx, "vnc-card-tls-title", &card.title),
        "This server used TLS before" => tr(cx, "vnc-cert-downgrade-title", &card.title),
        "Not connected: PROD needs encryption" if certificate_policy_body.is_some() => {
            tr(cx, "vnc-cert-prod-title", &card.title)
        }
        "Not connected" if certificate_policy_body.is_some() => {
            tr(cx, "vnc-cert-not-connected", &card.title)
        }
        "Sign-in locked" => tr(cx, "vnc-card-locked-title", &card.title),
        "Wrong password" => tr(cx, "vnc-card-password-title", &card.title),
        "Timed out" => tr(cx, "vnc-card-timeout-title", &card.title),
        "Protocol error" => tr(cx, "vnc-card-protocol-title", &card.title),
        "Disconnected" => tr(cx, "vnc-card-disconnected-title", "Disconnected"),
        "Kerberos sign-in failed" => {
            tr(cx, "vnc-kerberos-failure-title", "Kerberos sign-in failed")
        }
        "Could not connect" => tr(cx, "vnc-card-connect-failed-title", "Could not connect"),
        "Not connected: TLS required" => tr(
            cx,
            "vnc-card-tls-required-title",
            "Not connected: TLS required",
        ),
        "Security not supported" => tr(
            cx,
            "vnc-card-security-unsupported-title",
            "Security not supported",
        ),
        _ => card.title.clone(),
    };
    let card_body = match card.body.as_str() {
        "The server closed the connection before showing the desktop." => {
            tr(cx, "vnc-card-closed-desktop", &card.body)
        }
        "The server closed the connection during sign-in." => {
            tr(cx, "vnc-card-closed-auth", &card.body)
        }
        "The server closed the connection during TLS." => tr(cx, "vnc-card-closed-tls", &card.body),
        "The server closed the connection while agreeing on security." => {
            tr(cx, "vnc-card-closed-security", &card.body)
        }
        "The server closed the connection at once." => tr(cx, "vnc-card-closed-now", &card.body),
        "TLS failed." => tr(cx, "vnc-card-tls", &card.body),
        "The TLS handshake failed." => tr(cx, "vnc-card-tls-handshake", &card.body),
        "The server's TLS version is too old." => tr(cx, "vnc-card-tls-version", &card.body),
        "The host name can't be used to check a certificate." => {
            tr(cx, "vnc-card-tls-name", &card.body)
        }
        "The server sent unencrypted data where TLS should start. JettyTerm stopped; nothing was sent." => {
            tr(cx, "vnc-card-tls-start", &card.body)
        }
        "The server refuses sign-ins for now (too many failed attempts). Wait before trying again." => {
            tr(cx, "vnc-card-locked", &card.body)
        }
        "The server did not accept the password." => tr(cx, "vnc-card-password", &card.body),
        "The server did not answer in time." => tr(cx, "vnc-card-timeout", &card.body),
        "The server stopped reading what JettyTerm sends." => tr(cx, "vnc-card-write", &card.body),
        "No answer for 5 minutes. Nothing was sent." => tr(cx, "vnc-card-wait", &card.body),
        "A network error ended the connection." => tr(cx, "vnc-card-network", &card.body),
        "The host did not answer." => tr(cx, "vnc-card-no-answer", &card.body),
        "The connection was reset." => tr(cx, "vnc-card-reset", &card.body),
        "Nothing accepts connections on that port: is the VNC server running?" => {
            tr(cx, "vnc-card-refused", &card.body)
        }
        "The host name could not be found." => tr(cx, "vnc-card-resolve", &card.body),
        "The server gave no reason." => tr(cx, "vnc-card-no-reason", &card.body),
        "The server gave a reason (see Details)." => tr(cx, "vnc-card-reason", &card.body),
        "This port does not answer like a VNC server. Check the port." => {
            tr(cx, "vnc-card-not-vnc", &card.body)
        }
        "This port answers like an SSH server, not a VNC server. Check the port." => {
            tr(cx, "vnc-card-ssh", &card.body)
        }
        USER_ENDED => tr(cx, "vnc-card-user-ended", USER_ENDED),
        SERVER_CLOSED => tr(cx, "vnc-card-server-closed", SERVER_CLOSED),
        "Check your Kerberos ticket and the server name, or use the system VNC app." => tr(
            cx,
            "vnc-kerberos-failure-body",
            "Check your Kerberos ticket and the server name, or use the system VNC app.",
        ),
        "The network can't reach the host." => tr(
            cx,
            "vnc-card-connect-failed-body",
            "The network can't reach the host.",
        ),
        _ => localized_protocol_error(&card.body, cx)
            .or_else(|| localized_tls_required_body(&card.body, cx))
            .or_else(|| localized_security_unsupported_body(&card.body, cx))
            .or(certificate_policy_body)
            .unwrap_or_else(|| card.body.clone()),
    };
    (title, card_body)
}

fn localized_certificate_policy_body(body: &str, cx: &App) -> Option<String> {
    if let Some(detail) = body.strip_prefix("It now offers no TLS (RFB 3.") {
        let (version, offers) = detail.split_once(", offers: ")?;
        let (offers, recovery) =
            offers.split_once("). JettyTerm stopped before sending a password or any input.")?;
        let mut message = tr(
            cx,
            "vnc-cert-downgrade-body",
            "It now offers no TLS (RFB 3.%version%, offers: %offered%). JettyTerm stopped before sending a password or any input.",
        )
        .replace("%version%", version)
        .replace("%offered%", &localized_security_offers(offers, cx));
        if !recovery.is_empty() {
            let recovery = recovery.strip_prefix(' ')?;
            if recovery
                != "If the server was really reconfigured: Edit session > Forget TLS record…"
            {
                return None;
            }
            message.push(' ');
            message.push_str(&tr(cx, "vnc-cert-downgrade-recovery", recovery));
        }
        return Some(message);
    }

    let (prefix, detail) = if let Some(detail) =
        body.strip_prefix("PROD never connects without encryption. ")
    {
        (
            Some((
                "vnc-cert-prod-policy",
                "PROD never connects without encryption. %reason% JettyTerm stopped before sending a password or any input.",
            )),
            detail,
        )
    } else if let Some(detail) =
        body.strip_prefix("This session requires TLS (Require TLS is on). ")
    {
        (
            Some((
                "vnc-cert-required-policy",
                "This session requires TLS (Require TLS is on). %reason% JettyTerm stopped before sending a password or any input.",
            )),
            detail,
        )
    } else {
        (None, body)
    };
    let detail = if prefix.is_some() {
        detail.strip_suffix(" JettyTerm stopped before sending a password or any input.")?
    } else {
        detail
    };
    let reason = match detail {
        "The server's VeNCrypt list is empty." => tr(cx, "vnc-cert-vencrypt-empty", detail),
        "The server's VeNCrypt offers no X.509 certificate." => {
            tr(cx, "vnc-cert-vencrypt-no-x509", detail)
        }
        _ => return None,
    };
    Some(match prefix {
        Some((key, fallback)) => tr(cx, key, fallback).replace("%reason%", &reason),
        None => reason,
    })
}

fn ended_card(title: &str, body: impl Into<String>, buttons: &[Button]) -> Card {
    Card {
        kind: CardKind::Ended,
        title: title.into(),
        body: body.into(),
        buttons: buttons.to_vec(),
    }
}

fn auth_label(auth: Auth) -> (&'static str, &'static str, u32) {
    match auth {
        Auth::None => ("vnc-auth-none", "No password", color::WARN),
        Auth::X509None => (
            "vnc-auth-x509-none",
            "No password · TLS",
            color::TEXT_TERTIARY,
        ),
        Auth::VncAuth => ("vnc-auth-vnc", "VNC password", color::TEXT_TERTIARY),
        Auth::X509Vnc => (
            "vnc-auth-x509-vnc",
            "VNC password · TLS",
            color::TEXT_TERTIARY,
        ),
        Auth::X509Plain => (
            "vnc-auth-x509-plain",
            "User + password · TLS",
            color::TEXT_TERTIARY,
        ),
        Auth::AppleRsaSrp => (
            "vnc-auth-apple-rsa-srp",
            "Apple RSA-SRP · experimental legacy security",
            color::WARN,
        ),
        Auth::AppleGss => (
            "vnc-auth-apple-gss",
            "Apple Kerberos · experimental legacy security",
            color::WARN,
        ),
        Auth::AppleSrp => (
            "vnc-auth-apple-srp",
            "Apple SRP · experimental legacy security",
            color::WARN,
        ),
    }
}

fn apple_security_disclosure(chosen: Option<u8>) -> Option<(&'static str, &'static str)> {
    match chosen? {
        security::APPLE_RSA_SRP => Some((
            "vnc-disclosure-apple-rsa-srp",
            "Experimental Apple legacy security (type 33). It is not TLS and does not verify the server certificate. Its AES-CBC records use a plain SHA-1 trailer, not a keyed MAC.",
        )),
        security::APPLE_GSS => Some((
            "vnc-disclosure-apple-gss",
            "Experimental Apple legacy security (type 35). It is not TLS and does not verify the server certificate. Its AES-CBC records use a plain SHA-1 trailer, not a keyed MAC.",
        )),
        security::APPLE_SRP => Some((
            "vnc-disclosure-apple-srp",
            "Experimental Apple legacy security (type 36). It is not TLS and does not verify the server certificate. Its AES-CBC records use a plain SHA-1 trailer, not a keyed MAC.",
        )),
        _ => None,
    }
}

/// A card button's label and look. Disconnect on a downgrade stop is the only, and so the primary, way on.
fn button_face(b: Button, cx: &App) -> (String, ButtonKind) {
    match b {
        Button::Disconnect => (
            tr(cx, "vnc-button-disconnect", "Disconnect"),
            ButtonKind::Secondary,
        ),
        Button::Close => (tr(cx, "vnc-button-close", "Close"), ButtonKind::Secondary),
        Button::Reconnect => (
            tr(cx, "vnc-button-reconnect", "Reconnect"),
            ButtonKind::Secondary,
        ),
        Button::ReconnectLarger => (
            tr(
                cx,
                "vnc-button-reconnect-larger",
                "Reconnect once with the larger limit",
            ),
            ButtonKind::Secondary,
        ),
        Button::EditSession => (
            tr(cx, "vnc-button-edit-session", "Edit session…"),
            ButtonKind::Secondary,
        ),
        Button::SystemClient => (
            tr(cx, "vnc-button-system-client", "Open in system VNC app"),
            ButtonKind::Ghost,
        ),
        Button::ConnectWithoutTls => (
            tr(cx, "vnc-button-connect-without-tls", "Connect without TLS…"),
            ButtonKind::Ghost,
        ),
    }
}

fn localized_tls_required_body(body: &str, cx: &App) -> Option<String> {
    let detail = body.strip_prefix(
        "This session requires TLS (Require TLS is on). The server offers no TLS (RFB 3.",
    )?;
    let (version, offered) = detail.split_once(", offers: ")?;
    let offered =
        offered.strip_suffix("). JettyTerm stopped before sending a password or any input.")?;
    Some(
        tr(
            cx,
            "vnc-card-tls-required-body",
            "This session requires TLS (Require TLS is on). The server offers no TLS (RFB 3.%version%, offers: %offered%). JettyTerm stopped before sending a password or any input.",
        )
        .replace("%version%", version)
        .replace("%offered%", &localized_security_offers(offered, cx)),
    )
}

fn localized_security_unsupported_body(body: &str, cx: &App) -> Option<String> {
    let detail = body
        .strip_prefix("The server offers only security JettyTerm does not support yet (RFB 3.")?;
    let (version, offered) = detail.split_once(", offers: ")?;
    let offered = offered.strip_suffix(").")?;
    Some(
        tr(
            cx,
            "vnc-card-security-unsupported-body",
            "The server offers only security types the built-in VNC engine does not support (RFB 3.%version%, offered: %offered%). The system VNC app may support them.",
        )
        .replace("%version%", version)
        .replace("%offered%", &localized_security_offers(offered, cx)),
    )
}

fn localized_security_offers(offered: &str, cx: &App) -> String {
    offered
        .split(", ")
        .map(|name| {
            if let Some(number) = name.strip_prefix("type ") {
                return tr(cx, "vnc-security-type", "type %type%").replace("%type%", number);
            }
            match name {
                "Apple (macOS Screen Sharing)" => tr(
                    cx,
                    "vnc-security-apple-screen-sharing",
                    "Apple (macOS Screen Sharing)",
                ),
                "VNC password" => tr(cx, "vnc-security-vnc-password", "VNC password"),
                "TLS (anonymous)" => tr(cx, "vnc-security-tls-anonymous", "TLS (anonymous)"),
                "VeNCrypt without X.509" => tr(cx, "vnc-cert-offer-no-x509", name),
                "nothing" => tr(cx, "vnc-security-nothing", "nothing"),
                _ => name.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl VncView {
    /// One card button in Tab order slot `i`.
    fn card_button(
        &self,
        i: usize,
        label: impl Into<gpui::SharedString>,
        kind: ButtonKind,
        on: impl Fn(&mut VncView, &mut Window, &mut Context<VncView>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        Workspace::button_kind(("vnc-card-button", i), "", label, kind)
            .track_focus(&self.stops[i])
            .on_click(cx.listener(move |this, _, window, cx| on(this, window, cx)))
            .into_any_element()
    }

    fn buttons_row(&self, buttons: Vec<gpui::AnyElement>) -> gpui::Div {
        self.stop_count.set(buttons.len());
        div().flex().flex_wrap().gap_2().children(buttons)
    }

    fn policy_card(&self, card: &Card, detail: Option<&str>, cx: &mut Context<Self>) -> gpui::Div {
        let col = match card.kind {
            CardKind::Downgrade | CardKind::Policy => color::WARN,
            CardKind::Ended => color::TEXT_SECONDARY,
        };
        let (title, card_body) = localized_card_text(card, cx);
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(card_body, col));
        if let Some(d) = detail {
            let open = self.details_open;
            body = body
                .child(
                    crate::workspace::focusable(div().id("vnc-details"))
                        .track_focus(&self.stops[DETAILS])
                        .role(Role::Button)
                        .aria_label(if open { "Hide details" } else { "Details" })
                        .aria_expanded(open)
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.details_open = !this.details_open;
                            cx.notify();
                        }))
                        .child(format!(
                            "{} {}",
                            if open { "▾" } else { "▸" },
                            tr(cx, "vnc-card-details", "Details")
                        )),
                )
                .when(open, |b| {
                    b.child(chrome::note(
                        tr(cx, "vnc-card-server-text", "Text from the server:"),
                        color::TEXT_TERTIARY,
                    ))
                    .child(
                        chrome::note(d.to_string(), color::TEXT_TERTIARY)
                            .font_family(theme::MONO_FONT),
                    )
                });
        }
        let buttons = card_buttons(self.prod, card)
            .into_iter()
            .enumerate()
            .map(|(i, b)| {
                let (label, kind) = button_face(b, cx);
                self.card_button(
                    i,
                    label,
                    kind,
                    move |this, window, cx| this.press(b, window, cx),
                    cx,
                )
            })
            .collect();
        chrome::card_frame(self.prod, title, body.child(self.buttons_row(buttons)))
    }

    fn start_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let armed = self.is_armed(Armed::Connect);
        let (title, text) = if self.prod {
            (
                format!("Connect to PROD {}?", self.address()),
                "PROD: JettyTerm connects only with TLS, and the desktop opens view-only.",
            )
        } else {
            (format!("Connect to {}?", self.address()), "")
        };
        let label = if armed {
            "Press again to connect"
        } else {
            "Connect"
        };
        let kind = if self.prod {
            ButtonKind::Danger
        } else {
            ButtonKind::Primary
        };
        let buttons = vec![
            self.card_button(
                0,
                label,
                kind,
                |this, window, cx| this.start_pressed(window, cx),
                cx,
            ),
            self.card_button(
                1,
                "Close",
                ButtonKind::Secondary,
                |_, _, cx| cx.emit(VncEvent::Close),
                cx,
            ),
        ];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!text.is_empty(), |d| {
                d.child(chrome::note(text, color::TEXT_SECONDARY))
            })
            .when(armed, |d| {
                d.child(chrome::note(
                    "Press Connect again within 5 seconds to connect to this PROD host.",
                    color::WARN,
                ))
            })
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, title, body)
    }

    fn connecting_card(&self, s: Stage, cx: &mut Context<Self>) -> gpui::Div {
        let buttons = vec![self.card_button(
            0,
            tr(cx, "vnc-button-cancel", "Cancel"),
            ButtonKind::Secondary,
            |this, _, cx| this.disconnect(cx),
            cx,
        )];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(
                format!("{} {}", self.address(), stage_text(s, cx)),
                color::TEXT_SECONDARY,
            ))
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, tr(cx, "vnc-card-connecting", "Connecting"), body)
    }

    fn waiting_line(&self) -> Option<gpui::Div> {
        self.stopped_waiting.map(|_| {
            chrome::note(
                "Submitting your answer starts a new connection.",
                color::TEXT_TERTIARY,
            )
        })
    }

    fn apple_session_card(
        &self,
        choices: Option<(u64, bool, bool)>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut buttons = vec![self.card_button(
            0,
            tr(cx, "vnc-button-cancel", "Cancel"),
            ButtonKind::Secondary,
            |this, _, cx| this.disconnect(cx),
            cx,
        )];
        let (title, note) = if let Some((nonce, share, separate)) = choices {
            if share {
                buttons.push(self.card_button(
                    buttons.len(),
                    tr(cx, "vnc-apple-session-share", "Share screen"),
                    ButtonKind::Secondary,
                    move |this, _, cx| this.choose_apple_session(nonce, false, cx),
                    cx,
                ));
            }
            if separate {
                buttons.push(self.card_button(
                    buttons.len(),
                    tr(cx, "vnc-apple-session-separate", "Separate session"),
                    ButtonKind::Secondary,
                    move |this, _, cx| this.choose_apple_session(nonce, true, cx),
                    cx,
                ));
            }
            (
                tr(
                    cx,
                    "vnc-apple-session-title",
                    "Choose a screen sharing session",
                ),
                tr(
                    cx,
                    "vnc-apple-session-body",
                    "Share the screen in use or start a separate desktop session, if available.",
                ),
            )
        } else {
            (
                tr(
                    cx,
                    "vnc-apple-session-waiting-title",
                    "Waiting for approval",
                ),
                tr(
                    cx,
                    "vnc-apple-session-waiting-body",
                    "Someone at the remote Mac needs to approve your screen sharing request.",
                ),
            )
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(note, color::TEXT_SECONDARY))
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, title, body)
    }

    fn note_line(&self) -> Option<gpui::Div> {
        self.card_note.map(|n| chrome::note(n, color::WARN))
    }

    fn unencrypted_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let f = self.facts;
        let apple_disclosure = apple_security_disclosure(f.chosen);
        let choice = match f.chosen {
            Some(security::NONE) => "no password",
            Some(security::VNC_AUTH) => "VNC password",
            _ => "no TLS",
        };
        let buttons = vec![
            self.card_button(
                0,
                tr(cx, "vnc-button-cancel", "Cancel"),
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
            self.card_button(
                1,
                tr(cx, "vnc-continue-no-tls", "Continue without TLS"),
                ButtonKind::Ghost,
                |this, _, cx| this.submit_unencrypted(cx),
                cx,
            ),
        ];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .when(apple_disclosure.is_none(), |d| {
                d.child(chrome::note(
                    tr(cx, "vnc-no-tls-plaintext", "%address% offers no TLS. The screen and everything you type, including passwords typed into the remote desktop, cross the network readable.")
                        .replace("%address%", &self.address()),
                    color::ERROR,
                ))
            })
            .when_some(apple_disclosure, |d, (key, fallback)| {
                d.child(chrome::note(tr(cx, key, fallback), color::WARN))
            })
            .when(f.chosen == Some(security::VNC_AUTH), |d| {
                d.child(chrome::note(
                    "The VNC password itself is not sent, only a weak (DES) proof of it that can be attacked \
                     offline.",
                    color::TEXT_SECONDARY,
                ))
            })
            .child(chrome::note(
                if apple_disclosure.is_some() {format!("RFB 003.889 · {}",self.address())} else {format!("RFB 3.{} · {choice} · nothing was sent yet.", f.minor)},
                color::TEXT_TERTIARY,
            ))
            .children(self.note_line())
            .children(self.waiting_line())
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr(cx, "vnc-card-no-tls-title", "This connection has no TLS"),
            body,
        )
    }

    /// The password card's line on how the answer travels (VNC-UI-R4 wording).
    fn transport_line(&self, cx: &App) -> Option<gpui::Div> {
        let auth = self.facts.auth?;
        let (text, col) = match auth {
            Auth::VncAuth => (
                tr(
                    cx,
                    "vnc-transport-vnc-auth",
                    "Not encrypted. Only a weak (DES) proof of the password is sent; the session after it is readable on the network.",
                ),
                color::ERROR,
            ),
            Auth::X509Vnc => {
                let trust = if self.facts.pinned && self.narrowed.pinned {
                    tr(cx, "vnc-certificate-pinned", "pinned")
                } else if self.facts.pinned {
                    tr(
                        cx,
                        "vnc-certificate-trusted-once",
                        "trusted for this connection",
                    )
                } else {
                    tr(cx, "vnc-certificate-trusted", "trusted by this computer")
                };
                (
                    tr(
                        cx,
                        "vnc-transport-x509-vnc",
                        "Inside TLS (certificate %fingerprint%…, %trust%).",
                    )
                    .replace(
                        "%fingerprint%",
                        &self
                            .verified
                            .map(|v| short_fingerprint(&v))
                            .unwrap_or_default(),
                    )
                    .replace("%trust%", &trust),
                    color::TEXT_SECONDARY,
                )
            }
            Auth::X509Plain => (
                tr(
                    cx,
                    "vnc-transport-x509-plain",
                    "User name and password go to the server inside TLS. The server receives the password itself.",
                ),
                color::TEXT_SECONDARY,
            ),
            Auth::AppleRsaSrp => (
                tr(
                    cx,
                    "vnc-transport-apple-rsa-srp",
                    "Experimental Apple legacy security (type 33). The username is RSA-wrapped and the password derives authentication proofs. Post-authentication AES-CBC with a plain SHA-1 trailer is not TLS or a keyed MAC.",
                ),
                color::WARN,
            ),
            Auth::AppleGss => (
                tr(
                    cx,
                    "vnc-transport-apple-gss",
                    "Experimental Apple legacy security (type 35). Uses the current OS Kerberos credential. Post-authentication AES-CBC with a plain SHA-1 trailer is not TLS or a keyed MAC.",
                ),
                color::WARN,
            ),
            Auth::AppleSrp => (
                tr(
                    cx,
                    "vnc-transport-apple-srp",
                    "Experimental Apple legacy security (type 36). The username is sent without encryption and the password derives authentication proofs. Post-authentication AES-CBC with a plain SHA-1 trailer is not TLS or a keyed MAC.",
                ),
                color::WARN,
            ),
            Auth::None | Auth::X509None => return None,
        };
        Some(chrome::note(text, col))
    }

    fn password_card(&self, kind: CredentialKind, cx: &mut Context<Self>) -> gpui::Div {
        let username = tr(cx, "session-label-username", "Username");
        self.user.update(cx, |input, cx| {
            if input.set_placeholder(&username) {
                cx.notify();
            }
        });
        let password = tr(cx, "session-auth-password", "Password");
        self.password.update(cx, |input, cx| {
            if input.set_placeholder(password) {
                cx.notify();
            }
        });
        // VNC passwords (also inside TLS, X509Vnc) count 8 bytes: said once the field holds more.
        let long = matches!(self.facts.auth, Some(Auth::VncAuth | Auth::X509Vnc))
            && self.password.read(cx).byte_count() > 8;
        let use_saved = self.saved_login().is_some() && self.password.read(cx).is_empty();
        let sign_in_label = if use_saved {
            tr(cx, "vnc-saved-login-use", "Use saved credential")
        } else {
            tr(cx, "vnc-button-sign-in", "Sign in")
        };
        let buttons = vec![
            self.card_button(
                0,
                sign_in_label,
                ButtonKind::Primary,
                |this, _, cx| this.sign_in(cx),
                cx,
            ),
            self.card_button(
                1,
                tr(cx, "vnc-button-cancel", "Cancel"),
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
        ];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .when(kind == CredentialKind::UserPassword, |d| {
                d.child(self.user.clone())
            })
            .child(self.password.clone())
            .when(use_saved, |d| {
                d.child(chrome::note(
                    tr(cx, "vnc-saved-login-hint", "Leave the password blank to use the saved credential, or type a password to sign in manually."),
                    color::TEXT_TERTIARY,
                ))
            })
            .when(long, |d| {
                d.child(chrome::note(
                    "VNC passwords use only the first 8 bytes; the rest is ignored.",
                    color::TEXT_TERTIARY,
                ))
            })
            .children(self.transport_line(cx))
            .children(self.note_line())
            .when_some(self.card_error.clone(), |d, e| {
                d.child(chrome::note(e, color::ERROR))
            })
            .children(self.waiting_line())
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr(cx, "vnc-sign-in-host", "Sign in to %address%")
                .replace("%address%", &self.address()),
            body,
        )
    }

    fn trust_card(&self, info: &CertInfo, cx: &mut Context<Self>) -> gpui::Div {
        // Cancel first and focused (review VNC-VIEW-R1 B1): Enter never trusts.
        let buttons = vec![
            self.card_button(
                0,
                tr(cx, "vnc-button-cancel", "Cancel"),
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
            self.card_button(
                1,
                tr(cx, "vnc-cert-trust-once", "Trust once"),
                ButtonKind::Secondary,
                |this, window, cx| this.trust(false, window, cx),
                cx,
            ),
            self.card_button(
                2,
                tr(
                    cx,
                    "vnc-cert-trust-always",
                    "Always trust for this host and port",
                ),
                ButtonKind::Secondary,
                |this, window, cx| this.trust(true, window, cx),
                cx,
            ),
        ];
        let plain_password = self.facts.auth == Some(Auth::X509Plain);
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(
                tr(cx, "remote-cert-untrusted-host", "This computer doesn't trust the certificate %host% presented. No credentials were sent.")
                    .replace("%host%", &self.address()),
                color::TEXT_SECONDARY,
            ))
            .child(crate::rdp_view::RdpView::cert_lines(info, cx))
            .child(chrome::note(
                tr(cx, "vnc-cert-trust-warning", "JettyTerm reconnects and accepts only this certificate, either once or from now on for this host and port. Compare its fingerprint with the one its administrator sees."),
                color::WARN,
            ))
            .when(plain_password, |body| {
                body.child(chrome::note(
                    tr(cx, "vnc-cert-trust-password", "The server receives the password itself."),
                    color::WARN,
                ))
            })
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr(cx, "remote-cert-untrusted-title", "Untrusted certificate"),
            body,
        )
    }

    fn changed_card(
        &self,
        pinned: &[u8; 32],
        presented: &CertInfo,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let buttons = vec![self.card_button(
            0,
            tr(cx, "vnc-button-disconnect", "Disconnect"),
            ButtonKind::Secondary,
            |this, _, cx| this.disconnect(cx),
            cx,
        )];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(
                tr(cx, "vnc-cert-changed-host", "%host% presented a different certificate from the one you trusted. Someone may be intercepting the connection. No credentials were sent.")
                    .replace("%host%", &self.address()),
                color::ERROR,
            ))
            .child(
                chrome::note(
                    tr(cx, "remote-cert-trusted-fingerprint", "Trusted fingerprint: %fingerprint%").replace("%fingerprint%", &jettyterm_tlstrust::fingerprint_hex(pinned)),
                    color::TEXT_TERTIARY,
                )
                .font_family(theme::MONO_FONT),
            )
            .child(crate::rdp_view::RdpView::cert_lines(presented, cx))
            // As the downgrade stop: the way to clear a pin is the session's, never offered for PROD.
            .when(!self.prod, |d| {
                d.child(chrome::note(
                    tr(cx, "vnc-cert-changed-recovery", "If the server's certificate was replaced on purpose, open Edit session and select Forget TLS record…"),
                    color::TEXT_SECONDARY,
                ))
            })
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr(cx, "remote-cert-changed-title", "Certificate changed"),
            body,
        )
    }

    /// The security plate (VNC-UI-R4 M8): what the connection has once connected, else the policy in neutral text
    /// (review VNC-VIEW-R1 M6: before the first attempt too).
    fn security_plate(&self, cx: &App) -> (String, u32, bool) {
        if matches!(self.phase, Phase::Connected)
            && apple_security_disclosure(self.facts.chosen).is_some()
        {
            return (
                tr(
                    cx,
                    "vnc-apple-protection",
                    "Apple legacy encryption · no TLS",
                ),
                color::WARN,
                true,
            );
        }
        let plain = self
            .session
            .as_ref()
            .is_some_and(|s| s.sequence().unencrypted());
        match (&self.phase, plain) {
            (Phase::Connected, true) => (tr(cx, "vnc-plain", "Not encrypted"), color::ERROR, true),
            (Phase::Connected, false) if self.narrowed.pinned => (
                tr(cx, "vnc-tls-trusted", "TLS · trusted certificate"),
                color::OK,
                false,
            ),
            (Phase::Connected, false) => ("TLS".into(), color::OK, false),
            _ if self.prod || self.entry.desktop.require_tls || self.narrowed.any() => (
                tr(cx, "vnc-require-tls", "TLS required"),
                color::TEXT_TERTIARY,
                false,
            ),
            _ => (
                tr(cx, "vnc-if-tls", "TLS if offered"),
                color::TEXT_TERTIARY,
                false,
            ),
        }
    }

    /// How the connected session signs in, in neutral text (warning colour only for no password without TLS).
    fn auth_plate(&self, cx: &App) -> Option<(String, u32)> {
        if !matches!(self.phase, Phase::Connected) {
            return None;
        }
        let (key, fallback, col) = auth_label(self.session.as_ref()?.sequence().auth()?);
        Some((tr(cx, key, fallback), col))
    }

    fn view_only_label(&self, cx: &App) -> String {
        if !self.view_only {
            tr(cx, "vnc-view-only", "View only")
        } else if self.is_armed(Armed::Control) {
            tr(cx, "vnc-confirm-control", "Press again to control")
        } else {
            tr(cx, "vnc-control", "Control")
        }
    }

    pub(crate) fn status_strip(&self, window: &Window, cx: &App) -> gpui::AnyElement {
        let focused = self.focus.contains_focused(window, cx);
        let (sec_text, sec_col, sec_warn) = self.security_plate(cx);
        let full = f32::from(window.viewport_size().width) >= 820.0;
        let mono_char = 0.62 * size::UI_SECONDARY;
        let connected = matches!(self.phase, Phase::Connected);
        let view_only_plate = connected && self.view_only;
        let bell = self.bell.is_some_and(|b| b.elapsed() < BELL);
        div()
            .id("vnc-status")
            .debug_selector(|| "vnc-status".into())
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll()
            .whitespace_nowrap()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(size::UI_SECONDARY))
            // The host gives way last: elided in the middle, never under 12 characters (review VNC-VIEW-R1 M6).
            .child(
                div()
                    .flex_shrink(1.0)
                    .min_w(px(HOST_MIN_CHARS * mono_char + mono_char))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(if focused {
                        color::TEXT
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    .child(self.address()),
            )
            .when(full, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(12.0))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr(cx, "vnc-builtin", "VNC · built-in")),
                )
            })
            .child(crate::workspace::plate(sec_text, sec_col, sec_warn))
            .when_some(self.auth_plate(cx), |d, (text, col)| {
                d.child(crate::workspace::plate(text, col, false))
            })
            .when(view_only_plate, |d| {
                d.child(crate::workspace::plate(
                    tr(cx, "vnc-input-off", "VIEW ONLY · input off"),
                    color::TEXT_TERTIARY,
                    false,
                ))
            })
            .when(bell, |d| {
                d.child(crate::workspace::plate(
                    tr(cx, "vnc-bell", "Bell"),
                    color::TEXT_TERTIARY,
                    false,
                ))
            })
            .when(connected && !self.view_only && self.refreshing(), |d| {
                d.child(
                    div()
                        .flex_shrink(1.0)
                        .min_w_0()
                        .truncate()
                        .text_color(c(if self.captured {
                            color::ACCENT
                        } else {
                            color::TEXT_TERTIARY
                        }))
                        .child(tr(cx, "vnc-refreshing", "Refreshing…")),
                )
            })
            .into_any_element()
    }
}

impl Render for VncView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.retired.drain(..) {
            let _ = window.drop_image(img);
        }
        if !self.toolbar_visible && self.toolbar_drag_focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        if std::mem::take(&mut self.pending_restart) {
            self.start(Attempt::Again, window, cx);
        }
        let connected = matches!(self.phase, Phase::Connected);
        if connected && self.visible {
            self.upload();
        }
        let tiles: Vec<(Rect, Arc<RenderImage>)> = if connected {
            self.tiles
                .iter()
                .map(|t| (t.rect, t.image.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let remote = self.remote;
        let zoom = self.toolbar_zoom;
        let viewport_scroll = self.viewport_scroll;
        let scroll_view = cx.weak_entity();
        let bounds_cell = self.bounds.clone();
        let compact = f32::from(self.bounds.get().size.width) < toolbar::FULL_WIDTH;
        let me = cx.entity_id();
        let toolbar_view = cx.weak_entity();
        let input_entity = cx.entity();
        let input_focus = self.focus.clone();
        let surface = canvas(
            move |bounds, _, cx| {
                bounds_cell.set(bounds);
                if (f32::from(bounds.size.width) < toolbar::FULL_WIDTH) != compact {
                    cx.notify(me);
                }
            },
            move |bounds, _, window, cx| {
                toolbar::observe_pointer(window, toolbar_view.clone(), Self::toolbar_pointer);
                window.handle_input(
                    &input_focus,
                    ElementInputHandler::new(bounds, input_entity),
                    cx,
                );
                if connected {
                    let viewport = viewport_scroll.layout(bounds, remote, zoom);
                    window.with_content_mask(
                        Some(gpui::ContentMask {
                            bounds: viewport.content,
                        }),
                        |window| {
                            tiles::paint(bounds, viewport.fit, tiles, window);
                        },
                    );
                    viewport.paint_scrollbars(window);
                    if viewport_scroll.dragging() {
                        viewport.track_drag(window, scroll_view, |view| &mut view.viewport_scroll);
                    }
                }
            },
        )
        .absolute()
        .size_full();
        let phase = self.phase.clone();
        let overlay = match &phase {
            Phase::Connected => {
                self.stop_count.set(0);
                None
            }
            Phase::Start => Some(self.start_card(cx)),
            Phase::Connecting(s) => Some(self.connecting_card(*s, cx)),
            Phase::Unencrypted => Some(self.unencrypted_card(cx)),
            Phase::Password(_) if self.vault_task.is_some() => {
                Some(self.connecting_card(Stage::Authenticating, cx))
            }
            Phase::Password(k) => Some(self.password_card(*k, cx)),
            Phase::AppleSessionChoice {
                nonce,
                share,
                separate,
            } => Some(self.apple_session_card(Some((*nonce, *share, *separate)), cx)),
            Phase::AppleSessionSubmitted => Some(self.connecting_card(Stage::Initializing, cx)),
            Phase::AppleSessionWaiting => Some(self.apple_session_card(None, cx)),
            Phase::Trust(info) => Some(self.trust_card(info, cx)),
            Phase::Changed { pinned, presented } => Some(self.changed_card(pinned, presented, cx)),
            Phase::Ended { card, detail } => Some(self.policy_card(card, detail.as_deref(), cx)),
        };
        // A hidden tab keeps the request until it is shown.
        if overlay.is_some() && self.visible && std::mem::take(&mut self.focus_card) {
            self.focus_first_stop(window, cx);
        }
        let (sec_text, _, _) = self.security_plate(cx);
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .when_some(self.notice.clone(), |d, (text, error)| {
                d.child(chrome::notice_row(
                    "vnc-notice",
                    "vnc-notice-dismiss",
                    text,
                    error,
                    cx.listener(|this, _, _, cx| {
                        this.notice = None;
                        cx.notify();
                    }),
                ))
            })
            .child(
                div()
                    .id("vnc-desktop")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .bg(c(if connected { 0x000000 } else { color::TERMINAL }))
                    .track_focus(&self.focus)
                    .key_context("RemoteDesktop")
                    .map(|desktop| {
                        #[cfg(target_os = "macos")]
                        let desktop = desktop.on_drop(cx.listener(
                            |this, paths: &gpui::ExternalPaths, window, cx| {
                                this.drop_files(paths.paths().to_vec(), window, cx);
                            },
                        ));
                        desktop
                    })
                    .aria_label(format!("Remote desktop, {}, {sec_text}", self.address()))
                    .capture_key_down(cx.listener(Self::card_key_capture))
                    .on_key_down(cx.listener(Self::key_down))
                    .on_key_up(cx.listener(Self::key_up))
                    .on_action(
                        cx.listener(|this, _: &crate::FocusNextControl, window, cx| {
                            this.tab_action(false, window, cx)
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &crate::FocusPrevControl, window, cx| {
                            this.tab_action(true, window, cx)
                        }),
                    )
                    .on_modifiers_changed(cx.listener(Self::modifiers_changed))
                    .on_any_mouse_down(cx.listener(Self::mouse_down))
                    .capture_any_mouse_up(cx.listener(Self::mouse_up))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_scroll(cx.listener(Self::scroll))
                    .child(surface)
                    .child(toolbar::render(
                        cx,
                        window,
                        connected,
                        self.toolbar_pinned,
                        !self.toolbar_visible,
                        self.toolbar_zoom,
                        self.toolbar_menu,
                        compact,
                        self.captured,
                        self.is_armed(Armed::Control),
                        Some((self.view_only, self.view_only_label(cx), self.quality)),
                        self.input_on(),
                        {
                            #[cfg(target_os = "macos")]
                            {
                                self.input_on() && self.files.enabled()
                            }
                            #[cfg(not(target_os = "macos"))]
                            {
                                false
                            }
                        },
                        self.apple_clipboard_fetch || self.remote_clipboard_text.is_some(),
                        toolbar::constrain_position(self.toolbar_position, {
                            let bounds = self.bounds.get();
                            (f32::from(bounds.size.width), f32::from(bounds.size.height))
                        }),
                        self.bounds.get().size.height,
                        self.toolbar_hit_areas.clone(),
                        &self.toolbar_drag_focus,
                        &mut self.toolbar_slide,
                        |view, pointer, cx| {
                            view.toolbar_drag_pointer =
                                Some((f32::from(pointer.x), f32::from(pointer.y)));
                            cx.notify();
                        },
                        |view, pointer, cx| {
                            if let Some((last_x, last_y)) = view.toolbar_drag_pointer {
                                let bounds = view.bounds.get();
                                let (position, pointer) = toolbar::drag_position(
                                    view.toolbar_position,
                                    (last_x, last_y),
                                    pointer,
                                    (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                                );
                                view.toolbar_position = position;
                                view.toolbar_drag_pointer = Some(pointer);
                            }
                            cx.notify();
                        },
                        |view, action, window, cx| {
                            view.toolbar_action(action, window, cx);
                        },
                    ))
                    .when_some(overlay, |d, card| {
                        d.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p_4()
                                .child(card),
                        )
                    }),
            )
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// OS text input while the keyboard is captured: committed text goes to the remote as keysyms; pre-edit text is
/// held until the input method commits it.
impl EntityInputHandler for VncView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self
            .marked
            .as_deref()
            .unwrap_or("")
            .encode_utf16()
            .collect();
        let end = range.end.min(units.len());
        let start = range.start.min(end);
        adjusted_range.replace(start..end);
        Some(String::from_utf16_lossy(&units[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.as_deref().map_or(0, utf16_len);
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked.as_deref().map(|m| 0..utf16_len(m))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.keyboard.composition_changed();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        if self.marked.take().is_some() {
            self.keyboard.composition_changed();
        }
        if !self.takes_text() || !self.focus.is_focused(window) {
            return;
        }
        let out = self.keyboard.text(text);
        self.send(&out);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        new_text: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        if !self.takes_text() {
            return;
        }
        self.keyboard.composition_changed();
        self.marked = (!new_text.is_empty()).then(|| new_text.to_string());
    }

    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(element_bounds.origin, gsize(px(1.0), px(20.0))))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.takes_text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use jettyterm_remote_display::supervisor::{Frame, TrySend};
    use jettyterm_vnc::proto::{
        Command, FailPhase, Offered, allowed, connected_frame, failed_frame,
    };
    use std::cell::RefCell;

    #[test]
    fn apple_auth_labels_disclose_experimental_legacy_security() {
        for (auth, expected) in [
            (Auth::AppleRsaSrp, "vnc-auth-apple-rsa-srp"),
            (Auth::AppleGss, "vnc-auth-apple-gss"),
            (Auth::AppleSrp, "vnc-auth-apple-srp"),
        ] {
            let (key, fallback, tint) = auth_label(auth);
            assert_eq!(key, expected);
            assert!(fallback.contains("experimental legacy security"));
            assert_eq!(tint, color::WARN);
        }
    }

    #[test]
    fn auth_labels_distinguish_tls_from_legacy_apple_security() {
        assert_eq!(auth_label(Auth::X509Vnc).0, "vnc-auth-x509-vnc");
        assert_eq!(auth_label(Auth::X509Plain).0, "vnc-auth-x509-plain");
        for auth in [Auth::AppleRsaSrp, Auth::AppleGss, Auth::AppleSrp] {
            let (_, label, _) = auth_label(auth);
            assert!(!label.contains("TLS"));
        }
    }

    #[test]
    fn apple_first_connect_disclosure_names_the_profile_and_its_limits() {
        for (security_type, expected) in [
            (security::APPLE_RSA_SRP, "vnc-disclosure-apple-rsa-srp"),
            (security::APPLE_GSS, "vnc-disclosure-apple-gss"),
            (security::APPLE_SRP, "vnc-disclosure-apple-srp"),
        ] {
            let (key, fallback) = apple_security_disclosure(Some(security_type)).unwrap();
            assert_eq!(key, expected);
            assert!(fallback.contains("Experimental Apple legacy security"));
            assert!(fallback.contains("not TLS"));
            assert!(fallback.contains("not a keyed MAC"));
        }
        assert!(apple_security_disclosure(Some(security::VNC_AUTH)).is_none());
        assert!(apple_security_disclosure(None).is_none());
    }

    #[gpui::test]
    fn certificate_policy_cards_follow_language(cx: &mut TestAppContext) {
        use crate::i18n::{Language, change_language_in_memory, install_initial_language};

        let mut context = policy::Context {
            prod: false,
            narrowed: Default::default(),
            offered: None,
            can_retry_without_tls: false,
            minor: 8,
            has_detail: false,
        };
        let cards = |context: &policy::Context| {
            policy::card_for(FailKind::VeNCryptNoX509, &[0; 10], context)
        };
        let unoffered = cards(&context);
        context.narrowed.pinned = true;
        let downgrade = cards(&context);
        cx.update(|cx| {
            install_initial_language(Language::SimplifiedChinese, cx);
            assert_eq!(
                localized_card_text(&unoffered, cx),
                (
                    "未连接".into(),
                    "服务器的 VeNCrypt 认证方式未提供 X.509 证书。".into()
                )
            );
            let (title, body) = localized_card_text(&downgrade, cx);
            assert_eq!(title, "此服务器此前使用 TLS");
            assert!(body.contains("RFB 3.8"));
            assert!(body.contains("VeNCrypt（无 X.509 证书）"));
            assert!(body.contains("忘记 TLS 记录"));
            change_language_in_memory(Language::English, cx);
            assert_eq!(
                localized_card_text(&downgrade, cx),
                (downgrade.title, downgrade.body)
            );
        });
    }

    #[gpui::test]
    fn connection_progress_and_protocol_error_follow_language(cx: &mut TestAppContext) {
        use crate::i18n::{Language, change_language_in_memory, install_initial_language};
        cx.update(|cx| {
            let mut numbers = [0; 10];
            numbers[0] = 1103;
            let card = policy::card_for(
                FailKind::Protocol,
                &numbers,
                &policy::Context {
                    prod: false,
                    narrowed: Default::default(),
                    offered: None,
                    can_retry_without_tls: false,
                    minor: 0,
                    has_detail: false,
                },
            );
            install_initial_language(Language::SimplifiedChinese, cx);
            assert_eq!(stage_text(Stage::Negotiating, cx), "正在协商安全设置…");
            assert_eq!(
                localized_card_text(&card, cx),
                (
                    "协议错误".into(),
                    "JettyTerm 无法解析服务器发送的数据（错误码 1103）。".into()
                )
            );
            change_language_in_memory(Language::English, cx);
            assert_eq!(stage_text(Stage::Negotiating, cx), "Agreeing on security…");
            assert_eq!(localized_card_text(&card, cx), (card.title, card.body));
        });
    }

    #[gpui::test]
    fn disconnected_card_follows_language(cx: &mut TestAppContext) {
        use crate::i18n::{Language, change_language_in_memory, install_initial_language};
        cx.update(|cx| {
            install_initial_language(Language::SimplifiedChinese, cx);
            let user = ended_card(
                "Disconnected",
                USER_ENDED,
                &[Button::Reconnect, Button::Close],
            );
            let server = ended_card(
                "Disconnected",
                SERVER_CLOSED,
                &[Button::Reconnect, Button::Close],
            );
            assert_eq!(
                localized_card_text(&user, cx),
                ("已断开连接".into(), "您已结束会话。".into())
            );
            assert!(
                localized_card_text(&server, cx)
                    .1
                    .starts_with("服务器已关闭连接")
            );
            change_language_in_memory(Language::English, cx);
            for card in [user, server] {
                assert_eq!(localized_card_text(&card, cx), (card.title, card.body));
            }
        });
    }

    #[test]
    fn the_engine_exit_reads_as_our_sentence() {
        assert_eq!(engine_stopped_text(None), "It stopped unexpectedly.");
        assert_eq!(
            engine_stopped_text(Some("the VNC engine exited unexpectedly (exit status: 3)")),
            "It stopped unexpectedly (exit status: 3)."
        );
        assert_eq!(
            engine_stopped_text(Some("the VNC engine stopped: event out of order")),
            "It stopped unexpectedly (event out of order)."
        );
        assert_eq!(
            engine_stopped_text(Some("the VNC engine exited unexpectedly")),
            "It stopped unexpectedly."
        );
    }

    /// Review VNC-VIEW-R1 M1: no card on a PROD tab offers the system app or a connection without TLS, also one
    /// built before the tab became PROD.
    #[test]
    fn prod_cards_never_offer_a_way_around_the_policy() {
        let card = |b: &[Button]| ended_card("t", "b", b);
        use Button::*;
        let all = card(&[EditSession, Close, SystemClient, ConnectWithoutTls]);
        assert_eq!(card_buttons(true, &all), [EditSession, Close]);
        assert_eq!(card_buttons(false, &all), all.buttons);
        assert_eq!(card_buttons(true, &card(&[SystemClient, Close])), [Close]);
        assert_eq!(card_buttons(true, &card(&[SystemClient])), [Close]);
    }

    /// A helper the test speaks for: what it reports, what it was sent, whether it was stopped.
    #[derive(Default)]
    struct Helper {
        events: RefCell<Vec<Update<Event>>>,
        sent: RefCell<Vec<Command>>,
        stopped: Cell<bool>,
        fb: RefCell<jettyterm_remote_display::Framebuffer>,
    }

    impl Helper {
        fn sent(&self, f: impl Fn(&Command) -> bool) -> usize {
            self.sent.borrow().iter().filter(|c| f(c)).count()
        }
    }

    struct FakePipe(Rc<Helper>);

    impl Pipe for FakePipe {
        fn try_send(&self, f: Frame) -> TrySend {
            let c = Command::decode(f[4], &f[5..]).expect("a command");
            self.0.sent.borrow_mut().push(c);
            TrySend::Sent
        }
        fn send_or_drop(&self, f: Frame) -> bool {
            matches!(self.try_send(f), TrySend::Sent)
        }
        fn disconnect(&self) {
            self.0.stopped.set(true);
        }
        fn poll(&self, out: &mut Vec<Update<Event>>) {
            out.append(&mut self.0.events.borrow_mut());
        }
        fn framebuffer(&self, f: &mut dyn FnMut(&mut jettyterm_remote_display::Framebuffer)) {
            f(&mut self.0.fb.borrow_mut())
        }
    }

    /// The test's data folder (records, pins) and every helper the view started.
    struct Lab {
        dir: PathBuf,
        helpers: Rc<RefCell<Vec<Rc<Helper>>>>,
        requests: Rc<RefCell<Vec<Request>>>,
        /// The engine is installed.
        engine: Rc<Cell<bool>>,
        /// How often the view asked for the engine.
        asked: Rc<Cell<usize>>,
    }

    impl Lab {
        fn new(name: &str) -> Lab {
            let dir = std::env::temp_dir()
                .join(format!("jettyterm-vnc-view-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Lab {
                dir,
                helpers: Rc::default(),
                requests: Rc::default(),
                engine: Rc::new(Cell::new(true)),
                asked: Rc::default(),
            }
        }
        fn records(&self) -> PathBuf {
            self.dir.join("vnc_security.txt")
        }
        fn pins(&self) -> PathBuf {
            self.dir.join("cert_pins.txt")
        }
        fn helper(&self, i: usize) -> Rc<Helper> {
            self.helpers.borrow()[i].clone()
        }
        fn dialled(&self) -> usize {
            self.helpers.borrow().len()
        }
        fn request(&self, i: usize) -> Request {
            self.requests.borrow()[i].clone()
        }
        fn record(&self, word: Word) {
            Records::open(&self.records())
                .and_then(|mut r| r.record(None, "192.0.2.20", VNC_PORT, word))
                .unwrap();
        }
        fn recorded(&self) -> Option<Word> {
            Records::open(&self.records())
                .unwrap()
                .lookup(None, "192.0.2.20", VNC_PORT)
                .unwrap()
        }
        fn dial(&self) -> FakeDial {
            let (helpers, requests) = (self.helpers.clone(), self.requests.clone());
            let (engine, asked) = (self.engine.clone(), self.asked.clone());
            Rc::new(move |r: &Request| {
                asked.set(asked.get() + 1);
                if !engine.get() {
                    return None;
                }
                let h = Rc::new(Helper::default());
                helpers.borrow_mut().push(h.clone());
                requests.borrow_mut().push(r.clone());
                Some(Box::new(FakePipe(h)) as Box<dyn Pipe>)
            })
        }
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn entry(prod: bool) -> Entry {
        Entry {
            id: "s-vnc".into(),
            name: "vnc lab".into(),
            kind: jettyterm_sessions::Kind::Vnc,
            host: "192.0.2.20".into(),
            environment: prod.then(|| "prod".into()),
            ..Default::default()
        }
    }

    fn offer(chosen: u8, offered: &[u8]) -> Event {
        Event::Security {
            minor: 8,
            offered: Offered::from_types(offered),
            chosen,
            nonce: 7,
        }
    }

    fn subtype(subtype: u32) -> Event {
        Event::TlsSubtype { subtype }
    }

    fn verified() -> Event {
        Event::TlsVerified { sha256: [5; 32] }
    }

    fn asks(kind: CredentialKind) -> Event {
        Event::NeedPassword { nonce: 9, kind }
    }

    fn up(auth: Auth) -> Event {
        let f = connected_frame(1280, 720, auth, b"desk");
        Event::decode(f[4], &f[5..]).unwrap()
    }

    fn fail(phase: FailPhase, kind: FailKind, n0: u32) -> Event {
        let mut n = [0u32; 10];
        n[0] = n0;
        let f = failed_frame(phase, kind, n, b"");
        Event::decode(f[4], &f[5..]).unwrap()
    }

    /// The server closed while a card waited (the helper then exits).
    fn closed_under_card() -> Event {
        fail(FailPhase::Auth, FailKind::ClosedBeforeConnected, 3)
    }

    fn cert(sha: [u8; 32]) -> Box<CertInfo> {
        Box::new(CertInfo {
            subject: "CN=lab".into(),
            issuer: "CN=lab".into(),
            sans: Vec::new(),
            not_before: None,
            not_after: None,
            sha256: sha,
            error: "self-signed".into(),
        })
    }

    struct Host {
        vnc: Entity<VncView>,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .key_context("Workspace")
                .child(self.vnc.clone())
        }
    }

    fn view<'a>(
        cx: &'a mut TestAppContext,
        lab: &Lab,
        entry: Entry,
    ) -> (Entity<VncView>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::key_bindings());
            cx.bind_keys(crate::text_input::key_bindings());
        });
        let (dial, records, pins) = (lab.dial(), lab.records(), lab.pins());
        let (host, cx) = cx.add_window_view(move |window, cx| Host {
            vnc: cx.new(|cx| VncView::new_for_test(&entry, dial, records, pins, window, cx)),
        });
        cx.simulate_resize(gpui::size(px(1280.0), px(720.0)));
        let vnc = host.read_with(cx, |h, _| h.vnc.clone());
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&vnc.focus_handle(cx), cx);
        });
        cx.run_until_parked();
        (vnc, cx)
    }

    fn show(vnc: &Entity<VncView>, cx: &mut VisualTestContext, shown: bool) {
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.set_visible(shown, window, cx)));
        cx.run_until_parked();
    }

    /// The helper reports `events` (checked by the Sequence as from a real one) and the view takes them.
    fn feed(
        h: &Helper,
        vnc: &Entity<VncView>,
        cx: &mut VisualTestContext,
        events: impl IntoIterator<Item = Event>,
    ) {
        h.events
            .borrow_mut()
            .extend(events.into_iter().map(Update::Event));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.pump(cx)));
        cx.run_until_parked();
    }

    fn exits(h: &Helper, vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        h.events.borrow_mut().push(Update::Exited(None));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.pump(cx)));
        cx.run_until_parked();
    }

    fn phase(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> Phase {
        cx.update(|_, cx| vnc.read(cx).phase.clone())
    }

    fn ended_title(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> String {
        match phase(vnc, cx) {
            Phase::Ended { card, .. } => card.title,
            p => panic!("not ended: {p:?}"),
        }
    }

    fn focused(vnc: &Entity<VncView>, cx: &mut VisualTestContext, i: usize) -> bool {
        let h = cx.update(|_, cx| vnc.read(cx).stops[i].clone());
        cx.update(|window, _| h.is_focused(window))
    }

    fn password_focused(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            vnc.read(cx)
                .password
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        })
    }

    fn password_empty(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| vnc.read(cx).password.read(cx).is_empty())
    }

    /// A tab connected over TLS without a password (PROD: started as if confirmed).
    fn connected<'a>(
        cx: &'a mut TestAppContext,
        lab: &Lab,
        prod: bool,
    ) -> (Entity<VncView>, &'a mut VisualTestContext) {
        let (vnc, cx) = view(cx, lab, entry(prod));
        show(&vnc, cx, true);
        if prod {
            cx.update(|window, cx| {
                vnc.update(cx, |v, cx| v.start(Attempt::New { arm: false }, window, cx))
            });
            cx.run_until_parked();
        }
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [subtype(security::X509_NONE), verified(), up(Auth::X509None)],
        );
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        (vnc, cx)
    }

    #[gpui::test]
    fn f6_reveals_and_hides_the_connected_toolbar(cx: &mut TestAppContext) {
        let lab = Lab::new("toolbar-f6");
        let (vnc, cx) = connected(cx, &lab, false);
        assert!(!cx.update(|_, cx| vnc.read(cx).toolbar_visible));
        cx.simulate_resize(gpui::size(px(480.0), px(720.0)));
        cx.run_until_parked();
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        assert!(cx.update(|_, cx| vnc.read(cx).toolbar_visible));
        assert!(cx.debug_bounds("remote-desktop-toolbar").is_some());
        assert!(cx.debug_bounds("remote-toolbar-zoom-fit").is_some());
        click_on("remote-toolbar-more", cx);
        assert!(cx.debug_bounds("remote-toolbar-more-menu").is_some());
        click_on("remote-toolbar-refresh-menu", cx);
        let helper = lab.helper(0);
        assert!(
            helper.sent(|command| matches!(command, Command::Refresh)) > 0,
            "toolbar refresh command missing from {:?}",
            helper.sent.borrow()
        );
        assert!(!cx.update(|_, cx| vnc.read(cx).captured));
        assert_eq!(
            helper.sent(|command| matches!(command, Command::Pointer { .. })),
            0
        );
        click_on("remote-toolbar-shortcuts", cx);
        click_on("remote-toolbar-send-escape", cx);
        assert!(
            helper.sent(|command| matches!(
                command,
                Command::Key {
                    keysym: jettyterm_vnc::input::keysym::ESCAPE,
                    down: true
                }
            )) > 0
        );
        assert!(!cx.update(|_, cx| vnc.read(cx).captured));
        cx.update(|window, cx| window.focus(&vnc.read(cx).toolbar_drag_focus.clone(), cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(vnc.read_with(cx, |view, _| view.toolbar_menu.is_none()));
        assert!(cx.update(|window, cx| vnc.read(cx).toolbar_drag_focus.is_focused(window)));

        click_on("remote-toolbar-more", cx);
        click_on("remote-toolbar-collapse", cx);
        toolbar::finish_slide(cx);
        assert!(vnc.read_with(cx, |view, _| !view.toolbar_visible));
        assert!(vnc.read_with(cx, |view, _| view.toolbar_menu.is_none()));
        click_on("remote-toolbar-expand", cx);
        toolbar::finish_slide(cx);
        assert!(vnc.read_with(cx, |view, _| view.toolbar_visible));
        click_on("remote-toolbar-pin", cx);
        assert!(vnc.read_with(cx, |view, _| view.toolbar_pinned));
        let desktop = vnc.read_with(cx, |view, _| view.bounds.get());
        cx.simulate_mouse_move(
            gpui::point(
                desktop.origin.x + desktop.size.width / 2.0,
                desktop.center().y,
            ),
            None,
            gpui::Modifiers::none(),
        );
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        assert!(vnc.read_with(cx, |view, _| view.toolbar_visible));
        cx.update(|window, cx| window.focus(&vnc.focus_handle(cx), cx));
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        assert!(cx.update(|window, cx| vnc.read(cx).toolbar_drag_focus.is_focused(window)));
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        assert!(cx.update(|window, cx| vnc.read(cx).focus.is_focused(window)));
        assert!(vnc.read_with(cx, |view, _| view.toolbar_visible));
        click_on("remote-toolbar-collapse", cx);
        toolbar::finish_slide(cx);
        assert!(!vnc.read_with(cx, |view, _| view.toolbar_visible));
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        assert!(vnc.read_with(cx, |view, _| view.toolbar_visible && view.toolbar_pinned));
        click_on("remote-toolbar-pin", cx);
        assert!(!vnc.read_with(cx, |view, _| view.toolbar_pinned));
        assert!(!vnc.read_with(cx, |view, _| view.toolbar_visible));
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        assert!(vnc.read_with(cx, |view, _| view.toolbar_visible));
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        assert!(!cx.update(|_, cx| vnc.read(cx).toolbar_visible));
    }

    #[gpui::test]
    fn vnc_toolbar_requires_click_and_hides_after_delay(cx: &mut TestAppContext) {
        let lab = Lab::new("toolbar-hover");
        let (vnc, cx) = connected(cx, &lab, false);
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, gpui::Modifiers::none());
        cx.run_until_parked();
        let desktop = vnc.read_with(cx, |view, _| view.bounds.get());
        assert!(desktop.size.height > px(56.0));
        cx.simulate_mouse_move(
            gpui::point(desktop.origin.x + px(10.0), desktop.origin.y + px(5.0)),
            None,
            gpui::Modifiers::none(),
        );
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        assert!(cx.debug_bounds("remote-desktop-toolbar").is_none());
        let button = cx.debug_bounds("remote-toolbar-expand").unwrap();
        assert_eq!(button.origin.y, desktop.origin.y);
        assert!((button.center().x - desktop.center().x).abs() <= px(1.0));
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        toolbar::finish_slide(cx);
        assert!(vnc.read_with(cx, |view, _| view.toolbar_visible));

        cx.simulate_mouse_move(
            gpui::point(
                desktop.origin.x + desktop.size.width / 2.0,
                desktop.origin.y + desktop.size.height / 2.0,
            ),
            None,
            gpui::Modifiers::none(),
        );
        cx.executor().advance_clock(Duration::from_millis(250));
        cx.simulate_mouse_move(
            gpui::point(desktop.origin.x + px(20.0), desktop.center().y),
            None,
            gpui::Modifiers::none(),
        );
        cx.executor().advance_clock(Duration::from_millis(4749));
        cx.run_until_parked();
        assert!(vnc.read_with(cx, |view, _| view.toolbar_visible));
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert!(!vnc.read_with(cx, |view, _| view.toolbar_visible));
        assert!(cx.update(|window, cx| vnc.read(cx).focus.is_focused(window)));

        toolbar::finish_slide(cx);
        let button = cx.debug_bounds("remote-toolbar-expand").unwrap();
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        toolbar::finish_slide(cx);
        cx.update(|_, cx| cx.set_global(toolbar::HideDelay(10)));
        cx.simulate_event(gpui::MouseExitEvent {
            position: gpui::point(px(-1.0), px(-1.0)),
            ..Default::default()
        });
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert!(vnc.read_with(cx, |view, _| view.toolbar_visible));
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert!(!vnc.read_with(cx, |view, _| view.toolbar_visible));
    }

    #[gpui::test]
    fn toolbar_menu_stays_inside_narrow_desktop_after_moving_down(cx: &mut TestAppContext) {
        let lab = Lab::new("toolbar-narrow-menu");
        let (vnc, cx) = connected(cx, &lab, false);
        cx.simulate_resize(gpui::size(px(480.0), px(300.0)));
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        cx.update(|_, cx| {
            vnc.update(cx, |view, cx| {
                view.toolbar_position = (0.0, f32::from(view.bounds.get().size.height) - 90.0);
                cx.notify();
            });
        });
        click_on("remote-toolbar-more", cx);
        let desktop = vnc.read_with(cx, |view, _| view.bounds.get());
        let bar = cx.debug_bounds("remote-desktop-toolbar").unwrap();
        let menu = cx.debug_bounds("remote-toolbar-more-menu").unwrap();
        assert!(menu.origin.x >= desktop.origin.x);
        assert!(menu.origin.x + menu.size.width <= desktop.origin.x + desktop.size.width);
        assert!(menu.origin.y >= desktop.origin.y);
        assert!(
            menu.origin.y + menu.size.height <= bar.origin.y + px(1.0),
            "{menu:?} {bar:?}"
        );
    }

    #[gpui::test]
    fn toolbar_vnc_clipboard_uses_explicit_actions_in_both_directions(cx: &mut TestAppContext) {
        let lab = Lab::new("toolbar-clipboard");
        let (vnc, cx) = connected(cx, &lab, false);
        let helper = lab.helper(0);
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("local".into())));
        feed(&helper, &vnc, cx, [Event::RemoteText(b"caf\xe9".to_vec())]);
        let clipboard = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        };
        assert_eq!(clipboard(cx).as_deref(), Some("local"));
        cx.simulate_resize(gpui::size(px(700.0), px(720.0)));
        cx.update(|window, cx| window.focus(&vnc.focus_handle(cx), cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        click_on("remote-toolbar-clipboard", cx);
        assert!(helper.sent(|cmd| matches!(cmd, Command::CutText(text) if text == b"local")) > 0);
        click_on("remote-toolbar-more", cx);
        assert!(cx.debug_bounds("remote-toolbar-disconnect").is_none());
        assert!(cx.debug_bounds("remote-toolbar-exit").is_some());
        click_on("remote-toolbar-copy-clipboard", cx);
        assert_eq!(clipboard(cx).as_deref(), Some("café"));
    }

    #[gpui::test]
    fn vnc_clipboard_shortcuts_transfer_unicode_only_on_explicit_action(cx: &mut TestAppContext) {
        let lab = Lab::new("clipboard-shortcuts");
        let (vnc, cx) = connected(cx, &lab, false);
        let helper = lab.helper(0);
        cx.update(|window, cx| {
            window.focus(&vnc.focus_handle(cx), cx);
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("本地 🌁".into()));
        });
        let clipboard = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        };
        feed(
            &helper,
            &vnc,
            cx,
            [
                Event::ClipboardUtf8 { send: true },
                Event::RemoteUtf8(Some("远端 🌉".into())),
            ],
        );
        assert_eq!(clipboard(cx).as_deref(), Some("本地 🌁"));
        assert_eq!(helper.sent(|cmd| matches!(cmd, Command::CutUtf8(_))), 0);

        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-shift-v"
        } else {
            "ctrl-shift-v"
        });
        assert_eq!(
            helper.sent(|cmd| matches!(cmd, Command::CutUtf8(text) if text == "本地 🌁")),
            1
        );

        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-shift-c"
        } else {
            "ctrl-shift-c"
        });
        assert_eq!(clipboard(cx).as_deref(), Some("远端 🌉"));
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn standard_vnc_clipboard_syncs_mac_shortcuts_as_control_chords(cx: &mut TestAppContext) {
        let lab = Lab::new("standard-vnc-clipboard");
        let (vnc, cx) = connected(cx, &lab, false);
        let helper = lab.helper(0);
        cx.update(|window, cx| {
            vnc.update(cx, |view, cx| view.capture(window, cx));
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("local".into()));
        });
        let text = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        };

        feed(
            &helper,
            &vnc,
            cx,
            [Event::RemoteText(b"selection".to_vec())],
        );
        assert_eq!(text(cx).as_deref(), Some("local"));
        cx.simulate_keystrokes("cmd-c");
        assert!(
            helper.sent(|cmd| matches!(
                cmd,
                Command::Key {
                    keysym: 0xffe3,
                    down: true
                }
            )) > 0
        );
        feed(&helper, &vnc, cx, [Event::RemoteText(b"caf\xe9".to_vec())]);
        assert_eq!(text(cx).as_deref(), Some("café"));
        cx.simulate_keystrokes("cmd-v");
        assert_eq!(helper.sent(|cmd| matches!(cmd, Command::CutText(_))), 0);

        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("new".into())));
        let start = helper.sent.borrow().len();
        cx.simulate_keystrokes("cmd-v");
        let commands = helper.sent.borrow();
        let commands = &commands[start..];
        let cut = commands
            .iter()
            .position(|cmd| matches!(cmd, Command::CutText(bytes) if bytes == b"new"))
            .unwrap();
        let paste = commands
            .iter()
            .position(|cmd| {
                matches!(
                    cmd,
                    Command::Key {
                        keysym: 0x76,
                        down: true
                    }
                )
            })
            .unwrap();
        assert!(cut < paste);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn extended_vnc_clipboard_syncs_on_plain_copy_and_paste(cx: &mut TestAppContext) {
        let lab = Lab::new("extended-vnc-clipboard");
        let (vnc, cx) = connected(cx, &lab, false);
        let helper = lab.helper(0);
        feed(&helper, &vnc, cx, [Event::ClipboardUtf8 { send: true }]);
        cx.update(|window, cx| {
            vnc.update(cx, |view, cx| view.capture(window, cx));
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("本地".into()));
        });

        cx.simulate_keystrokes("cmd-v");
        assert_eq!(
            helper.sent(|cmd| matches!(cmd, Command::PasteUtf8(text) if text == "本地")),
            1
        );
        assert_eq!(
            helper.sent(|cmd| matches!(cmd, Command::Key { keysym: 0x76, .. })),
            0
        );

        cx.simulate_keystrokes("cmd-c");
        assert!(
            helper.sent(|cmd| matches!(
                cmd,
                Command::Key {
                    keysym: 0xffe3,
                    down: true
                }
            )) > 0
        );
        feed(
            &helper,
            &vnc,
            cx,
            [
                Event::RemoteUtf8(None),
                Event::RemoteUtf8(Some("远端".into())),
            ],
        );
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some("远端".into())
        );
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn standard_vnc_clipboard_reports_why_transfer_failed(cx: &mut TestAppContext) {
        let lab = Lab::new("standard-vnc-clipboard-notices");
        let (vnc, cx) = connected(cx, &lab, false);
        let helper = lab.helper(0);
        let notices = Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = notices.clone();
        let _sub = cx.update(|window, cx| {
            vnc.update(cx, |view, cx| view.capture(window, cx));
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("中文".into()));
            cx.subscribe(&vnc, move |_, event, _| {
                if let VncEvent::Notice(ToastLevel::Warning, message) = event {
                    observed.borrow_mut().push(message.clone());
                }
            })
        });

        cx.simulate_keystrokes("cmd-v");
        assert!(notices.borrow()[0].contains("Latin-1"));
        assert_eq!(
            helper
                .sent(|cmd| matches!(cmd, Command::CutText(_) | Command::Key { keysym: 0x76, .. })),
            0
        );

        cx.simulate_keystrokes("cmd-c");
        cx.run_until_parked();
        assert_eq!(notices.borrow().len(), 1);
        cx.executor().advance_clock(STANDARD_COPY_WINDOW);
        cx.run_until_parked();
        let expected = cx.update(|_, cx| tr(
            cx,
            "vnc-clipboard-no-remote-text",
            "No new clipboard text arrived from the remote desktop. Select text in the remote app and copy it again.",
        ));
        assert_eq!(notices.borrow()[1], expected);
    }

    #[gpui::test]
    fn apple_clipboard_syncs_on_plain_copy_and_paste(cx: &mut TestAppContext) {
        let lab = Lab::new("apple-clipboard-shortcuts");
        let (vnc, cx) = connected(cx, &lab, false);
        let helper = lab.helper(0);
        feed(
            &helper,
            &vnc,
            cx,
            [
                Event::ClipboardUtf8 { send: true },
                Event::AppleClipboardFetch,
            ],
        );
        cx.update(|window, cx| {
            vnc.update(cx, |view, cx| view.capture(window, cx));
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("local".into()));
        });

        cx.simulate_keystrokes("cmd-c");
        assert_eq!(helper.sent(|cmd| matches!(cmd, Command::FetchClipboard)), 0);
        assert_eq!(
            helper.sent(|cmd| matches!(cmd, Command::Key { keysym, down: true } if *keysym == u32::from(b'c'))),
            1
        );

        // Pasting before the remote reply should use the remote pasteboard as-is.
        cx.simulate_keystrokes("cmd-v");
        assert_eq!(helper.sent(|cmd| matches!(cmd, Command::CutUtf8(_))), 0);
        cx.executor().advance_clock(APPLE_COPY_DELAY);
        cx.run_until_parked();
        assert_eq!(helper.sent(|cmd| matches!(cmd, Command::FetchClipboard)), 1);
        feed(
            &helper,
            &vnc,
            cx,
            [Event::AppleClipboardText(Some("远端".into()))],
        );
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some("远端".into())
        );
        cx.simulate_keystrokes("cmd-v");
        assert_eq!(helper.sent(|cmd| matches!(cmd, Command::CutUtf8(_))), 0);

        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("本地".into())));
        cx.simulate_keystrokes("cmd-v");
        assert_eq!(
            helper.sent(|cmd| matches!(cmd, Command::CutUtf8(text) if text == "本地")),
            1
        );

        // A delayed remote reply must not overwrite a newer local copy.
        cx.simulate_keystrokes("cmd-c");
        cx.executor().advance_clock(APPLE_COPY_DELAY);
        cx.run_until_parked();
        cx.update(|_, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("new local".into()))
        });
        feed(
            &helper,
            &vnc,
            cx,
            [Event::AppleClipboardText(Some("old remote".into()))],
        );
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some("new local".into())
        );
    }

    #[gpui::test]
    fn toolbar_input_respects_vnc_prod_view_only_confirmation(cx: &mut TestAppContext) {
        let lab = Lab::new("toolbar-input");
        let (vnc, cx) = connected(cx, &lab, true);
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        click_on("remote-toolbar-input", cx);
        assert!(vnc.read_with(cx, |view, _| view.view_only));
        assert!(!vnc.read_with(cx, |view, _| view.captured));
        assert!(vnc.read_with(cx, |view, _| view.is_armed(Armed::Control)));

        click_on("remote-toolbar-input", cx);
        assert!(!vnc.read_with(cx, |view, _| view.view_only));
        assert!(vnc.read_with(cx, |view, _| view.captured));
        click_on("remote-toolbar-input", cx);
        assert!(!vnc.read_with(cx, |view, _| view.captured));
    }

    fn sent(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| vnc.update(cx, |v, _| std::mem::take(&mut v.sent_for_test)))
    }

    fn click(vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        let at = cx.update(|_, cx| vnc.read(cx).bounds.get()).center();
        cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// Enter pressed and released (GPUI clicks a focused button on key up).
    fn press_enter(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("enter");
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("enter").expect("key"),
        });
        cx.run_until_parked();
    }

    fn click_on(selector: &'static str, cx: &mut VisualTestContext) {
        let b = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(b.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn quality_selection_sends_the_selected_mode_to_the_helper(cx: &mut TestAppContext) {
        let lab = Lab::new("quality-dropdown");
        let (vnc, cx) = connected(cx, &lab, false);
        let helper = lab.helper(0);

        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        click_on("vnc-quality", cx);
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).toolbar_menu),
            Some(toolbar::Menu::Quality)
        );
        let option = cx
            .debug_bounds("vnc-quality-smooth")
            .expect("smooth option");
        cx.simulate_mouse_down(option.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).toolbar_menu),
            Some(toolbar::Menu::Quality)
        );
        cx.simulate_mouse_up(option.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();

        assert_eq!(cx.update(|_, cx| vnc.read(cx).quality), Quality::Smooth);
        assert!(helper.sent(|command| matches!(command, Command::Quality(Quality::Smooth))) > 0);
    }

    #[gpui::test]
    fn toolbar_keeps_vnc_controls_on_one_row(cx: &mut TestAppContext) {
        let lab = Lab::new("quality-compact");
        let (_, cx) = connected(cx, &lab, false);
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        for width in [700.0, 480.0] {
            cx.simulate_resize(gpui::size(px(width), px(720.0)));
            cx.run_until_parked();
            let bar = cx.debug_bounds("remote-desktop-toolbar").unwrap();
            for id in ["vnc-view-only", "vnc-quality", "remote-toolbar-shortcuts"] {
                let button = cx.debug_bounds(id).unwrap();
                assert!(bar.contains(&button.center()));
                assert!((button.center().y - bar.center().y).abs() <= px(1.0));
            }
        }
    }

    #[gpui::test]
    fn the_first_click_captures_and_is_delivered_and_hover_is_not(cx: &mut TestAppContext) {
        let lab = Lab::new("first-click");
        let (vnc, cx) = connected(cx, &lab, false);
        let b = cx.update(|_, cx| vnc.read(cx).bounds.get());
        cx.simulate_mouse_move(b.center(), None, gpui::Modifiers::none());
        assert!(sent(&vnc, cx).is_empty(), "no pointer moves before capture");
        click(&vnc, cx);
        assert!(cx.update(|_, cx| vnc.read(cx).captured));
        let s = sent(&vnc, cx);
        assert!(
            s.iter()
                .any(|c| c.contains("Pointer") && c.contains("buttons: 1")),
            "{s:?}"
        );
        assert!(
            s.iter()
                .any(|c| c.contains("Pointer") && c.contains("buttons: 0")),
            "{s:?}"
        );
        let h = lab.helper(0);
        assert!(h.sent(|c| matches!(c, Command::Pointer { buttons: 1, .. })) > 0);
    }

    /// The two presses go through the toolbar's own button (review VNC-VIEW-R1 M7); View only is there for every tab.
    #[gpui::test]
    fn prod_opens_view_only_and_control_takes_two_presses_of_the_button(cx: &mut TestAppContext) {
        let lab = Lab::new("prod-control");
        let (vnc, cx) = connected(cx, &lab, true);
        click(&vnc, cx);
        assert!(
            !cx.update(|_, cx| vnc.read(cx).captured),
            "view-only: a click does not capture"
        );
        assert!(
            sent(&vnc, cx).is_empty(),
            "nothing reaches a view-only PROD desktop"
        );
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        click_on("vnc-view-only", cx);
        assert!(
            cx.update(|_, cx| vnc.read(cx).view_only),
            "one press only arms"
        );
        cx.update(|_, cx| {
            use crate::i18n::{Language, change_language_in_memory, install_initial_language};
            install_initial_language(Language::English, cx);
            for (language, expected) in [
                (Language::English, "Press again to control"),
                (Language::SimplifiedChinese, "再次点击以控制"),
            ] {
                change_language_in_memory(language, cx);
                assert_eq!(vnc.read(cx).view_only_label(cx), expected);
            }
        });
        click_on("vnc-view-only", cx);
        assert!(!cx.update(|_, cx| vnc.read(cx).view_only));
        click(&vnc, cx);
        assert!(cx.update(|_, cx| vnc.read(cx).captured));
    }

    #[gpui::test]
    fn view_only_is_one_press_away_on_any_tab(cx: &mut TestAppContext) {
        let lab = Lab::new("view-only");
        let (vnc, cx) = connected(cx, &lab, false);
        cx.simulate_keystrokes("f6");
        toolbar::finish_slide(cx);
        click_on("vnc-view-only", cx);
        assert!(cx.update(|_, cx| vnc.read(cx).view_only));
        click(&vnc, cx);
        assert!(!cx.update(|_, cx| vnc.read(cx).captured));
        click_on("vnc-view-only", cx);
        assert!(
            !cx.update(|_, cx| vnc.read(cx).view_only),
            "one press off outside PROD"
        );
    }

    /// The two presses go through the start card's Connect button, from the keyboard.
    #[gpui::test]
    fn a_prod_tab_waits_for_two_presses_of_connect_before_dialling(cx: &mut TestAppContext) {
        let lab = Lab::new("prod-start");
        let (vnc, cx) = view(cx, &lab, entry(true));
        show(&vnc, cx, true);
        assert!(
            matches!(phase(&vnc, cx), Phase::Start),
            "PROD never dials on show"
        );
        assert!(focused(&vnc, cx, 0), "Connect is the start card's default");
        press_enter(cx);
        assert!(matches!(phase(&vnc, cx), Phase::Start), "one press arms");
        assert_eq!(lab.dialled(), 0);
        press_enter(cx);
        assert!(matches!(phase(&vnc, cx), Phase::Connecting(_)));
        assert_eq!(lab.dialled(), 1);
        assert_eq!(lab.request(0).allowed, allowed::TLS, "PROD: TLS only");
    }

    /// VNC-UI-R4 M1 / review VNC-VIEW-R1 minor 6: the pin, then the record, then the PROD arm, then the engine.
    #[gpui::test]
    fn connect_reads_the_pin_then_the_record_then_arms_then_starts_the_engine(
        cx: &mut TestAppContext,
    ) {
        let lab = Lab::new("order");
        let (vnc, cx) = view(cx, &lab, entry(true));
        show(&vnc, cx, true);
        let press = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| vnc.update(cx, |v, cx| v.start_pressed(window, cx)));
            cx.run_until_parked();
        };
        let armed =
            |cx: &mut VisualTestContext| cx.update(|_, cx| vnc.read(cx).is_armed(Armed::Connect));
        // Both files unreadable (folders in their place): the pin speaks first, nothing is armed.
        std::fs::create_dir(lab.pins()).unwrap();
        std::fs::create_dir(lab.records()).unwrap();
        press(cx);
        let body = match phase(&vnc, cx) {
            Phase::Ended { card, .. } => card.body,
            p => panic!("{p:?}"),
        };
        assert!(body.contains("trusted certificates"), "{body}");
        assert!(!armed(cx));
        std::fs::remove_dir(lab.pins()).unwrap();
        press(cx);
        let body = match phase(&vnc, cx) {
            Phase::Ended { card, .. } => card.body,
            p => panic!("{p:?}"),
        };
        assert!(body.contains("which VNC hosts used TLS"), "{body}");
        assert!(body.contains("every VNC host may connect without TLS again"));
        assert!(!armed(cx));
        assert_eq!(lab.asked.get(), 0, "no engine asked yet");
        // Readable files, no engine: the first press only arms; the engine is asked at the second.
        std::fs::remove_dir(lab.records()).unwrap();
        lab.engine.set(false);
        press(cx);
        assert!(armed(cx));
        assert_eq!(lab.asked.get(), 0);
        press(cx);
        assert_eq!(lab.asked.get(), 1);
        assert_eq!(ended_title(&vnc, cx), "VNC engine missing");
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).stop_count.get()),
            1,
            "Close only on PROD"
        );
        lab.engine.set(true);
        press(cx);
        press(cx);
        assert_eq!(lab.dialled(), 1);
    }

    /// Review VNC-VIEW-R1 B1: Cancel is the trust card's default; Enter pins nothing and dials nothing.
    #[gpui::test]
    fn enter_on_the_trust_card_cancels_and_trusts_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("trust-enter");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [
                subtype(security::X509_VNC),
                Event::CertUntrusted(cert([3; 32])),
            ],
        );
        assert!(matches!(phase(&vnc, cx), Phase::Trust(_)));
        assert!(focused(&vnc, cx, 0), "Cancel is focused");
        press_enter(cx);
        assert!(!lab.pins().exists(), "nothing was trusted");
        assert_eq!(ended_title(&vnc, cx), "Disconnected");
        assert_eq!(lab.dialled(), 1, "no new attempt");
    }

    /// Review F2: a refusal below the policy (a TigerVNC lockout answering RFB 3.3) gets its own card; Reconnect is
    /// still TLS-only and nothing is written or removed.
    #[gpui::test]
    fn a_lockout_below_the_policy_keeps_the_session_tls_only(cx: &mut TestAppContext) {
        let lab = Lab::new("lockout");
        Records::open(&lab.records())
            .and_then(|mut r| r.record(None, "192.0.2.20", VNC_PORT, Word::Tls))
            .unwrap();
        let before = std::fs::read(lab.records()).unwrap();
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).allowed, allowed::TLS);
        let h = lab.helper(0);
        let mut n = [0u32; 10];
        n[0] = 1;
        n[1] = 3;
        let f = failed_frame(
            FailPhase::Negotiate,
            FailKind::Refused,
            n,
            b"Too many security failures",
        );
        feed(&h, &vnc, cx, [Event::decode(f[4], &f[5..]).unwrap()]);
        assert_eq!(ended_title(&vnc, cx), "The server refused the connection");
        assert!(focused(&vnc, cx, 0), "Reconnect is focused");
        press_enter(cx);
        assert_eq!(lab.dialled(), 2);
        assert_eq!(lab.request(1).allowed, allowed::TLS, "still TLS only");
        assert_eq!(
            std::fs::read(lab.records()).unwrap(),
            before,
            "record untouched"
        );
        assert!(!lab.pins().exists());
    }

    /// "Trust once" connects again pinned to exactly that certificate, TLS only, and writes no pin.
    #[gpui::test]
    fn trust_once_retries_pinned_and_saves_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("trust-once");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [
                subtype(security::X509_VNC),
                Event::CertUntrusted(cert([3; 32])),
            ],
        );
        assert!(matches!(phase(&vnc, cx), Phase::Trust(_)));
        cx.simulate_keystrokes("tab");
        assert!(focused(&vnc, cx, 1), "Tab reaches Trust once");
        press_enter(cx);
        assert_eq!(lab.dialled(), 2, "a new attempt");
        assert_eq!(lab.request(1).pin, Some([3; 32]));
        assert_eq!(lab.request(1).allowed & !allowed::TLS, 0, "TLS only");
        assert!(!lab.pins().exists(), "nothing was saved");
    }

    #[gpui::test]
    fn vnc_editor_password_waits_for_the_server_request(cx: &mut TestAppContext) {
        let lab = Lab::new("vnc-one-time");
        let mut e = entry(false);
        e.user = Some("alice".into());
        let (vnc, cx) = view(cx, &lab, e);
        cx.update(|_, cx| {
            vnc.update(cx, |v, _| {
                v.editor_password = Some(jettyterm_ssh::Secret::new("test-only"))
            })
        });
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::APPLE_SRP, &[36])]);
        assert!(matches!(phase(&vnc, cx), Phase::Connecting(_)));
        assert_eq!(h.sent(|c| matches!(c, Command::Credentials { .. })), 0);
        feed(&h, &vnc, cx, [asks(CredentialKind::UserPassword)]);
        assert_eq!(h.sent(|c|matches!(c,Command::Credentials{user:Some(user),password,..} if user.expose()=="alice" && password.expose()=="test-only")),1);
        assert!(password_empty(&vnc, cx));
        assert!(cx.update(|_, cx| vnc.read(cx).editor_password.is_none()));
        assert!(cx.update(|_, cx| vnc.read(cx).sftp_login().is_none()));
        feed(&h, &vnc, cx, [up(Auth::AppleSrp)]);
        assert!(cx.update(|_, cx| vnc.read(cx).sftp_login() == Some(("alice", "test-only"))));
    }

    #[gpui::test]
    fn vnc_saved_password_obeys_transport_scope_and_current_session(cx: &mut TestAppContext) {
        for (encrypted, allow_unencrypted, same_host, edit_during_read, presence, sends) in [
            (true, false, true, false, false, true),
            (true, false, false, false, false, false),
            (true, false, true, true, false, false),
            (true, false, true, false, true, false),
            (false, false, true, false, false, false),
            (false, true, true, false, false, true),
        ] {
            let lab = Lab::new("vnc-saved-login");
            let mut e = entry(false);
            let mut store = crate::credentials_view::Store::load(
                &lab.dir.join("vault.sqlite3"),
                Box::new(jettyterm_vault::MemoryStore::default()),
            )
            .unwrap();
            let mut credential =
                jettyterm_vault::Credential::new("Lab VNC", jettyterm_vault::Kind::Password);
            credential.hosts = vec![if same_host { &e.host } else { "192.0.2.99" }.to_string()];
            credential.username = Some("alice".into());
            credential.allow_unencrypted = allow_unencrypted;
            credential.require_presence = presence;
            e.credential = Some(
                store
                    .add(
                        credential,
                        &jettyterm_vault::Secret::from_slice(b"test-vnc"),
                    )
                    .unwrap(),
            );
            let id = e.credential.as_ref().unwrap();
            crate::vault_io::remember_details(&store.details(id).unwrap());
            let (vnc, cx) = view(cx, &lab, e.clone());
            show(&vnc, cx, true);
            let shown_user = cx.update(|_, cx| vnc.read(cx).user.read(cx).text());
            assert_eq!(shown_user, if same_host { "alice" } else { "" });
            crate::vault_io::forget_details(id);
            let h = lab.helper(0);
            if encrypted {
                feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
                feed(&h, &vnc, cx, [subtype(security::X509_PLAIN), verified()]);
            } else {
                feed(&h, &vnc, cx, [offer(security::APPLE_RSA_SRP, &[33])]);
            }
            assert_eq!(h.sent(|c| matches!(c, Command::Credentials { .. })), 0);
            cx.update(|_, cx| {
                vnc.update(cx, |v, cx| {
                    v.test_vault = Some(store);
                    h.events
                        .borrow_mut()
                        .push(Update::Event(asks(CredentialKind::UserPassword)));
                    v.pump(cx);
                    assert!(v.vault_task.is_some());
                    if edit_during_read {
                        e.credential = None;
                        v.set_entry(&e, cx);
                    }
                })
            });
            cx.run_until_parked();
            assert_eq!(
                h.sent(|c| matches!(c, Command::Credentials { .. })),
                usize::from(sends)
            );
            if sends {
                assert_eq!(
                    h.sent(|c| matches!(c, Command::Credentials { user, password, .. }
                        if user.as_ref().map(Secret::expose) == Some("alice")
                            && password.expose() == "test-vnc")),
                    1
                );
                assert!(matches!(phase(&vnc, cx), Phase::Connecting(_)));
                if !encrypted {
                    feed(
                        &h,
                        &vnc,
                        cx,
                        [fail(FailPhase::Auth, FailKind::AuthFailed, 0)],
                    );
                    assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
                    assert_eq!(
                        lab.dialled(),
                        1,
                        "a rejected password must not trigger a retry"
                    );
                    cx.simulate_input("replacement");
                    press_enter(cx);
                    let retry = lab.helper(1);
                    feed(&retry, &vnc, cx, [offer(security::APPLE_RSA_SRP, &[33])]);
                    feed(&retry, &vnc, cx, [asks(CredentialKind::UserPassword)]);
                    assert_eq!(
                        retry.sent(|c| matches!(c, Command::Credentials { password, .. }
                            if password.expose() == "replacement")),
                        1
                    );
                }
            } else {
                assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
            }
        }
    }

    #[gpui::test]
    fn apple_srp_uses_attempt_credentials_and_never_records_tls(cx: &mut TestAppContext) {
        let lab = Lab::new("apple-srp");
        let mut e = entry(false);
        e.user = Some("alice".into());
        let (vnc, cx) = view(cx, &lab, e);
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(
            &h,
            &vnc,
            cx,
            [offer(security::APPLE_RSA_SRP, &[33, 35, 36])],
        );
        assert!(matches!(phase(&vnc, cx), Phase::Connecting(_)));
        feed(&h, &vnc, cx, [asks(CredentialKind::UserPassword)]);
        assert!(password_focused(&vnc, cx));
        cx.simulate_input("test-secret");
        press_enter(cx);
        assert_eq!(
            h.sent(|c| matches!(c, Command::Credentials { user: Some(_), .. })),
            1
        );
        assert!(password_empty(&vnc, cx));
        feed(&h, &vnc, cx, [up(Auth::AppleRsaSrp)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        assert_eq!(lab.recorded(), None);
    }

    #[gpui::test]
    fn apple_gss_requires_explicit_consent_even_after_plain_vnc(cx: &mut TestAppContext) {
        let lab = Lab::new("apple-gss");
        lab.record(Word::PlainOk);
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::APPLE_GSS, &[35])]);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
        assert_eq!(h.sent(|c| matches!(c, Command::Go { .. })), 0);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.submit_unencrypted(cx)));
        feed(&h, &vnc, cx, [up(Auth::AppleGss)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        assert_eq!(h.sent(|c| matches!(c, Command::Credentials { .. })), 0);
    }

    /// Review VNC-VIEW-R1 B1: the unencrypted card's Enter is Cancel; `Go` is never sent.
    #[gpui::test]
    fn enter_on_the_kerberos_card_cancels_and_sends_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("plain-enter");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::APPLE_GSS, &[35])]);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
        assert!(focused(&vnc, cx, 0), "Cancel is focused");
        press_enter(cx);
        assert_eq!(ended_title(&vnc, cx), "Disconnected");
        assert_eq!(h.sent(|c| matches!(c, Command::Go { .. })), 0);
        assert!(h.stopped.get());
    }

    /// Default focus per card (VNC-UI-R4) and Escape = Cancel (review VNC-VIEW-R1 minors 1, 2, 4).
    #[gpui::test]
    fn each_card_has_its_default_focus_and_escape_cancels(cx: &mut TestAppContext) {
        let lab = Lab::new("focus");
        let mut e = entry(false);
        e.user = Some("me".into());
        let (vnc, cx) = view(cx, &lab, e);
        show(&vnc, cx, true);
        // Connecting: the pane, so a bounced second Enter cancels nothing; Escape cancels.
        assert!(matches!(phase(&vnc, cx), Phase::Connecting(_)));
        assert!(cx.update(|window, cx| vnc.focus_handle(cx).is_focused(window)));
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [
                subtype(security::X509_PLAIN),
                verified(),
                asks(CredentialKind::UserPassword),
            ],
        );
        // Password with the user name filled in: the password field.
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert!(password_focused(&vnc, cx));
        cx.simulate_keystrokes("escape");
        assert_eq!(ended_title(&vnc, cx), "Disconnected");
        assert!(h.stopped.get());
        // Ended: Reconnect (and a non-PROD Reconnect dials).
        assert!(focused(&vnc, cx, 0));
        press_enter(cx);
        assert_eq!(lab.dialled(), 2);
        cx.simulate_keystrokes("escape");
        assert_eq!(
            ended_title(&vnc, cx),
            "Disconnected",
            "Escape while connecting"
        );
    }

    #[gpui::test]
    fn a_changed_certificate_focuses_disconnect_and_escape_leaves(cx: &mut TestAppContext) {
        let lab = Lab::new("changed");
        jettyterm_tlstrust::pins::PinStore::open(&lab.pins())
            .and_then(|mut s| {
                s.insert_new(
                    jettyterm_vnc::PIN_SCOPE,
                    "192.0.2.20",
                    VNC_PORT,
                    CertPin([1; 32]),
                )
            })
            .unwrap();
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).pin, Some([1; 32]));
        assert_eq!(lab.request(0).allowed, allowed::TLS, "a pin narrows to TLS");
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [
                subtype(security::X509_VNC),
                Event::CertChanged {
                    pinned: [1; 32],
                    presented: cert([2; 32]),
                },
            ],
        );
        assert!(matches!(phase(&vnc, cx), Phase::Changed { .. }));
        assert!(focused(&vnc, cx, 0));
        cx.simulate_keystrokes("escape");
        assert_eq!(ended_title(&vnc, cx), "Disconnected");
    }

    /// Review VNC-VIEW-R1 M7: a `Go` the Sequence refuses ends with the policy card and nothing more is sent.
    #[gpui::test]
    fn a_refused_go_ends_with_the_policy_card(cx: &mut TestAppContext) {
        let lab = Lab::new("go-refused");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        // A second Go (a double press before the card redraws): the Sequence has nothing to proceed with.
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.go(cx);
                v.go(cx);
            })
        });
        match phase(&vnc, cx) {
            Phase::Ended { card, .. } => assert_eq!(card.kind, CardKind::Policy),
            p => panic!("{p:?}"),
        }
        assert_eq!(h.sent(|c| matches!(c, Command::Go { .. })), 1);
        assert!(h.stopped.get());
    }

    /// VNC-UI-R4 M5, review VNC-VIEW-R1 M2/M7: the server closes while the password card waits; the card stays,
    /// and submitting starts the same request again, which answers the same password request once.
    #[gpui::test]
    fn the_password_card_outlives_the_server_and_its_answer_dials_again(cx: &mut TestAppContext) {
        let lab = Lab::new("outlive");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h0 = lab.helper(0);
        feed(&h0, &vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        feed(&h0, &vnc, cx, [asks(CredentialKind::Password)]);
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert!(password_focused(&vnc, cx));
        cx.simulate_input("secret-longer");
        assert!(!password_empty(&vnc, cx));
        feed(&h0, &vnc, cx, [closed_under_card()]);
        exits(&h0, &vnc, cx);
        assert!(
            matches!(phase(&vnc, cx), Phase::Password(_)),
            "the card stays"
        );
        assert!(cx.update(|_, cx| vnc.read(cx).stopped_waiting.is_some()));
        assert!(!password_empty(&vnc, cx), "kept for the same question");
        press_enter(cx);
        assert_eq!(lab.dialled(), 2);
        assert_eq!(lab.request(1), lab.request(0), "the same request again");
        let h1 = lab.helper(1);
        feed(&h1, &vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        assert!(
            matches!(phase(&vnc, cx), Phase::Connecting(_)),
            "no second card"
        );
        assert_eq!(h1.sent(|c| matches!(c, Command::Go { .. })), 1);
        feed(&h1, &vnc, cx, [asks(CredentialKind::Password)]);
        assert_eq!(h1.sent(|c| matches!(c, Command::Credentials { .. })), 1);
        feed(&h1, &vnc, cx, [up(Auth::VncAuth)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
    }

    /// Review VNC-VIEW-R1 M2: the restarted attempt asks for X509Plain where the card answered X509Vnc: the password
    /// is wiped, never sent, and the card says why; a second stop in a row ends with the normal card.
    #[gpui::test]
    fn a_restart_that_asks_something_else_wipes_the_password(cx: &mut TestAppContext) {
        let lab = Lab::new("asks-else");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h0 = lab.helper(0);
        feed(&h0, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h0,
            &vnc,
            cx,
            [
                subtype(security::X509_VNC),
                verified(),
                asks(CredentialKind::Password),
            ],
        );
        cx.simulate_input("secret");
        feed(&h0, &vnc, cx, [closed_under_card()]);
        exits(&h0, &vnc, cx);
        press_enter(cx);
        let h1 = lab.helper(1);
        feed(&h1, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h1,
            &vnc,
            cx,
            [
                subtype(security::X509_PLAIN),
                verified(),
                asks(CredentialKind::UserPassword),
            ],
        );
        assert!(matches!(
            phase(&vnc, cx),
            Phase::Password(CredentialKind::UserPassword)
        ));
        assert!(password_empty(&vnc, cx));
        assert_eq!(cx.update(|_, cx| vnc.read(cx).card_note), Some(ASKS_ELSE));
        assert_eq!(h1.sent(|c| matches!(c, Command::Credentials { .. })), 0);
        feed(&h1, &vnc, cx, [closed_under_card()]);
        assert_eq!(ended_title(&vnc, cx), "Connection closed");
    }

    /// VNC-UI-R4 M1, review VNC-VIEW-R1 M7: a live tab without TLS that becomes PROD ends with the policy card.
    #[gpui::test]
    fn becoming_prod_ends_a_live_unencrypted_tab(cx: &mut TestAppContext) {
        let lab = Lab::new("becomes-prod");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::NONE, &[1])]);
        feed(&h, &vnc, cx, [up(Auth::None)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_environment(Some("prod".into()), cx)));
        cx.run_until_parked();
        match phase(&vnc, cx) {
            Phase::Ended { card, .. } => {
                let policy = policy::prod_unencrypted_card();
                assert_eq!((card.kind, &card.title), (policy.kind, &policy.title));
                assert_eq!(card.buttons, [Button::Close]);
                assert!(card.body.contains("now marked PROD"), "{}", card.body);
            }
            p => panic!("{p:?}"),
        }
        assert!(h.stopped.get());
        assert!(cx.update(|_, cx| vnc.read(cx).view_only));
        // Reconnect on PROD goes back to the start card (review VNC-VIEW-R1 M1).
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.press(Button::Reconnect, window, cx)));
        assert!(matches!(phase(&vnc, cx), Phase::Start));
        assert_eq!(lab.dialled(), 1);
    }

    /// Review VNC-VIEW-R1 M3: "Connect without TLS…" never writes a record, and a retry allows no
    /// more than the record read when it starts.
    #[gpui::test]
    fn connect_without_tls_writes_no_record_and_a_retry_takes_the_record_read_now(
        cx: &mut TestAppContext,
    ) {
        let lab = Lab::new("without-tls");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let no_x509 = |vnc: &Entity<VncView>, cx: &mut VisualTestContext, h: &Helper| {
            feed(h, vnc, cx, [offer(security::VENCRYPT, &[19, 2])]);
            feed(
                h,
                vnc,
                cx,
                [fail(FailPhase::Negotiate, FailKind::VeNCryptNoX509, 0)],
            );
            match phase(vnc, cx) {
                Phase::Ended { card, .. } => {
                    assert!(card.buttons.contains(&Button::ConnectWithoutTls))
                }
                p => panic!("{p:?}"),
            }
        };
        no_x509(&vnc, cx, &lab.helper(0));
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| v.press(Button::ConnectWithoutTls, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(lab.request(1).allowed, allowed::VNC_AUTH);
        let h1 = lab.helper(1);
        feed(&h1, &vnc, cx, [offer(security::VNC_AUTH, &[19, 2])]);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.submit_unencrypted(cx)));
        feed(&h1, &vnc, cx, [asks(CredentialKind::Password)]);
        press_enter(cx);
        feed(&h1, &vnc, cx, [up(Auth::VncAuth)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        assert_eq!(lab.recorded(), None, "no plain-ok from this path");
        // Again, but another tab recorded TLS for the host before the press: nothing is left to allow.
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.press(Button::Reconnect, window, cx)));
        cx.run_until_parked();
        no_x509(&vnc, cx, &lab.helper(2));
        lab.record(Word::Tls);
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| v.press(Button::ConnectWithoutTls, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(ended_title(&vnc, cx), "Not connected: TLS required");
        assert_eq!(lab.dialled(), 3);
    }

    /// Review VNC-VIEW-R1 M4: a tab hidden while it connects tells the server at `Connected`; shown again it waits
    /// for the picture, then takes input.
    #[gpui::test]
    fn a_tab_hidden_while_connecting_says_so_and_refreshes_when_shown(cx: &mut TestAppContext) {
        let lab = Lab::new("hidden");
        lab.record(Word::PlainOk);
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        show(&vnc, cx, false);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::NONE, &[1])]);
        feed(&h, &vnc, cx, [up(Auth::None)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        assert_eq!(
            h.sent(|c| matches!(c, Command::Visible { shown: false, .. })),
            1
        );
        assert!(!cx.update(|_, cx| vnc.read(cx).refreshing()));
        show(&vnc, cx, true);
        assert_eq!(
            h.sent(|c| matches!(
                c,
                Command::Visible {
                    shown: true,
                    epoch: 1
                }
            )),
            1
        );
        assert!(cx.update(|_, cx| vnc.read(cx).refreshing()));
        assert!(!cx.update(|_, cx| vnc.read(cx).input_on()));
        feed(&h, &vnc, cx, [Event::Refreshed { epoch: 1 }]);
        assert!(!cx.update(|_, cx| vnc.read(cx).refreshing()));
        assert!(cx.update(|_, cx| vnc.read(cx).input_on()));
    }

    /// Review VNC-VIEW-R1 minor 8: an edited session reaches the open tab; Reconnect dials the new host, port and
    /// Require TLS, while the live attempt keeps the identity it dialled.
    #[gpui::test]
    fn reconnect_dials_the_edited_session(cx: &mut TestAppContext) {
        let lab = Lab::new("edited");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).allowed, allowed::ALL);
        let mut e = entry(false);
        e.name = "vnc lab 2".into();
        e.host = "192.0.2.21".into();
        e.port = Some(5901);
        e.desktop.require_tls = true;
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_entry(&e, cx)));
        assert_eq!(cx.update(|_, cx| vnc.read(cx).title()), "vnc lab 2");
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).address()),
            "192.0.2.20:5900",
            "the live attempt keeps its identity"
        );
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.run_until_parked();
        press_enter(cx);
        let r = lab.request(1);
        assert_eq!((r.host.as_str(), r.port), ("192.0.2.21", 5901));
        assert_eq!(r.allowed, allowed::TLS);
    }

    #[gpui::test]
    fn a_session_edited_to_use_a_tunnel_dials_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("tunnel-edit");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.dialled(), 1);
        let mut e = entry(false);
        e.desktop.tunnel_via = Some("jump".into());
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_entry(&e, cx)));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.run_until_parked();
        press_enter(cx);
        cx.run_until_parked();
        assert_eq!(lab.dialled(), 1, "no direct dial for a tunnelled session");
        assert_eq!(ended_title(&vnc, cx), "This session now uses an SSH tunnel");
    }

    #[gpui::test]
    fn a_card_focuses_its_first_button_and_tab_stays_on_it_details_included(
        cx: &mut TestAppContext,
    ) {
        let lab = Lab::new("tab-order");
        let (vnc, cx) = connected(cx, &lab, false);
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.ended_for_test(
                    ended_card("Disconnected", "x", &[Button::Reconnect, Button::Close]),
                    cx,
                );
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(focused(&vnc, cx, 0), "Reconnect is the default");
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(false, window, cx)));
        assert!(focused(&vnc, cx, 1));
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(false, window, cx)));
        assert!(focused(&vnc, cx, DETAILS), "Details is the last stop");
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(false, window, cx)));
        assert!(focused(&vnc, cx, 0), "Tab wraps on the card");
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(true, window, cx)));
        assert!(focused(&vnc, cx, DETAILS));
    }

    #[gpui::test]
    fn the_release_chord_and_hiding_release_the_keyboard(cx: &mut TestAppContext) {
        let lab = Lab::new("release");
        let (vnc, cx) = connected(cx, &lab, false);
        click(&vnc, cx);
        sent(&vnc, cx);
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-;"
        } else {
            "ctrl-shift-space"
        });
        assert!(!cx.update(|_, cx| vnc.read(cx).captured));
        assert!(sent(&vnc, cx).iter().any(|c| c.contains("ReleaseAll")));
        click(&vnc, cx);
        let mut fb = jettyterm_remote_display::Framebuffer::default();
        fb.resize(256, 256).expect("size");
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| {
                v.add_tile_for_test(
                    &fb,
                    Rect {
                        x: 0,
                        y: 0,
                        w: 256,
                        h: 256,
                    },
                );
                v.set_visible(false, window, cx);
            })
        });
        let v = cx.update(|_, cx| (vnc.read(cx).captured, vnc.read(cx).tiles.len()));
        assert_eq!(v, (false, 0), "hidden: released and no tiles kept");
    }

    /// Review VNC-TUNNEL-R1 B2: what the editor reads and forgets is per via. Two tunnels to the same target are two
    /// identities, the direct one is a third, and forgetting one leaves the others.
    #[test]
    fn tls_known_and_forget_are_per_via() {
        use jettyterm_vnc::records::via_addr;
        let lab = Lab::new("per-via");
        let (recs, pins) = (lab.records(), lab.pins());
        let (a, b) = (via_addr("kvm-a.lab", 22), via_addr("kvm-b.lab", 2222));
        let known =
            |via: Option<&str>| tls_known_in(Some(&recs), Some(&pins), via, "127.0.0.1", 5900);
        for (via, sha) in [(&a, 1u8), (&b, 2)] {
            jettyterm_tlstrust::pins::PinStore::open(&pins)
                .and_then(|mut s| {
                    s.insert_new(
                        &pin_scope(Some(via)).unwrap(),
                        "127.0.0.1",
                        5900,
                        CertPin([sha; 32]),
                    )
                })
                .unwrap();
            Records::open(&recs)
                .and_then(|mut r| r.record(Some(via), "127.0.0.1", 5900, Word::Tls))
                .unwrap();
        }
        for via in [&a, &b] {
            let k = known(Some(via));
            assert!(k.tls && k.pinned && !k.unreadable, "{via}");
        }
        assert!(!known(None).any(), "the direct identity is another one");
        assert!(
            !known(Some(&via_addr("kvm-a2.lab", 22))).any(),
            "an edited via host is a new identity"
        );
        assert!(
            known(Some("bad via")).unreadable,
            "a via that can't be keyed"
        );

        forget_tls_in(Some(&recs), Some(&pins), Some(&a), "127.0.0.1", 5900).unwrap();
        assert!(!known(Some(&a)).any());
        let k = known(Some(&b));
        assert!(k.tls && k.pinned, "the other tunnel keeps its own");
        assert!(
            forget_tls_in(Some(&recs), Some(&pins), Some("bad via"), "127.0.0.1", 5900).is_err()
        );
    }

    /// Review VNC-TUNNEL-R1 B2: a certificate trusted and a record written through a tunnel never narrow a direct
    /// tab to the same host and port, and the direct tab's trust is written under the direct scope only.
    #[gpui::test]
    fn a_tunnel_identity_never_applies_to_the_direct_tab(cx: &mut TestAppContext) {
        let lab = Lab::new("via-not-direct");
        let via = jettyterm_vnc::records::via_addr("jump.lab", 22);
        jettyterm_tlstrust::pins::PinStore::open(&lab.pins())
            .and_then(|mut s| {
                s.insert_new(
                    &pin_scope(Some(&via)).unwrap(),
                    "192.0.2.20",
                    VNC_PORT,
                    CertPin([3; 32]),
                )
            })
            .unwrap();
        Records::open(&lab.records())
            .and_then(|mut r| r.record(Some(&via), "192.0.2.20", VNC_PORT, Word::Tls))
            .unwrap();
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).pin, None);
        assert_eq!(lab.request(0).allowed, allowed::ALL);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).path), policy::Path::Direct);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).via.clone()), None);
    }
}
