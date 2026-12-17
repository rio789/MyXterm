//! Session editor (New / Edit session). Structure follows MobaXterm's editor, as the owner asked: a session-type
//! row, "Basic settings", then settings pages (Advanced SSH, Network). The look follows MyXterm's tokens
//! (DES-004). It adds a live, copyable preview of the equivalent OpenSSH command and field-level validation.
//! Reusable credentials come from the vault (VAULT-001). A typed SSH password can be handed to one connection only.

use crate::assets::icon;
use crate::connect;
use crate::i18n::text as i18n_text;
use crate::secure_input::SecureInput;
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, size};
use crate::workspace::{Workspace, band, env_plate, keycap};
use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, SharedString, Subscription, Task, Window, div, prelude::*, px,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use jettyterm_sessions::{
    Engine, Entry, Flow, Kind, LogIfExists, LogMode, LogOptions, Parity, Proxy, ProxyKind,
    SerialOptions,
};

pub enum EditorEvent {
    /// The validated entry (id empty for a new session) and whether to connect right away.
    Save {
        entry: Box<Entry>,
        connect: bool,
        password: Option<Arc<Mutex<Option<jettyterm_ssh::Secret>>>>,
    },
    Cancel,
    /// A stored password was changed or forgotten here: the Credentials tab and the pickers re-read the index.
    CredentialsChanged,
}

/// "Change password" for the chosen credential (GitHub Discussion #87): two secret fields (wiped fixed buffers, never
/// a `String`; BUG-074), shared with the quick "Change saved password…" sheet.
type PasswordChange = crate::password_change::PasswordFields;

/// A saved SSH session that can carry an RDP/VNC tunnel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TunnelHost {
    pub id: String,
    pub name: String,
    /// Its host and port (22 when unset) as a VNC identity names a tunnel (`jettyterm_vnc::records::via_addr`).
    pub via: String,
}

/// A VNC identity as the record and the pin key it (review VNC-TUNNEL-R1 B2): the tunnel's SSH `host:port` (`None`
/// on a direct route), the target host and port.
type VncIdentity = (Option<String>, String, u16);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Advanced,
    Network,
    /// Serial sessions: BREAK length and vendor presets.
    Serial,
}

/// The editor's text fields, as Tab stops.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Field {
    Host,
    User,
    Port,
    TelnetPort,
    RdpPort,
    VncPort,
    Workdir,
    SerialPort,
    Baud,
    ViaQuery,
    PwSecret,
    PwAgain,
    Name,
    /// Filter existing tags or create a new one.
    TagSearch,
    Key,
    KeyPass,
    AuthPassword,
    RemoteCmd,
    Keepalive,
    Jump,
    Timeout,
    ProxyCmd,
    ProxyHost,
    ProxyPort,
    ProxyUser,
    BreakMs,
}

/// Segmented controls and chip groups: each is ONE Tab stop; the arrow keys pick inside it (S14.01).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Group {
    Kind,
    Shell,
    SerialPorts,
    Baud,
    DataBits,
    Parity,
    StopBits,
    Flow,
    Via,
    OpenIn,
    SignIn,
    AuthMethod,
    TagPicker,
    Tags,
    Pages,
    Presets,
    ProxyMode,
    ProxyCred,
}

impl Group {
    fn id(self) -> &'static str {
        match self {
            Group::Kind => "g-kind",
            Group::Shell => "g-shell",
            Group::SerialPorts => "g-ports",
            Group::Baud => "g-baud",
            Group::DataBits => "g-db",
            Group::Parity => "g-par",
            Group::StopBits => "g-sb",
            Group::Flow => "g-flow",
            Group::Via => "g-via",
            Group::OpenIn => "g-open-in",
            Group::SignIn => "g-sign-in",
            Group::AuthMethod => "g-auth-method",
            Group::TagPicker => "g-tag-picker",
            Group::Tags => "g-tags",
            Group::Pages => "g-pages",
            Group::Presets => "g-presets",
            Group::ProxyMode => "g-proxy-mode",
            Group::ProxyCred => "g-proxy-cred",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Check {
    Fullscreen,
    Tofu,
    RequireNla,
    LegacyGraphics,
    RequireTls,
    Compress,
    X11,
    Agent,
    X11Trusted,
    Engine,
}

impl Check {
    fn id(self) -> &'static str {
        match self {
            Check::Fullscreen => "o-fullscreen",
            Check::Tofu => "o-tofu",
            Check::RequireNla => "o-require-nla",
            Check::LegacyGraphics => "o-legacy-graphics",
            Check::RequireTls => "o-require-tls",
            Check::Compress => "o-compress",
            Check::X11 => "o-x11",
            Check::Agent => "o-agent",
            Check::X11Trusted => "o-x11-trusted",
            Check::Engine => "o-engine",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Button {
    Close,
    PortsRefresh,
    PwChange,
    PwForget,
    PwSave,
    PwCancel,
    TlsForget,
    LoginHelp,
    EngineHint,
    StoreKey,
    PickKey,
    CopyCmd,
    Cancel,
    Save,
    Connect,
}

/// One Tab stop of the editor (RC2 S14.01: Tab skipped Username and Port and walked the Environment chips one by
/// one, because text fields weren't Tab stops and every chip was). The order is explicit: [`tab_order`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Stop {
    Field(Field),
    Group(Group),
    Check(Check),
    Button(Button),
}

impl From<Field> for Stop {
    fn from(f: Field) -> Stop {
        Stop::Field(f)
    }
}
impl From<Group> for Stop {
    fn from(g: Group) -> Stop {
        Stop::Group(g)
    }
}
impl From<Check> for Stop {
    fn from(c: Check) -> Stop {
        Stop::Check(c)
    }
}
impl From<Button> for Stop {
    fn from(b: Button) -> Stop {
        Stop::Button(b)
    }
}

/// What the visible form holds beyond its type and page: everything [`tab_order`] needs, nothing else.
#[derive(Clone, Copy, Debug)]
struct Shape {
    kind: Kind,
    page: Option<Page>,
    /// Serial: the last scan found ports (one chip each).
    ports_listed: bool,
    /// RDP/VNC: no tunnel host chosen, so the search field shows.
    via_search: bool,
    /// The chosen credential is in the index: Change / Forget password show.
    pw_listed: bool,
    /// The Change password fields are open.
    pw_fields: bool,
    /// Windows: the "stored passwords need the built-in engine" link shows.
    engine_hint: bool,
    x11: bool,
    builtin: bool,
    proxy: ProxyMode,
    /// The footer shows the command preview with its Copy button.
    copy_cmd: bool,
    /// VNC: the tab can open the session, so Require TLS shows.
    vnc_tls: bool,
    /// VNC: something is recorded for this host and port and the session isn't PROD: "Forget TLS record…" shows.
    tls_forget: bool,
    auth: SshAuthMode,
}

fn name_first(kind: Kind) -> bool {
    matches!(kind, Kind::Ssh | Kind::Rdp | Kind::Vnc)
}

/// The editor's Tab order: every control of the visible form in visual order (header, type row,
/// the selected protocol’s fields, page tabs, the page, footer). Tab wraps from the last to the first.
fn tab_order(s: &Shape) -> Vec<Stop> {
    use Button as B;
    use Check as C;
    use Field as F;
    use Group as G;
    let mut o: Vec<Stop> = vec![B::Close.into(), G::Kind.into()];
    let add_name = |o: &mut Vec<Stop>| {
        o.extend([
            Stop::from(F::Name),
            G::TagPicker.into(),
            F::TagSearch.into(),
            G::Tags.into(),
        ]);
    };
    if name_first(s.kind) {
        add_name(&mut o);
    }
    match s.kind {
        Kind::Ssh => o.extend([Stop::from(F::Host), F::Port.into()]),
        Kind::Mosh => o.extend([Stop::from(F::Host), F::User.into(), F::Port.into()]),
        Kind::Telnet => o.extend([Stop::from(F::Host), F::TelnetPort.into()]),
        Kind::Rdp | Kind::Vnc => {
            let rdp = s.kind == Kind::Rdp;
            o.push(F::Host.into());
            if rdp {
                o.push(F::User.into());
            }
            o.push(if rdp { F::RdpPort } else { F::VncPort }.into());
            if s.via_search {
                o.push(F::ViaQuery.into());
            }
            o.push(G::Via.into());
            if rdp {
                o.extend([
                    Stop::from(C::Fullscreen),
                    C::Tofu.into(),
                    G::OpenIn.into(),
                    C::RequireNla.into(),
                    C::LegacyGraphics.into(),
                ]);
            } else {
                o.push(G::OpenIn.into());
                if s.vnc_tls {
                    o.push(C::RequireTls.into());
                }
                if s.tls_forget {
                    o.push(B::TlsForget.into());
                }
            }
        }
        Kind::Local => o.extend([Stop::from(F::Workdir), G::Shell.into()]),
        Kind::Serial => {
            o.extend([Stop::from(F::SerialPort), B::PortsRefresh.into()]);
            if s.ports_listed {
                o.push(G::SerialPorts.into());
            }
            o.extend([
                Stop::from(G::Baud),
                F::Baud.into(),
                G::DataBits.into(),
                G::Parity.into(),
                G::StopBits.into(),
                G::Flow.into(),
            ]);
        }
    }
    if matches!(s.kind, Kind::Ssh | Kind::Rdp | Kind::Telnet | Kind::Serial) {
        if s.kind == Kind::Ssh {
            o.push(G::AuthMethod.into());
        }
        if s.kind != Kind::Ssh || s.auth == SshAuthMode::Vault {
            o.extend([Stop::from(B::LoginHelp), G::SignIn.into()]);
        }
        if s.pw_listed {
            if !s.pw_fields {
                o.push(B::PwChange.into());
            }
            o.push(B::PwForget.into());
        }
        if s.pw_fields {
            o.extend([
                Stop::from(F::PwSecret),
                F::PwAgain.into(),
                B::PwSave.into(),
                B::PwCancel.into(),
            ]);
        }
        if s.engine_hint {
            o.push(B::EngineHint.into());
        }
    }
    if s.kind == Kind::Ssh {
        if s.auth != SshAuthMode::Vault {
            o.push(F::User.into());
        }
        if s.auth == SshAuthMode::Password {
            o.push(F::AuthPassword.into());
        } else if s.auth == SshAuthMode::Key {
            o.extend([
                Stop::from(F::Key),
                Stop::from(B::PickKey),
                Stop::from(F::KeyPass),
                Stop::from(B::StoreKey),
            ]);
        }
    }
    if !name_first(s.kind) {
        add_name(&mut o);
    }
    if s.page.is_some() {
        o.push(G::Pages.into());
    }
    match s.page {
        Some(Page::Advanced) => {
            if s.kind == Kind::Ssh {
                o.extend([
                    Stop::from(F::RemoteCmd),
                    Stop::from(F::Keepalive),
                    Stop::from(C::Compress),
                    Stop::from(C::X11),
                    Stop::from(C::Agent),
                ]);
                if s.x11 {
                    o.push(C::X11Trusted.into());
                }
                o.push(C::Engine.into());
            } else {
                o.extend([Stop::from(F::Key), B::PickKey.into()]);
            }
        }
        Some(Page::Network) => {
            o.extend([Stop::from(F::Jump), F::Timeout.into(), G::ProxyMode.into()]);
            match s.proxy {
                ProxyMode::None => {}
                ProxyMode::Command => o.push(F::ProxyCmd.into()),
                ProxyMode::Socks5 | ProxyMode::Http => {
                    o.extend([
                        Stop::from(F::ProxyHost),
                        F::ProxyPort.into(),
                        F::ProxyUser.into(),
                    ]);
                    if s.builtin {
                        o.push(G::ProxyCred.into());
                    }
                }
            }
        }
        Some(Page::Serial) => o.extend([Stop::from(G::Presets), F::BreakMs.into()]),
        None => {}
    }
    if s.copy_cmd {
        o.push(B::CopyCmd.into());
    }
    o.extend([Stop::from(B::Cancel), B::Save.into(), B::Connect.into()]);
    o
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SshAuthMode {
    Password,
    Key,
    Vault,
}

/// The settings pages of a session type, in tab order.
fn pages_for(kind: Kind) -> Vec<(Page, &'static str)> {
    let mut v = Vec::new();
    match kind {
        Kind::Ssh => v.extend([(Page::Advanced, "Advanced SSH"), (Page::Network, "Network")]),
        Kind::Mosh => v.push((Page::Advanced, "SSH login")),
        Kind::Serial => v.push((Page::Serial, "Serial settings")),
        Kind::Telnet | Kind::Rdp | Kind::Vnc | Kind::Local => {}
    }
    v
}

/// Tab (`forward`) or Shift+Tab from position `at` of `len` stops, wrapping within the sheet. From nowhere (the sheet
/// itself focused), Tab goes to the first stop and Shift+Tab to the last.
pub(crate) fn step(len: usize, at: Option<usize>, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (at, forward) {
        (Some(i), true) => (i + 1) % len,
        (Some(i), false) => (i + len - 1) % len,
        (None, true) => 0,
        (None, false) => len - 1,
    })
}

/// The choice an arrow key picks in a group of `len` choices whose current one is `at` (wrapping, like radio
/// buttons): ←/↑ previous, →/↓ next, Home first, End last. `None` for any other key.
fn arrow_target(key: &str, at: Option<usize>, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match key {
        "left" | "up" => Some(at.map_or(len - 1, |i| (i + len - 1) % len)),
        "right" | "down" => Some(at.map_or(0, |i| (i + 1) % len)),
        "home" => Some(0),
        "end" => Some(len - 1),
        _ => None,
    }
}

/// What a chip does when picked, by click or by arrow key.
type Pick = Rc<dyn Fn(&mut SessionEditor, &mut Window, &mut Context<SessionEditor>)>;

fn pick(
    f: impl Fn(&mut SessionEditor, &mut Window, &mut Context<SessionEditor>) + 'static,
) -> Pick {
    Rc::new(f)
}

/// The editor's proxy choice (SSH-010): none, a SOCKS5 / HTTP proxy, or a ProxyCommand argv.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ProxyMode {
    None,
    Socks5,
    Http,
    Command,
}

/// Serial ports found by the last scan: `None` while scanning.
type PortScan = Option<Result<Vec<jettyterm_serial::PortInfo>, String>>;

/// One line under the type control describing the selected type.
/// The sheet: 680 px wide (DES-007 §5.9), at most 94 % of the window either way.
const SHEET_W: f32 = 680.0;
const SHEET_MAX: f32 = 0.94;
/// The sheet's side padding (`px_5`, both sides).
const SHEET_PAD: f32 = 40.0;
/// The type row with every name shown: seven equal tiles wide enough for the longest name ("Telnet": 6 + icon 14 + 6
/// + ~44 + 6 px), 2 px apart, in a 2 px frame.
const TYPE_ROW_NAMED_W: f32 = 7.0 * 76.0 + 6.0 * 2.0 + 4.0;
/// The type row with only the selected type named: six icon tiles (6 + 14 + 6 px) and the named one (checked by the
/// tests against the smallest window).
#[cfg(test)]
const TYPE_ROW_COMPACT_W: f32 = 6.0 * 26.0 + 76.0 + 6.0 * 2.0 + 4.0;
/// Cancel, Save and Save & connect with their gaps: they never shrink.
const FOOTER_BUTTONS_W: f32 = 300.0;
/// The three keyboard hints (⌘↩ save · ⇧⌘↩ connect · tab next) with their gaps.
const FOOTER_HINTS_W: f32 = 280.0;

/// What the editor shows in a window `window_w` px wide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditorFit {
    /// Every type tile shows its name (else only the selected one; the others are icons with a tooltip).
    type_labels: bool,
    /// The footer shows the keyboard hints beside the buttons.
    key_hints: bool,
}

/// RC1 S13.05: at the smallest window (480 px) the type row clipped its last name and the footer cut off most of
/// Save & connect. What doesn't fit gives way (names, then hints) so every control stays on screen.
fn editor_fit(window_w: f32) -> EditorFit {
    let inner = SHEET_W.min(window_w * SHEET_MAX) - SHEET_PAD;
    EditorFit {
        type_labels: inner >= TYPE_ROW_NAMED_W,
        key_hints: inner >= FOOTER_BUTTONS_W + FOOTER_HINTS_W,
    }
}

fn kind_blurb(k: Kind) -> &'static str {
    match k {
        Kind::Ssh => "Terminal and files over SSH.",
        Kind::Mosh => "SSH that survives roaming and sleep (needs mosh on both ends).",
        Kind::Telnet => "Plain-text terminal for legacy devices. Unencrypted.",
        Kind::Serial => "A console port on this computer (USB or built-in).",
        Kind::Rdp => {
            "Remote desktop (Windows, xrdp, GNOME): in a JettyTerm tab or the system RDP client, as set in \u{201c}Open in\u{201d} below."
        }
        Kind::Vnc => "Remote screen, opened in the system VNC viewer.",
        Kind::Local => "A shell on this computer.",
    }
}

fn kind_name(k: Kind) -> &'static str {
    k.name()
}

fn editor_label(cx: &App, label: &str) -> String {
    let key = match label {
        "Authentication" => "session-authentication",
        "Remote host" => "session-label-remote-host",
        "Sign in with" => "session-label-sign-in-with",
        "Username" => "session-label-username",
        "Password" => "session-label-password",
        "Port" => "session-label-port",
        "Session name" => "session-label-session-name",
        "Tag" => "session-label-tags",
        "Key passphrase" => "session-label-key-pass",
        "Private key" => "session-label-private-key",
        "Remote command" => "session-label-remote-command",
        "Keepalive (s)" => "session-label-keepalive",
        "sends a probe when idle" => "session-hint-keepalive",
        "SSH keys / agent" => "session-signin-ssh-keys",
        "Type the password" => "session-signin-type-password",
        "None (type it)" => "session-signin-none-type-it",
        "Add named logins in Shell > Credentials. Secrets stay in the system store." => {
            "session-signin-add-credential-hint"
        }
        "Compression" => "session-option-compression",
        "X11 forwarding" => "session-option-x11",
        "Agent forwarding" => "session-option-agent",
        "the remote host can use your keys while connected" => "session-hint-agent",
        "Trusted X11" => "session-option-trusted-x11",
        "remote X programs get full access to your display: other windows, keystrokes, screen" => {
            "session-hint-trusted-x11"
        }
        "Use JettyTerm's SSH engine (instead of system ssh)" => "session-option-engine",
        "Close" => "session-close",
        "Cancel" => "session-cancel",
        "Choose…" => "session-choose",
        "required" => "session-required",
        _ => return label.to_owned(),
    };
    i18n_text(cx, key, label)
}

fn editor_placeholder(cx: &App, field: Field) -> String {
    let (key, fallback) = match field {
        Field::Host => ("session-placeholder-host", "server.example or 192.0.2.10"),
        Field::TagSearch => ("session-tag-search", "Search or create a tag"),
        Field::User => ("session-placeholder-username", "login (optional)"),
        Field::AuthPassword => ("session-placeholder-password", "Enter your login password"),
        Field::KeyPass => (
            "session-placeholder-key-pass",
            "Enter the key passphrase (if set)",
        ),
        Field::Port => ("session-placeholder-port", "22"),
        Field::Name => ("session-placeholder-name", "defaults to user@host"),
        Field::Key => (
            "session-placeholder-key",
            "Drop a private key or enter its path",
        ),
        Field::RemoteCmd => (
            "session-placeholder-remote-command",
            "Enter a command or drop a shell script",
        ),
        Field::Keepalive => ("session-placeholder-keepalive", "off"),
        _ => return String::new(),
    };
    i18n_text(cx, key, fallback)
}

fn engine_hint_text(cx: &App, engine: Engine) -> String {
    let (key, fallback) = if engine == Engine::Builtin {
        (
            "session-engine-hint-builtin",
            "Sign-in in the tab, stored passwords, and Files over the same connection.",
        )
    } else if cfg!(windows) {
        (
            "session-engine-hint-windows",
            "Off: the system ssh in the terminal. Windows OpenSSH can't share the connection, so Files signs in again.",
        )
    } else {
        (
            "session-engine-hint-system",
            "Off: your system ssh uses the settings of this session and asks for passwords in the terminal.",
        )
    };
    i18n_text(cx, key, fallback)
}

// RemoteCommand is a single line. Preserve shell syntax, comments and here-docs across line breaks.
fn script_command(source: &str) -> Option<String> {
    let normalized = source.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let script = normalized.trim_end_matches('\n');
    if script.trim().is_empty()
        || script.contains("PRIVATE KEY-----")
        || script
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
    {
        return None;
    }
    let cmd = if script.contains(['\n', '\t', '%']) || script.starts_with("#!") {
        let shell = if script.lines().next().is_some_and(|l| {
            l.starts_with("#!") && l.ends_with("/bash") || l == "#!/usr/bin/env bash"
        }) {
            "bash"
        } else {
            "sh"
        };
        let escaped = script
            .replace('\\', "\\\\")
            .replace('\'', "\\047")
            .replace('%', "\\045")
            .replace('\n', "\\n")
            .replace('\t', "\\t");
        format!("printf '{escaped}\\n' | {shell}")
    } else {
        script.to_owned()
    };
    (cmd.len() <= 1024).then_some(cmd)
}

fn visible_kinds(show_more: bool, current: Kind) -> &'static [Kind] {
    let basic = &KINDS[..3];
    if show_more || !basic.contains(&current) {
        &KINDS
    } else {
        basic
    }
}

const KINDS: [Kind; 7] = [
    Kind::Ssh,
    Kind::Rdp,
    Kind::Vnc,
    Kind::Local,
    Kind::Mosh,
    Kind::Telnet,
    Kind::Serial,
];

/// Two environment tags are the same chip: case and surrounding spaces ignored, and a built-in's other spellings
/// (`production`, `prd`, `live`, `stage`, `stg`) are that built-in.
fn same_env(a: &str, b: &str) -> bool {
    fn canon(e: &str) -> String {
        if jettyterm_sessions::is_prod_alias(e) {
            return "prod".into();
        }
        e.trim().to_lowercase()
    }
    canon(a) == canon(b)
}

fn primary_tag(tags: &[String]) -> Option<&str> {
    tags.iter()
        .find(|tag| jettyterm_sessions::is_prod_env(tag))
        .or_else(|| tags.first())
        .map(String::as_str)
}

fn tag_options(tags: &[String], available: Vec<Vec<String>>) -> Vec<String> {
    let labels = jettyterm_sessions::env_labels::installed();
    let mut options: Vec<String> = Vec::new();
    for name in labels
        .labels()
        .iter()
        .map(|l| l.name.as_str())
        .chain(available.iter().flatten().chain(tags).map(String::as_str))
    {
        let name = name.trim();
        if !name.is_empty() && !options.iter().any(|t| same_env(t, name)) {
            options.push(name.to_owned());
        }
    }
    options
}

pub struct SessionEditor {
    pub(crate) show_more_session_types: bool,
    base: Entry,
    is_new: bool,
    kind: Kind,
    page: Option<Page>,
    host: Entity<TextInput>,
    user: Entity<TextInput>,
    port: Entity<TextInput>,
    key: Entity<TextInput>,
    remote_cmd: Entity<TextInput>,
    keepalive: Entity<TextInput>,
    jump: Entity<TextInput>,
    timeout: Entity<TextInput>,
    /// Proxy (SSH-010): mode, server fields, the ProxyCommand line and the proxy password's credential.
    proxy_mode: ProxyMode,
    proxy_host: Entity<TextInput>,
    proxy_port: Entity<TextInput>,
    proxy_user: Entity<TextInput>,
    proxy_cmd: Entity<TextInput>,
    proxy_credential: Option<String>,
    name: Entity<TextInput>,
    workdir: Entity<TextInput>,
    serial_port: Entity<TextInput>,
    baud: Entity<TextInput>,
    break_ms: Entity<TextInput>,
    telnet_port: Entity<TextInput>,
    rdp_port: Entity<TextInput>,
    vnc_port: Entity<TextInput>,
    /// RDP/VNC: full screen, FreeRDP trust-on-first-use, and the saved SSH session carrying a tunnel.
    fullscreen: bool,
    cert_tofu: bool,
    /// RDP: open in a MyXterm tab (Some(true)), the system client (Some(false)) or as Settings says (None).
    embed: Option<bool>,
    /// RDP in a tab: NLA required (otherwise NLA and TLS are offered, TLS only with the user's consent per host).
    require_nla: bool,
    /// RDP in a tab: no graphics pipeline (bitmap updates only).
    legacy_graphics: bool,
    /// VNC in a tab: TLS only (session option `require_tls`).
    require_tls: bool,
    /// VNC: what was recorded for (via, host, port) when the editor opened, when the tunnel hosts arrived or after
    /// Forget.
    vnc_tls_known: Option<(VncIdentity, crate::vnc_view::TlsKnown)>,
    tls_forget_armed: bool,
    /// See [`Self::set_vnc_tab_possible`].
    vnc_tab_possible: bool,
    /// The saved session is PROD (Forget is never offered for it, whatever the unsaved chip says).
    saved_prod: bool,
    /// The result of "Forget TLS record…" (text, error).
    tls_note: Option<(String, bool)>,
    tunnel_via: Option<String>,
    /// Saved SSH sessions offered as tunnel carriers.
    tunnel_hosts: Vec<TunnelHost>,
    /// Search over saved SSH sessions for the RDP/VNC tunnel (no chip wall, no preselection: UI review R2).
    via_query: Entity<TextInput>,
    /// Local shell: detected shells (`None` while detecting), and the chosen shell path or WSL distribution.
    shells: Option<Vec<crate::shells::Profile>>,
    shell: Option<String>,
    wsl_distro: Option<String>,
    _shell_scan: Option<Task<()>>,
    data_bits: u8,
    parity: Parity,
    stop_bits: u8,
    flow: Flow,
    ports: PortScan,
    _scan: Option<Task<()>>,
    compression: bool,
    x11: bool,
    /// Trusted X11 forwarding (only with `x11`).
    x11_trusted: bool,
    agent: bool,
    /// Which SSH implementation opens the terminal (ADR-0004).
    engine: Engine,
    tags: Vec<String>,
    tag_options: Vec<String>,
    tag_search: Entity<TextInput>,
    tag_cursor: usize,
    tags_open: bool,
    /// Named credentials (id, label) for the picker; `credential` is the chosen id.
    login_help: bool,
    login_open: bool,
    login_query: Entity<TextInput>,
    login_cursor: usize,
    login_scroll: gpui::ScrollHandle,
    key_pass: Entity<SecureInput>,
    auth_password: Entity<SecureInput>,
    importing_key: bool,
    credentials: Vec<(String, String)>,
    credential: Option<String>,
    ssh_auth_mode: SshAuthMode,
    /// "Change password" fields for the chosen credential, while open.
    pw_change: Option<PasswordChange>,
    /// "Forget password" pressed once: the next press deletes it.
    pw_forget_armed: bool,
    /// A Change / Forget running on the vault thread (BUG-019): what it is doing.
    pw_busy: Option<String>,
    /// The outcome of the last Change / Forget: text and whether it failed.
    pw_notice: Option<(String, bool)>,
    _pw_task: Option<gpui::Task<()>>,
    error: Option<String>,
    /// Risky PROD changes awaiting a second, explicit Save (DES-005 M9 / UI_SPEC §5).
    confirm: Option<Vec<String>>,
    copied: bool,
    focus: FocusHandle,
    /// The scrolling body between the header and the footer (Tab keeps the focused field in view).
    body_scroll: gpui::ScrollHandle,
    /// Focus handles of the stops that aren't text fields (made on first use).
    handles: RefCell<HashMap<Stop, FocusHandle>>,
    /// The stops the last render drew, in paint order: Tab never moves to one that isn't on screen.
    rendered: RefCell<Vec<Stop>>,
    /// Where the last frame painted each non-field stop (Tab scrolls the body to it).
    stop_bounds: Rc<RefCell<HashMap<Stop, gpui::Bounds<gpui::Pixels>>>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for SessionEditor {}

impl Focusable for SessionEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// One line under the engine checkbox: what the choice means.
/// Under the X11 options (SSH-018).
const X11_HINT: &str = "Untrusted (the default) limits what remote X programs can see and needs the xauth program; some programs only work trusted. Needs a local X server: XQuartz on macOS, VcXsrv or X410 on Windows.";

fn opt(s: &Option<String>) -> &str {
    s.as_deref().unwrap_or("")
}

fn num<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

fn none_if_empty(s: String) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn parse_num<T: std::str::FromStr>(what: &str, s: &str) -> Result<Option<T>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    s.parse()
        .map(Some)
        .map_err(|_| format!("{what}: `{s}` is not a number"))
}

/// The Save and Save & connect labels. While risky PROD changes wait for their second Save, the buttons say that
/// the next press confirms them (S13.02: the first Save of a PROD removal looked like it did nothing).
pub(crate) fn save_labels(confirm_pending: bool) -> (&'static str, &'static str) {
    if confirm_pending {
        ("Confirm save", "Confirm & connect")
    } else {
        ("Save", "Save & connect")
    }
}

/// Whether this Save only asks: there are risky PROD changes and they are not exactly the ones already shown (a
/// second Save of the same changes applies them; any edit in between asks again).
pub(crate) fn needs_confirm(risky: &[String], shown: Option<&[String]>) -> bool {
    !risky.is_empty() && shown != Some(risky)
}

/// The footer line shown after the first Save of risky PROD changes: what changes, and that one more Save applies it.
pub(crate) fn confirm_text(risky: &[String]) -> String {
    let removes_prod = risky.iter().any(|r| r.starts_with("environment: "));
    let what = if removes_prod {
        "Removes the PROD mark"
    } else {
        "Changes a PROD session"
    };
    format!(
        "{what}: {}. Nothing is saved yet: press Confirm save (or Confirm & connect) to apply.",
        risky.join("; ")
    )
}

/// Changes to an existing PROD session that change *where* or *how* it connects, or lower its environment.
pub(crate) fn risky_changes(old: &Entry, new: &Entry, is_new: bool) -> Vec<String> {
    if is_new || !old.is_prod() {
        return Vec::new();
    }
    let show = |v: Option<&str>| v.filter(|s| !s.is_empty()).unwrap_or("(none)").to_string();
    let mut out = Vec::new();
    let mut diff = |what: &str, a: Option<&str>, b: Option<&str>| {
        if a.unwrap_or("") != b.unwrap_or("") {
            out.push(format!("{what}: {} → {}", show(a), show(b)));
        }
    };
    diff("host", Some(&old.host), Some(&new.host));
    diff("user", old.user.as_deref(), new.user.as_deref());
    let (op, np) = (
        old.port.map(|p| p.to_string()),
        new.port.map(|p| p.to_string()),
    );
    diff("port", op.as_deref(), np.as_deref());
    diff("jump hosts", old.jump.as_deref(), new.jump.as_deref());
    diff(
        "key file",
        old.identity_file.as_deref(),
        new.identity_file.as_deref(),
    );
    diff(
        "remote command",
        old.ssh.remote_command.as_deref(),
        new.ssh.remote_command.as_deref(),
    );
    diff(
        "credential",
        old.credential.as_deref(),
        new.credential.as_deref(),
    );
    let proxy = |e: &Entry| match (&e.ssh.proxy, e.ssh.proxy_command.is_empty()) {
        (Some(p), _) => Some(format!(
            "{} {}:{}",
            match p.kind {
                ProxyKind::Socks5 => "socks5",
                ProxyKind::Http => "http",
            },
            p.host,
            p.port
        )),
        (None, false) => Some(connect::join_args(&e.ssh.proxy_command)),
        (None, true) => None,
    };
    diff("proxy", proxy(old).as_deref(), proxy(new).as_deref());
    if !new.is_prod() {
        diff(
            "environment",
            primary_tag(&old.tag_names()),
            primary_tag(&new.tag_names()),
        );
    }
    diff(
        "serial port",
        Some(&old.serial.port),
        Some(&new.serial.port),
    );
    diff(
        "tunnel via",
        old.desktop.tunnel_via.as_deref(),
        new.desktop.tunnel_via.as_deref(),
    );
    if old.kind != new.kind {
        out.push(format!(
            "type: {} → {}",
            kind_name(old.kind),
            kind_name(new.kind)
        ));
    }
    if new.ssh.agent_forwarding && !old.ssh.agent_forwarding {
        out.push("agent forwarding: off → on".into());
    }
    // Trusted X11 gives the host full access to this display (UI_SPEC §5: widening access on PROD is confirmed).
    let x11 = |e: &Entry| match e.ssh.x11_mode() {
        jettyterm_sessions::X11Forward::Off => "off",
        jettyterm_sessions::X11Forward::Untrusted => "untrusted",
        jettyterm_sessions::X11Forward::Trusted => "trusted",
    };
    if new.ssh.x11_mode() == jettyterm_sessions::X11Forward::Trusted
        && old.ssh.x11_mode() != new.ssh.x11_mode()
    {
        out.push(format!("X11 forwarding: {} → trusted", x11(old)));
    }
    // Whether and where a production record exists (SESSION_LOGGING_R1 M8).
    if new.log.mode == LogMode::Never && old.log.mode != LogMode::Never {
        out.push(format!(
            "log automatically: {} → never",
            log_mode_name(old.log.mode)
        ));
    }
    let mut diff = |what: &str, a: Option<&str>, b: Option<&str>| {
        if a.unwrap_or("") != b.unwrap_or("") {
            out.push(format!(
                "{what}: {} → {}",
                a.filter(|s| !s.is_empty()).unwrap_or("(app setting)"),
                b.filter(|s| !s.is_empty()).unwrap_or("(app setting)")
            ));
        }
    };
    diff(
        "log folder",
        old.log.folder.as_deref(),
        new.log.folder.as_deref(),
    );
    diff(
        "log file name",
        old.log.template.as_deref(),
        new.log.template.as_deref(),
    );
    let ie = |o: Option<LogIfExists>| o.map(if_exists_name);
    diff(
        "if the log exists",
        ie(old.log.if_exists),
        ie(new.log.if_exists),
    );
    out
}

fn log_mode_name(m: LogMode) -> &'static str {
    match m {
        LogMode::Follow => "app setting",
        LogMode::Always => "always",
        LogMode::Never => "never",
    }
}

fn if_exists_name(m: LogIfExists) -> &'static str {
    match m {
        LogIfExists::New => "new file",
        LogIfExists::Append => "append",
    }
}

impl SessionEditor {
    /// New sessions inherit the tags of the active filter.
    pub fn new(
        entry: Option<&Entry>,
        initial_tags: Vec<String>,
        available: Vec<Vec<String>>,
        credentials: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SessionEditor {
        let is_new = entry.is_none();
        let mut base = entry.cloned().unwrap_or_default();
        if is_new {
            base.set_tags(initial_tags);
        }
        let tags = base.tag_names();
        let tag_options = tag_options(&tags, available);
        let mut subs = Vec::new();
        let mut field = |ph: &str, v: &str, mono: bool, max: usize, cx: &mut Context<Self>| {
            let input = cx.new(|cx| {
                let t = TextInput::new(ph, v, cx).max_len(max);
                if mono { t.mono() } else { t }
            });
            subs.push(
                cx.subscribe(&input, |this: &mut Self, _, _: &InputEvent, cx| {
                    this.error = None;
                    this.confirm = None;
                    this.copied = false;
                    cx.notify();
                }),
            );
            input
        };
        let e = &base;
        let host = field("server.example or 192.0.2.10", &e.host, true, 253, cx);
        // Bytes, not characters: an RDP name may be 256 characters of any script (SSH still checks its own 64).
        let user = field("login (optional)", opt(&e.user), true, 1024, cx);
        let port = field("22", &num(e.port), true, 5, cx);
        let key = field(
            "Drop a private key or enter its path",
            opt(&e.identity_file),
            true,
            1024,
            cx,
        );
        let remote_cmd = field(
            "Enter a command or drop a shell script",
            opt(&e.ssh.remote_command),
            true,
            1024,
            cx,
        );
        let keepalive = field("off", &num(e.ssh.keepalive_secs), true, 4, cx);
        let jump = field(
            "user@bastion:22, user@inner   (in order)",
            opt(&e.jump),
            true,
            1024,
            cx,
        );
        let timeout = field(
            "system default",
            &num(e.ssh.connect_timeout_secs),
            true,
            4,
            cx,
        );
        let px = e.ssh.proxy.as_ref();
        let proxy_host = field(
            "proxy.example or 192.0.2.1",
            px.map(|p| p.host.as_str()).unwrap_or(""),
            true,
            253,
            cx,
        );
        let proxy_port = field("1080 / 3128", &num(px.map(|p| p.port)), true, 5, cx);
        let proxy_user = field(
            "none, or the credential's login",
            px.and_then(|p| p.username.as_deref()).unwrap_or(""),
            true,
            255,
            cx,
        );
        let proxy_cmd = field(
            "e.g. aws ssm start-session --target %h --document-name AWS-StartSSHSession",
            &connect::join_args(&e.ssh.proxy_command),
            true,
            4096,
            cx,
        );
        let name = field("defaults to user@host", &e.name, false, 128, cx);
        let tag_search = field("", "", false, 256, cx);
        let workdir = field("home folder", opt(&e.working_dir), true, 1024, cx);
        let via_query = field("Tunnel through a saved SSH session…", "", false, 128, cx);
        let serial_port = field(
            if cfg!(windows) {
                "COM3"
            } else if cfg!(target_os = "macos") {
                "/dev/cu.usbserial-…"
            } else {
                "/dev/ttyUSB0"
            },
            &e.serial.port,
            true,
            256,
            cx,
        );
        let baud = field(
            "custom",
            &if jettyterm_serial::BAUD_PRESETS.contains(&e.serial.baud) {
                String::new()
            } else {
                e.serial.baud.to_string()
            },
            true,
            7,
            cx,
        );
        let break_ms = field("250", &num(e.serial.break_ms), true, 4, cx);
        let telnet_port = field(
            "23",
            &if e.kind == Kind::Telnet {
                num(e.port)
            } else {
                String::new()
            },
            true,
            5,
            cx,
        );
        let kind_port = |k: Kind| {
            if e.kind == k {
                num(e.port)
            } else {
                String::new()
            }
        };
        let rdp_port = field("3389", &kind_port(Kind::Rdp), true, 5, cx);
        let vnc_port = field("5900", &kind_port(Kind::Vnc), true, 5, cx);
        let placeholder = i18n_text(cx, "session-login-search", "Search login methods…");
        let login_query = cx.new(|cx| TextInput::new(&placeholder, "", cx).max_len(128));
        subs.push(
            cx.subscribe(&login_query, |this: &mut Self, _, _: &InputEvent, cx| {
                this.login_cursor = 0;
                this.login_scroll.set_offset(Default::default());
                cx.notify();
            }),
        );
        subs.push(
            cx.subscribe(&tag_search, |this: &mut Self, _, _: &InputEvent, cx| {
                this.tag_cursor = 0;
                if !this.tag_search.read(cx).text().is_empty() {
                    this.tags_open = true;
                }
            }),
        );
        subs.push(cx.on_focus(
            &tag_search.focus_handle(cx),
            window,
            |this: &mut Self, _, cx| {
                this.tags_open = true;
                cx.notify();
            },
        ));
        let focus = cx.focus_handle();
        let first = match base.kind {
            Kind::Local => &workdir,
            Kind::Serial => &serial_port,
            Kind::Ssh | Kind::Telnet | Kind::Rdp | Kind::Vnc | Kind::Mosh => &host,
        };
        window.focus(&first.focus_handle(cx), cx);
        let proxy_mode = match (&base.ssh.proxy, base.ssh.proxy_command.is_empty()) {
            (Some(p), _) if p.kind == ProxyKind::Socks5 => ProxyMode::Socks5,
            (Some(_), _) => ProxyMode::Http,
            (None, false) => ProxyMode::Command,
            (None, true) => ProxyMode::None,
        };
        let proxy_credential = base.ssh.proxy.as_ref().and_then(|p| p.credential.clone());
        let mut editor = SessionEditor {
            is_new,
            show_more_session_types: false,
            kind: base.kind,
            page: pages_for(base.kind).first().map(|(page, _)| *page),
            serial_port,
            baud,
            break_ms,
            telnet_port,
            rdp_port,
            vnc_port,
            fullscreen: base.desktop.fullscreen,
            cert_tofu: base.desktop.cert_tofu,
            embed: base.desktop.embed,
            require_nla: base.desktop.nla == jettyterm_sessions::RdpNla::Require,
            legacy_graphics: base.desktop.legacy_graphics,
            require_tls: base.desktop.require_tls,
            // A tunnelled identity needs the via session's host: read once the tunnel hosts arrive.
            vnc_tls_known: (base.kind == Kind::Vnc
                && !base.host.trim().is_empty()
                && base.desktop.tunnel_via.is_none())
            .then(|| {
                let port = base.port.unwrap_or(jettyterm_sessions::VNC_PORT);
                let host = base.host.trim().to_string();
                let k = crate::vnc_view::tls_known(None, &host, port);
                ((None, host, port), k)
            }),
            tls_forget_armed: false,
            vnc_tab_possible: false,
            saved_prod: base.is_prod(),
            tls_note: None,
            tunnel_via: base.desktop.tunnel_via.clone(),
            tunnel_hosts: Vec::new(),
            via_query,
            shells: None,
            shell: base.shell.clone(),
            wsl_distro: base.wsl_distro.clone(),
            _shell_scan: None,
            data_bits: base.serial.data_bits,
            parity: base.serial.parity,
            stop_bits: base.serial.stop_bits,
            flow: base.serial.flow,
            ports: None,
            _scan: None,
            compression: base.ssh.compression,
            x11: base.ssh.x11,
            x11_trusted: base.ssh.x11_trusted,
            agent: base.ssh.agent_forwarding,
            engine: if base
                .credential
                .as_deref()
                .is_some_and(jettyterm_vault::is_ssh_key_id)
            {
                Engine::Builtin
            } else {
                base.ssh.engine
            },
            tags,
            tag_options,
            tag_search,
            tag_cursor: 0,
            tags_open: false,
            credential: base.credential.clone(),
            ssh_auth_mode: match base.credential.as_deref() {
                Some(_) => SshAuthMode::Vault,
                None if base.identity_file.is_some() => SshAuthMode::Key,
                _ => SshAuthMode::Password,
            },
            pw_change: None,
            pw_forget_armed: false,
            pw_busy: None,
            pw_notice: None,
            _pw_task: None,
            login_help: false,
            login_open: false,
            login_query,
            login_cursor: 0,
            login_scroll: gpui::ScrollHandle::new(),
            importing_key: false,
            key_pass: cx.new(|cx| SecureInput::new("", cx)),
            auth_password: cx.new(|cx| SecureInput::new("", cx)),
            credentials,
            base,
            host,
            user,
            port,
            key,
            remote_cmd,
            keepalive,
            jump,
            timeout,
            proxy_mode,
            proxy_credential,
            proxy_host,
            proxy_port,
            proxy_user,
            proxy_cmd,
            name,
            workdir,
            error: None,
            confirm: None,
            copied: false,
            focus,
            body_scroll: gpui::ScrollHandle::new(),
            handles: RefCell::default(),
            rendered: RefCell::default(),
            stop_bounds: Rc::default(),
            _subs: subs,
        };
        if editor.kind == Kind::Serial {
            editor.scan_ports(cx);
        }
        if editor.kind == Kind::Local {
            editor.scan_shells(cx);
        }
        editor
    }

    /// Saved SSH sessions that can carry an RDP/VNC tunnel. A VNC session through one of them reads what is
    /// recorded for its identity now (the via is that session's host and port).
    pub fn set_tunnel_hosts(&mut self, hosts: Vec<TunnelHost>, cx: &App) {
        self.tunnel_hosts = hosts;
        if self.kind == Kind::Vnc && self.tunnel_via.is_some() {
            self.vnc_tls_known = self.vnc_identity(cx).map(|id| {
                let k = crate::vnc_view::tls_known(id.0.as_deref(), &id.1, id.2);
                (id, k)
            });
        }
    }

    /// Settings > Remote desktop > VNC client is Built-in and the engine is installed: only then can a VNC session's
    /// "MyXterm tab" choice open a tab (review VNC-VIEW-R1 M5); otherwise the editor says so under Open in.
    pub fn set_vnc_tab_possible(&mut self, possible: bool) {
        self.vnc_tab_possible = possible;
    }

    /// Detects local shells off the UI thread (TERM-111: on demand, never at startup).
    fn scan_shells(&mut self, cx: &mut Context<Self>) {
        if self.shells.is_some() || self._shell_scan.is_some() {
            return;
        }
        self._shell_scan = Some(cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async { crate::shells::detect() }).await;
            let _ = this.update(cx, |this, cx| {
                this.shells = Some(found);
                cx.notify();
            });
        }));
    }

    /// Lists serial ports off the UI thread (SER-001: on demand, never polled).
    fn scan_ports(&mut self, cx: &mut Context<Self>) {
        self.ports = None;
        self._scan = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async { jettyterm_serial::list_ports() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.ports = Some(found);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The baud rate: the custom field if filled, else the selected chip (kept in `base`).
    fn baud_value(&self, cx: &App) -> Result<u32, String> {
        Ok(parse_num::<u32>("baud rate", &self.text(&self.baud, cx))?
            .unwrap_or(self.base.serial.baud))
    }

    fn text(&self, f: &Entity<TextInput>, cx: &App) -> String {
        f.read(cx).text()
    }

    fn ssh_username(&self, cx: &App) -> Result<String, String> {
        none_if_empty(self.text(&self.user, cx))
            .ok_or_else(|| i18n_text(cx, "session-ssh-username-required", "Enter a username"))
    }

    /// The entry the form describes, validated. The error names the field.
    fn build(&self, cx: &App) -> Result<Entry, String> {
        let mut e = self.base.clone();
        e.kind = self.kind;
        e.set_tags(self.tags.clone());
        e.credential = self.credential.clone();
        // Session logging follows application defaults. The editor no longer exposes per-session logging.
        e.log = LogOptions::default();
        match self.kind {
            Kind::Local => {
                e.host = String::new();
                e.working_dir = none_if_empty(self.text(&self.workdir, cx));
                if let Some(d) = &e.working_dir
                    && d.chars().any(char::is_control)
                {
                    return Err("start directory can't contain control characters".into());
                }
                e.shell = self.shell.clone();
                e.wsl_distro = self.wsl_distro.clone();
                if let Some(d) = &e.wsl_distro
                    && !crate::shells::valid_wsl_distro(d)
                {
                    return Err(format!("invalid WSL distribution name `{d}`"));
                }
                if let Some(s) = &e.shell
                    && !std::path::Path::new(s).is_absolute()
                {
                    return Err(format!("shell `{s}` isn't an absolute path"));
                }
                let default_name = match (&e.wsl_distro, &e.shell) {
                    (Some(d), _) => format!("WSL {d}"),
                    (None, Some(s)) => crate::shells::display_name(s),
                    (None, None) => "Local shell".into(),
                };
                e.name = none_if_empty(self.text(&self.name, cx)).unwrap_or(default_name);
            }
            Kind::Rdp | Kind::Vnc => {
                let rdp = self.kind == Kind::Rdp;
                e.host = self.text(&self.host, cx).trim().to_string();
                e.user = if rdp {
                    none_if_empty(self.text(&self.user, cx))
                } else {
                    None
                };
                let (field, default) = if rdp {
                    (&self.rdp_port, jettyterm_sessions::RDP_PORT)
                } else {
                    (&self.vnc_port, jettyterm_sessions::VNC_PORT)
                };
                e.port = parse_num::<u16>("port", &self.text(field, cx))?.filter(|p| *p != default);
                e.jump = None;
                e.identity_file = None;
                // RDP in a tab can sign in with a named credential (its password goes to NLA only).
                e.credential = if rdp { self.credential.clone() } else { None };
                e.ssh = Default::default();
                e.desktop = jettyterm_sessions::DesktopOptions {
                    tunnel_via: self.tunnel_via.clone(),
                    fullscreen: rdp && self.fullscreen,
                    cert_tofu: rdp && self.cert_tofu,
                    embed: self.embed,
                    nla: if rdp && self.require_nla {
                        jettyterm_sessions::RdpNla::Require
                    } else {
                        jettyterm_sessions::RdpNla::Prefer
                    },
                    legacy_graphics: rdp && self.legacy_graphics,
                    // The user's own tick only: a lock derived from PROD or the TLS record is never written here.
                    require_tls: !rdp && self.require_tls,
                };
                let t = crate::remote_desktop::target(&e)?;
                e.name = none_if_empty(self.text(&self.name, cx))
                    .unwrap_or_else(|| format!("{} {}", kind_name(self.kind), t.host));
            }
            Kind::Mosh => {
                e.host = self.text(&self.host, cx).trim().to_string();
                e.user = none_if_empty(self.text(&self.user, cx));
                e.port = parse_num("port", &self.text(&self.port, cx))?.filter(|p| *p != 22);
                e.identity_file = none_if_empty(self.text(&self.key, cx));
                e.jump = None;
                e.credential = None;
                e.ssh = Default::default();
                // The same checks mosh will apply when the tab opens (host, user, port, key path characters).
                connect::mosh_command(
                    &e,
                    std::path::Path::new("mosh"),
                    "ssh",
                    None,
                    &[("LANG", Some("C.UTF-8"))],
                )?;
                let t = connect::from_entry(&e)?;
                e.name = none_if_empty(self.text(&self.name, cx))
                    .unwrap_or_else(|| format!("mosh {}", t.label()));
            }
            Kind::Serial => {
                e.host = String::new();
                e.user = None;
                e.port = None;
                let port = self.text(&self.serial_port, cx).trim().to_string();
                if port.is_empty() {
                    return Err("serial port: pick a port or type its path".into());
                }
                if port.chars().any(char::is_control) {
                    return Err("serial port can't contain control characters".into());
                }
                // Windows: device names only (COM3, \\.\COM12), never a UNC or file path.
                jettyterm_serial::check_port_name(&port)
                    .map_err(|e| format!("serial port: {e}"))?;
                let break_ms = parse_num::<u32>("BREAK length", &self.text(&self.break_ms, cx))?;
                if let Some(ms) = break_ms
                    && !(1..=5000).contains(&ms)
                {
                    return Err("BREAK length must be 1–5000 ms".into());
                }
                e.serial = SerialOptions {
                    port,
                    baud: self.baud_value(cx)?,
                    data_bits: self.data_bits,
                    parity: self.parity,
                    stop_bits: self.stop_bits,
                    flow: self.flow,
                    break_ms,
                };
                crate::backends::line_settings(&e.serial).validate()?;
                let short = e
                    .serial
                    .port
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or("serial")
                    .to_string();
                e.name = none_if_empty(self.text(&self.name, cx))
                    .unwrap_or_else(|| format!("{short} console"));
            }
            Kind::Telnet => {
                let host = self.text(&self.host, cx).trim().to_string();
                if host.is_empty() {
                    return Err("telnet host is required".into());
                }
                if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err("host can't contain spaces or control characters".into());
                }
                e.host = host;
                e.user = None;
                e.port = parse_num::<u16>("port", &self.text(&self.telnet_port, cx))?
                    .filter(|p| *p != jettyterm_sessions::TELNET_PORT);
                if e.port == Some(0) {
                    return Err("port must be 1–65535".into());
                }
                e.name = none_if_empty(self.text(&self.name, cx))
                    .unwrap_or_else(|| format!("telnet {}", e.host));
            }
            Kind::Ssh => {
                e.host = self.text(&self.host, cx).trim().to_string();
                e.user = if self.ssh_auth_mode == SshAuthMode::Vault {
                    None
                } else {
                    Some(self.ssh_username(cx)?)
                };
                e.port = parse_num("port", &self.text(&self.port, cx))?.filter(|p| *p != 22);
                e.identity_file = (self.ssh_auth_mode == SshAuthMode::Key)
                    .then(|| none_if_empty(self.text(&self.key, cx)))
                    .flatten();
                e.jump = none_if_empty(self.text(&self.jump, cx));
                e.ssh.compression = self.compression;
                e.ssh.x11 = self.x11;
                e.ssh.x11_trusted = self.x11 && self.x11_trusted;
                e.ssh.agent_forwarding = self.agent;
                e.ssh.engine = self.engine;
                e.ssh.remote_command = none_if_empty(self.text(&self.remote_cmd, cx));
                e.ssh.keepalive_secs = parse_num("keepalive", &self.text(&self.keepalive, cx))?;
                e.ssh.connect_timeout_secs =
                    parse_num("connect timeout", &self.text(&self.timeout, cx))?;
                self.build_proxy(&mut e, cx)?;
                let t = connect::from_entry(&e)?;
                if t.is_builtin()
                    && let Some(m) = connect::builtin_unsupported(&e.ssh)
                {
                    return Err(m);
                }
                e.name = none_if_empty(self.text(&self.name, cx)).unwrap_or_else(|| t.label());
            }
        }
        Ok(e)
    }

    /// The proxy fields into `e.ssh` (validated again by `connect::from_entry`).
    fn build_proxy(&self, e: &mut Entry, cx: &App) -> Result<(), String> {
        e.ssh.proxy = None;
        e.ssh.proxy_command = Vec::new();
        let kind = match self.proxy_mode {
            ProxyMode::None => return Ok(()),
            ProxyMode::Command => {
                let argv = connect::split_args(&self.text(&self.proxy_cmd, cx))?;
                if argv.is_empty() {
                    return Err("proxy command: type the program and its arguments".into());
                }
                e.ssh.proxy_command = argv;
                return Ok(());
            }
            ProxyMode::Socks5 => ProxyKind::Socks5,
            ProxyMode::Http => ProxyKind::Http,
        };
        let host = self.text(&self.proxy_host, cx).trim().to_string();
        if host.is_empty() {
            return Err("proxy host is required".into());
        }
        let port = parse_num::<u16>("proxy port", &self.text(&self.proxy_port, cx))?.unwrap_or(
            match kind {
                ProxyKind::Socks5 => 1080,
                ProxyKind::Http => 3128,
            },
        );
        e.ssh.proxy = Some(Proxy {
            kind,
            host,
            port,
            username: none_if_empty(self.text(&self.proxy_user, cx).trim().to_string()),
            credential: self.proxy_credential.clone(),
        });
        Ok(())
    }

    fn risky_changes(&self, new: &Entry) -> Vec<String> {
        risky_changes(&self.base, new, self.is_new)
    }

    fn save(&mut self, connect: bool, cx: &mut Context<Self>) {
        let password_mode = self.kind == Kind::Ssh && self.ssh_auth_mode == SshAuthMode::Password;
        if self.kind == Kind::Ssh
            && self.ssh_auth_mode == SshAuthMode::Vault
            && self.credential.is_none()
        {
            self.error = Some(i18n_text(
                cx,
                "session-auth-choose-credential",
                "Choose a credential",
            ));
            cx.notify();
            return;
        }
        if self.kind == Kind::Ssh
            && self.credential.is_some()
            && !self
                .credentials
                .iter()
                .any(|(id, _)| Some(id) == self.credential.as_ref())
        {
            self.error = Some(i18n_text(
                cx,
                "session-login-missing",
                "This credential no longer exists. Choose another login method.",
            ));
            cx.notify();
            return;
        }
        let password_empty = self.auth_password.read(cx).is_empty();
        if password_mode && !connect && !password_empty {
            self.error = Some(i18n_text(
                cx,
                "session-password-connect-only",
                "Use Save & connect to send this password once. It cannot be saved.",
            ));
            cx.notify();
            return;
        }
        if password_mode && connect {
            let field = self.auth_password.read(cx);
            if let Some(problem) = field.input_problem() {
                self.error = Some(crate::secure_input::problem_text(problem).to_string());
                cx.notify();
                return;
            }
            if password_empty {
                self.error = Some(i18n_text(
                    cx,
                    "session-password-required",
                    "Enter the password for this connection.",
                ));
                cx.notify();
                return;
            }
        }
        if self.importing_key || !self.key_pass.read(cx).is_empty() {
            self.error = Some(i18n_text(
                cx,
                "session-key-pending",
                "Store the key in Credentials first, or clear its passphrase.",
            ));
            cx.notify();
            return;
        }
        match self.build(cx) {
            Ok(entry) => {
                let risky = self.risky_changes(&entry);
                if needs_confirm(&risky, self.confirm.as_deref()) {
                    // The first Save shows exactly what changes; only a second Save of the same changes goes through
                    // (UI_SPEC §5). The buttons then read "Confirm …" so the second step is visible (S13.02).
                    self.error = None;
                    self.confirm = Some(risky);
                    cx.notify();
                    return;
                }
                let password = (password_mode && connect).then(|| {
                    Arc::new(Mutex::new(Some(
                        self.auth_password
                            .update(cx, |input, cx| input.take_secret(cx)),
                    )))
                });
                cx.emit(EditorEvent::Save {
                    entry: Box::new(entry),
                    connect,
                    password,
                })
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        match k.key.as_str() {
            // The Change password fields take Enter and Escape while they are open.
            "escape" if self.tags_open => {
                self.tags_open = false;
                self.tag_search
                    .update(cx, |input, cx| input.set_text("", cx));
                if let Some(handle) = self.stop_handle(Group::TagPicker.into(), cx) {
                    window.focus(&handle, cx);
                }
                cx.notify();
            }
            "escape" if self.login_help => {
                self.login_help = false;
                cx.notify();
            }
            "escape" if self.login_open => self.toggle_login(window, cx),
            "escape" if self.pw_change.is_some() => self.close_password_change(window, cx),
            "enter" if self.pw_change.is_some() && !k.modifiers.secondary(cx) => {
                self.save_password(window, cx)
            }
            "escape" => cx.emit(EditorEvent::Cancel),
            "enter" if k.modifiers.secondary(cx) => self.save(k.modifiers.shift, cx),
            "enter" if self.tag_search.focus_handle(cx).is_focused(window) => {
                if !self.tag_search.read(cx).text().trim().is_empty()
                    && let Some((name, _)) = self.tag_matches(cx).first()
                {
                    self.toggle_tag(name.clone(), cx);
                    self.tags_open = false;
                    if let Some(handle) = self.stop_handle(Group::TagPicker.into(), cx) {
                        window.focus(&handle, cx);
                    }
                    cx.notify();
                }
            }
            "tab" => self.move_focus(!k.modifiers.shift, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn uses_named_key(&self) -> bool {
        self.credential
            .as_deref()
            .is_some_and(jettyterm_vault::is_ssh_key_id)
    }

    /// What [`tab_order`] needs to know about the form as it is now.
    fn shape(&self, cx: &App) -> Shape {
        let pw_listed = !self.uses_named_key()
            && self
                .credential
                .as_ref()
                .is_some_and(|id| self.credentials.iter().any(|(i, _)| i == id));
        // `password_actions`: shown for a listed credential, or with a notice after Forget.
        let pw_shown = self.credential.is_some() && (pw_listed || self.pw_notice.is_some());
        Shape {
            kind: self.kind,
            page: self.page,
            ports_listed: matches!(&self.ports, Some(Ok(p)) if !p.is_empty()),
            via_search: !self
                .tunnel_via
                .as_deref()
                .is_some_and(|id| self.tunnel_hosts.iter().any(|h| h.id == *id)),
            pw_listed,
            pw_fields: pw_shown && self.pw_change.is_some(),
            engine_hint: cfg!(windows)
                && self.kind == Kind::Ssh
                && pw_listed
                && self.engine == Engine::System,
            x11: self.x11,
            builtin: self.engine == Engine::Builtin,
            proxy: self.proxy_mode,
            copy_cmd: self.error.is_none() && self.confirm.is_none() && self.preview(cx).is_some(),
            vnc_tls: self.vnc_security_shown(),
            tls_forget: self.tls_forget_shown(cx),
            auth: self.ssh_auth_mode,
        }
    }

    /// VNC: the security group shows where the tab can open the session (not "System app", not tunnelled).
    /// Only there: the system VNC app decides its own encryption (review VNC-VIEW-R1 round 2, E1).
    fn vnc_security_shown(&self) -> bool {
        self.kind == Kind::Vnc
            && self.vnc_tab_possible
            && self.embed != Some(false)
            && self.tunnel_via.is_none()
    }

    fn editor_prod(&self) -> bool {
        self.tags.iter().any(|t| jettyterm_sessions::is_prod_env(t))
    }

    /// The chosen tunnel session, when it still exists.
    fn via_session(&self) -> Option<&TunnelHost> {
        let id = self.tunnel_via.as_deref()?;
        self.tunnel_hosts.iter().find(|h| h.id == id)
    }

    /// The via of the identity the fields name: `Some(None)` on a direct route, `Some(Some(host:port))` through
    /// the chosen SSH session; `None` when that session no longer exists or its host can't be part of a key
    /// (nothing is looked up or forgotten then).
    fn vnc_via(&self) -> Option<Option<String>> {
        if self.tunnel_via.is_none() {
            return Some(None);
        }
        let via = &self.via_session()?.via;
        jettyterm_vnc::records::pin_scope(Some(via))?;
        Some(Some(via.clone()))
    }

    /// The via, host and port the VNC fields name now, as the record and the pin key them.
    fn vnc_identity(&self, cx: &App) -> Option<VncIdentity> {
        let host = self.text(&self.host, cx).trim().to_string();
        if host.is_empty() {
            return None;
        }
        let port = self
            .text(&self.vnc_port, cx)
            .trim()
            .parse::<u16>()
            .unwrap_or(jettyterm_sessions::VNC_PORT);
        Some((self.vnc_via()?, host, port))
    }

    /// What is recorded for the identity the fields name (read when the editor opened, when the tunnel hosts
    /// arrived or after Forget; another via, host or port counts as nothing recorded).
    fn vnc_known(&self, cx: &App) -> crate::vnc_view::TlsKnown {
        use jettyterm_vnc::records::pin_scope;
        match (&self.vnc_tls_known, self.vnc_identity(cx)) {
            (Some(((v, h, p), k)), Some((via, host, port)))
                if pin_scope(v.as_deref()) == pin_scope(via.as_deref())
                    && h.eq_ignore_ascii_case(&host)
                    && *p == port =>
            {
                *k
            }
            _ => Default::default(),
        }
    }

    /// How the session reaches the VNC server (review VNC-TUNNEL-R1 B1). A tunnel whose session no longer exists
    /// is compared with no host: only a loopback target counts as on the SSH server.
    fn vnc_path(&self, cx: &App) -> jettyterm_vnc::policy::Path {
        let target = self.text(&self.host, cx);
        let via_host = self.tunnel_via.as_ref().map(|_| {
            self.via_session()
                .map_or("", |h| jettyterm_vnc::records::via_host(&h.via))
        });
        jettyterm_vnc::policy::path_for(via_host, &target)
    }

    /// Why Require TLS is on whatever the tick says (VNC-UI-R4 B2, review VNC-TUNNEL-R1 B1): PROD, unless the
    /// tunnel ends on the VNC server's own machine, or the identity used TLS or has a trusted certificate. Shown
    /// ticked and locked; the session's own tick is kept as it was.
    fn require_tls_lock(&self, cx: &App) -> Option<&'static str> {
        use jettyterm_vnc::policy::{Path, prod_needs_tls};
        let path = self.vnc_path(cx);
        if prod_needs_tls(self.editor_prod() || self.saved_prod, path) {
            return Some(if path == Path::Direct {
                "always on for PROD on a direct connection"
            } else {
                "always on for PROD unless the host is 127.0.0.1, ::1 or localhost on the SSH server"
            });
        }
        let k = self.vnc_known(cx);
        if k.unreadable {
            Some("on: JettyTerm can't read its TLS record or trusted certificates (see below)")
        } else if k.tls {
            Some(
                "on: this host and port used TLS before (Forget TLS record\u{2026} to change that)",
            )
        } else if k.pinned {
            Some(
                "on: a certificate is trusted for this host and port (Forget TLS record\u{2026} to change that)",
            )
        } else {
            None
        }
    }

    fn tls_forget_shown(&self, cx: &App) -> bool {
        self.kind == Kind::Vnc
            && !self.editor_prod()
            && !self.saved_prod
            && self.vnc_known(cx).any()
    }

    /// "Forget TLS record…": the first press arms it (no default), the second removes the record and the pin.
    fn forget_tls(&mut self, cx: &mut Context<Self>) {
        if !self.tls_forget_armed {
            self.tls_forget_armed = true;
            self.tls_note = None;
            cx.notify();
            return;
        }
        self.tls_forget_armed = false;
        let Some((via, host, port)) = self.vnc_identity(cx) else {
            return;
        };
        if self.editor_prod() || self.saved_prod {
            return;
        }
        self.tls_note = Some(
            match crate::vnc_view::forget_tls(via.as_deref(), &host, port) {
                Ok(()) => (
                    match &via {
                        None => format!(
                            "Forgotten: {host}:{port} will be treated as never seen (a connection without TLS asks \
                         first)."
                        ),
                        Some(v) => format!(
                            "Forgotten: {host}:{port} through {v} will be treated as never seen (other tunnels to \
                         it keep theirs)."
                        ),
                    },
                    false,
                ),
                Err(e) => (format!("Couldn't forget: {e}"), true),
            },
        );
        let k = crate::vnc_view::tls_known(via.as_deref(), &host, port);
        self.vnc_tls_known = Some(((via, host, port), k));
        cx.notify();
    }

    fn entity(&self, f: Field) -> Option<&Entity<TextInput>> {
        Some(match f {
            Field::Host => &self.host,
            Field::User => &self.user,
            Field::Port => &self.port,
            Field::TelnetPort => &self.telnet_port,
            Field::RdpPort => &self.rdp_port,
            Field::VncPort => &self.vnc_port,
            Field::Workdir => &self.workdir,
            Field::SerialPort => &self.serial_port,
            Field::Baud => &self.baud,
            Field::ViaQuery => &self.via_query,
            // Secret fields are not text inputs: see `secret_entity`.
            Field::KeyPass | Field::AuthPassword | Field::PwSecret | Field::PwAgain => return None,
            Field::Name => &self.name,
            Field::TagSearch => &self.tag_search,
            Field::Key => &self.key,
            Field::RemoteCmd => &self.remote_cmd,
            Field::Keepalive => &self.keepalive,
            Field::Jump => &self.jump,
            Field::Timeout => &self.timeout,
            Field::ProxyCmd => &self.proxy_cmd,
            Field::ProxyHost => &self.proxy_host,
            Field::ProxyPort => &self.proxy_port,
            Field::ProxyUser => &self.proxy_user,
            Field::BreakMs => &self.break_ms,
        })
    }

    /// Secret fields always use wiped buffers.
    fn secret_entity(&self, f: Field) -> Option<&Entity<SecureInput>> {
        match f {
            Field::KeyPass => return Some(&self.key_pass),
            Field::AuthPassword => return Some(&self.auth_password),
            _ => {}
        }
        let p = self.pw_change.as_ref()?;
        match f {
            Field::PwSecret => Some(&p.secret),
            Field::PwAgain => Some(&p.again),
            _ => None,
        }
    }

    /// The focus handle of a stop: a text field's own, or one the editor keeps for the control.
    fn stop_handle(&self, stop: Stop, cx: &App) -> Option<FocusHandle> {
        match stop {
            Stop::Field(f) => self
                .entity(f)
                .map(|e| e.read(cx).focus_handle(cx))
                .or_else(|| self.secret_entity(f).map(|e| e.read(cx).focus_handle(cx))),
            _ => Some(
                self.handles
                    .borrow_mut()
                    .entry(stop)
                    .or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone(),
            ),
        }
    }

    /// Makes `e` the control of `stop`: its focus handle, the standard ring (DES-007 §5), and its painted bounds
    /// recorded so Tab can scroll it into view.
    fn stop<E>(&self, stop: Stop, e: E, cx: &App) -> E
    where
        E: InteractiveElement + Styled + ParentElement,
    {
        self.rendered.borrow_mut().push(stop);
        let bounds = self.stop_bounds.clone();
        let e = match self.stop_handle(stop, cx) {
            Some(h) => e.track_focus(&h),
            None => e,
        };
        e.focus_visible(|s| s.shadow(theme::focus_ring()))
            .relative()
            .child(
                gpui::canvas(
                    move |b, _, _| {
                        bounds.borrow_mut().insert(stop, b);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }

    /// A text field, recorded as drawn (its stop is reachable with Tab).
    fn input(&self, f: Field) -> gpui::AnyElement {
        let e = match (self.entity(f), self.secret_entity(f)) {
            (Some(e), _) => e.clone().into_any_element(),
            (None, Some(e)) => e.clone().into_any_element(),
            (None, None) => return div().into_any_element(),
        };
        self.rendered.borrow_mut().push(Stop::Field(f));
        e
    }

    fn refresh_placeholders(&self, cx: &mut Context<Self>) {
        for field in [
            Field::Host,
            Field::TagSearch,
            Field::User,
            Field::Port,
            Field::Name,
            Field::Key,
            Field::RemoteCmd,
            Field::Keepalive,
            Field::AuthPassword,
            Field::KeyPass,
        ] {
            let placeholder = if field == Field::User && self.kind == Kind::Ssh {
                i18n_text(cx, "session-ssh-username-required", "Enter a username")
            } else {
                editor_placeholder(cx, field)
            };
            if let Some(input) = self.secret_entity(field) {
                input.update(cx, |input, cx| {
                    if input.set_placeholder(placeholder) {
                        cx.notify();
                    }
                });
            } else if let Some(input) = self.entity(field) {
                input.update(cx, |input, cx| {
                    if input.set_placeholder(&placeholder) {
                        cx.notify();
                    }
                });
            }
        }
    }

    /// Tab / Shift+Tab (S14.01): the next stop of [`tab_order`] that the last frame drew, wrapping within the sheet,
    /// then scrolled into view.
    fn move_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.login_help = false;
        if self.login_open {
            self.toggle_login(window, cx);
        }
        let order: Vec<Stop> = {
            let drawn = self.rendered.borrow();
            tab_order(&self.shape(cx))
                .into_iter()
                .filter(|s| drawn.contains(s))
                .collect()
        };
        let at = order.iter().position(|s| {
            self.stop_handle(*s, cx)
                .is_some_and(|h| h.is_focused(window))
        });
        let Some(next) = step(order.len(), at, forward).map(|i| order[i]) else {
            return;
        };
        self.tags_open = matches!(
            next,
            Stop::Group(Group::TagPicker | Group::Tags) | Stop::Field(Field::TagSearch)
        );
        let focus = if next == Stop::Group(Group::TagPicker) {
            Stop::Field(Field::TagSearch)
        } else {
            next
        };
        if let Some(h) = self.stop_handle(focus, cx) {
            window.focus(&h, cx);
        }
        self.reveal(next, cx);
    }

    /// Scrolls the body so `stop` is fully visible (Tab into a control below the fold or under the footer). Controls
    /// keep their bounds from the last frame, which is where they still are.
    fn reveal(&mut self, stop: Stop, cx: &mut Context<Self>) {
        // The header's Close and the footer sit outside the scrolling body.
        if matches!(
            stop,
            Stop::Button(
                Button::Close | Button::CopyCmd | Button::Cancel | Button::Save | Button::Connect
            )
        ) {
            return;
        }
        let bounds = match stop {
            Stop::Field(f) => match self.entity(f) {
                Some(e) => e.read(cx).painted_bounds(),
                None => self
                    .secret_entity(f)
                    .and_then(|e| e.read(cx).painted_bounds()),
            },
            _ => self.stop_bounds.borrow().get(&stop).copied(),
        };
        let Some(field) = bounds else {
            return;
        };
        let view = self.body_scroll.bounds();
        let offset = self.body_scroll.offset();
        let max = self.body_scroll.max_offset().y;
        let y = reveal_offset(
            f32::from(offset.y),
            f32::from(max),
            (f32::from(view.top()), f32::from(view.bottom())),
            (f32::from(field.top()), f32::from(field.bottom())),
        );
        if y != f32::from(offset.y) {
            self.body_scroll.set_offset(gpui::point(offset.x, px(y)));
            cx.notify();
        }
    }

    /// Field label (DES-007 §5.6): 12/500 secondary; "required" spelled out instead of an asterisk.
    fn label(text: &str, cx: &App) -> gpui::Div {
        let (name, required) = match text.strip_suffix(" *") {
            Some(n) => (n, true),
            None => (text, false),
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(size::UI_SECONDARY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(color::TEXT_SECONDARY))
            .child(editor_label(cx, name))
            .when(required, |d| {
                d.child(
                    div()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(editor_label(cx, "required")),
                )
            })
    }

    fn field(&self, label: &'static str, f: Field, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .min_w_0()
            .child(Self::label(label, cx))
            .child(self.input(f))
    }

    /// A labelled row on a settings page: label column 150 px, control, optional dim hint.
    fn row(
        label: &'static str,
        control: impl IntoElement,
        hint: Option<&'static str>,
        cx: &App,
    ) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(32.0))
            .child(
                div()
                    .w(px(150.0))
                    .flex_none()
                    .text_size(px(size::UI_TEXT))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(editor_label(cx, label)),
            )
            // DES-007 §5.9: the hint sits under its control, not in a far-right third column.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .py_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(control)
                    .when_some(hint, |d, h| {
                        d.child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(editor_label(cx, h)),
                        )
                    }),
            )
    }

    fn checkbox(
        &self,
        check: Check,
        on: bool,
        text: &'static str,
        warn: Option<&'static str>,
        toggle: impl Fn(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // DES-007 §5.7: a Tab stop with the standard ring; on = accent fill + white check, off = inset + 3:1 border.
        self.stop(check.into(), div().id(check.id()), cx)
            .flex()
            .items_center()
            .gap_2()
            .h(px(28.0))
            .px_1()
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                toggle(this);
                this.copied = false;
                cx.notify();
            }))
            .child(
                div()
                    .size(px(16.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_SM))
                    .when(!on, |d| {
                        d.bg(c(color::APP))
                            .border_1()
                            .border_color(c(color::CONTROL_BORDER))
                    })
                    .when(on, |d| {
                        d.bg(c(color::ACCENT_FILL))
                            .child(icon("check", 12.0, color::ON_ACCENT))
                    }),
            )
            .child(
                div()
                    .text_size(px(size::UI_TEXT))
                    .text_color(c(color::TEXT))
                    .child(editor_label(cx, text)),
            )
            .when_some(warn.filter(|_| on), |d, w| {
                d.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .child(w),
                )
            })
            .into_any_element()
    }

    /// `compact` (a small window, [`editor_fit`]): only the selected type keeps its name; the others are icons with
    /// the name as a tooltip, so all seven stay on screen.
    fn type_tile(
        &self,
        kind: Kind,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> (gpui::Stateful<gpui::Div>, bool, Pick) {
        let (id, label) = match kind {
            Kind::Ssh => ("kind-ssh", "SSH"),
            Kind::Local => ("kind-local", crate::platform::local_label()),
            Kind::Serial => ("kind-serial", "Serial"),
            Kind::Telnet => ("kind-telnet", "Telnet"),
            Kind::Mosh => ("kind-mosh", "Mosh"),
            Kind::Rdp => ("kind-rdp", "RDP"),
            Kind::Vnc => ("kind-vnc", "VNC"),
        };
        let key = match kind {
            Kind::Ssh => "session-type-ssh",
            Kind::Local => "session-type-local",
            Kind::Serial => "session-type-serial",
            Kind::Telnet => "session-type-telnet",
            Kind::Mosh => "session-type-mosh",
            Kind::Rdp => "session-type-rdp",
            Kind::Vnc => "session-type-vnc",
        };
        let text = i18n_text(cx, key, label);
        let icon_name = crate::workspace::kind_icon(kind);
        let on = self.kind == kind;
        let named = on || !compact;
        // DES-007 §5.9: one segmented control (icon + name) instead of seven outlined two-line tiles.
        let tile = div()
            .id(id)
            .when(named, |d| d.flex_1().min_w_0())
            .when(!named, |d| {
                d.flex_none()
                    .tooltip(crate::files_panel::tip(text.clone(), &[]))
            })
            .h(px(28.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .text_size(px(size::UI_SECONDARY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(if on {
                color::TEXT
            } else {
                color::TEXT_SECONDARY
            }))
            .when(on, |d| {
                d.bg(c(color::RAISED))
                    .border_1()
                    .border_color(c(color::BORDER))
                    .shadow(theme::elevation(1))
            })
            .when(!on, |d| d.hover(|s| s.text_color(c(color::TEXT))))
            .child(icon(
                icon_name,
                14.0,
                if on {
                    color::ACCENT
                } else {
                    color::TEXT_TERTIARY
                },
            ))
            .when(named, |d| {
                d.child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(text),
                )
            });
        (tile, on, pick(move |this, _, cx| this.set_kind(kind, cx)))
    }

    /// Switches the session type and the settings page that goes with it.
    fn set_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.login_help = false;
        if self.kind == kind {
            return;
        }
        self.login_open = false;
        self.key_pass.update(cx, |input, cx| input.clear(cx));
        if kind != Kind::Ssh && self.uses_named_key() {
            self.credential = None;
        }
        self.kind = kind;
        self.error = None;
        let pages = pages_for(kind);
        if !pages.iter().any(|(page, _)| Some(*page) == self.page) {
            self.page = pages.first().map(|(page, _)| *page);
        }
        match kind {
            Kind::Local => self.scan_shells(cx),
            Kind::Serial => self.scan_ports(cx),
            _ => {}
        }
    }

    /// A click on a type tile goes on to that type's connection field (the arrow keys stay on the type row).
    fn focus_first_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        let f = match self.kind {
            Kind::Local => &self.workdir,
            Kind::Serial => &self.serial_port,
            Kind::Ssh | Kind::Telnet | Kind::Rdp | Kind::Vnc | Kind::Mosh => &self.host,
        };
        window.focus(&f.focus_handle(cx), cx);
    }

    fn page_tab(
        &self,
        page: Page,
        text: &'static str,
        cx: &mut Context<Self>,
    ) -> (gpui::Stateful<gpui::Div>, bool, Pick) {
        let key = match page {
            Page::Advanced => "session-tab-advanced",
            Page::Network => "session-tab-network",
            Page::Serial => "session-tab-serial",
        };
        let text = i18n_text(cx, key, text);
        let on = self.page == Some(page);
        let tab = div()
            .id(text.clone())
            .h(px(32.0))
            .px_3()
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(px(size::UI_TEXT))
            .text_color(c(if on {
                color::TEXT
            } else {
                color::TEXT_SECONDARY
            }))
            .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
            .border_b_2()
            .border_color(c(if on { color::ACCENT } else { color::SURFACE }))
            .hover(|s| s.text_color(c(color::TEXT)))
            .child(text);
        (tab, on, pick(move |this, _, _| this.page = Some(page)))
    }

    fn drop_field(&self, field: Field, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id(if field == Field::Key {
                "key-drop"
            } else {
                "script-drop"
            })
            .drag_over::<gpui::ExternalPaths>(|d, _, _, _| {
                d.border_1().border_color(c(color::ACCENT))
            })
            .on_drop(
                cx.listener(move |this, paths: &gpui::ExternalPaths, _, cx| {
                    this.receive_file(field, paths.paths(), cx)
                }),
            )
            .child(self.input(field))
    }

    fn receive_file(&mut self, field: Field, paths: &[std::path::PathBuf], cx: &mut Context<Self>) {
        let [path] = paths else {
            self.error = Some(i18n_text(cx, "session-drop-one", "Drop exactly one file."));
            cx.notify();
            return;
        };
        if field == Field::Key {
            if let Some(value) = path
                .to_str()
                .filter(|v| v.len() <= 1024 && !v.chars().any(char::is_control) && path.is_file())
            {
                self.key_pass.update(cx, |p, cx| p.clear(cx));
                self.key.update(cx, |v, cx| v.set_text(value, cx));
                self.error = None;
            } else {
                self.error = Some(i18n_text(
                    cx,
                    "session-bad-path",
                    "Choose a valid key file.",
                ));
            }
            cx.notify();
            return;
        }
        let path = path.clone();
        let old = self.text(&self.remote_cmd, cx);
        let task = cx.background_executor().spawn(async move {
            let bytes = jettyterm_ssh::keys::read_small_file(&path, 1024).ok()?;
            script_command(std::str::from_utf8(&bytes).ok()?)
        });
        cx.spawn(async move |this, cx| {
            let cmd = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.text(&this.remote_cmd, cx) != old {
                    return;
                }
                if let Some(cmd) = cmd {
                    this.remote_cmd.update(cx, |v, cx| v.set_text(&cmd, cx));
                    this.error = None;
                } else {
                    this.error = Some(i18n_text(
                        cx,
                        "session-bad-script",
                        "Drop a UTF-8 shell script. File and command must each fit in 1024 bytes.",
                    ));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn store_key(&mut self, cx: &mut Context<Self>) {
        if self.importing_key || self.pw_busy.is_some() {
            return;
        }
        let file = self.text(&self.key, cx);
        if file.trim().is_empty() || self.key_pass.read(cx).is_empty() {
            self.error = Some(i18n_text(
                cx,
                "session-key-required",
                "Choose an encrypted private key and enter its passphrase.",
            ));
            cx.notify();
            return;
        }
        let path = connect::expand_home(file.trim());
        let label = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let username = match self.ssh_username(cx) {
            Ok(user) => Some(user),
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        let pass = self.key_pass.update(cx, |p, cx| {
            p.take_with(cx, |s| jettyterm_vault::Secret::from_slice(s.as_bytes()))
        });
        let name = label.clone();
        self.importing_key = true;
        self.error = None;
        let rx = crate::vault_io::spawn(move || {
            crate::credentials_view::store_session_key(path, name, username, pass)
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            let _ = this.update(cx, |this, cx| {
                this.importing_key = false;
                match result {
                    Ok(Ok(id)) => {
                        this.credentials.push((id.clone(), label));
                        if this.kind == Kind::Ssh
                            && this.ssh_auth_mode == SshAuthMode::Key
                            && this.text(&this.key, cx) == file
                        {
                            this.ssh_auth_mode = SshAuthMode::Vault;
                            this.credential = Some(id);
                            this.engine = Engine::Builtin;
                            this.key.update(cx, |v, cx| v.set_text("", cx));
                            this.confirm = None;
                            this.login_open = false;
                        }
                        this.error = None;
                        cx.emit(EditorEvent::CredentialsChanged);
                    }
                    _ => {
                        this.error = Some(i18n_text(
                            cx,
                            "session-store-failed",
                            "Could not store key. Check the key, passphrase and credential store.",
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn pick_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use key".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let shown = match (crate::platform::home_dir(), path.to_str()) {
                (Some(h), Some(p)) => match p.strip_prefix(&*h.to_string_lossy()) {
                    Some(rest) => format!("~{rest}"),
                    None => p.to_string(),
                },
                _ => path.to_string_lossy().into_owned(),
            };
            let _ = this.update(cx, |this, cx| {
                this.key_pass.update(cx, |p, cx| p.clear(cx));
                this.key.update(cx, |k, cx| k.set_text(&shown, cx))
            });
        })
        .detach();
    }

    fn page_body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let body = div().flex().flex_col().gap_1().pt_3();
        match self.page {
            Some(Page::Advanced) => body
                .when(self.kind == Kind::Mosh, |d| d.child(Self::row(
                    "Private key",
                    div().flex().gap_2()
                        .child(div().flex_1().min_w_0().child(self.drop_field(Field::Key, cx)))
                        .child(self.stop(Button::PickKey.into(), Workspace::button_kind(
                            "pick-key", "key", i18n_text(cx, "session-choose", "Choose…"),
                            crate::workspace::ButtonKind::Secondary,
                        ), cx).on_click(cx.listener(|this, _, window, cx| this.pick_key(window, cx)))),
                    None, cx,
                )))
                .when(self.kind == Kind::Mosh, |d| {
                    d.child(
                        div()
                            .pl(px(162.0))
                            .pt_1()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(i18n_text(cx, "session-mosh-description", "Mosh signs in with ssh (keys, agent, or a password typed in the tab), then switches to UDP 60000–61000. The host needs mosh-server; jump hosts aren't supported.")),
                    )
                })
                .child(Self::row("Remote command", self.drop_field(Field::RemoteCmd,cx), None, cx))
                .child(Self::row("Keepalive (s)", div().w(px(96.0)).child(self.input(Field::Keepalive)), Some("sends a probe when idle"), cx))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_x_6()
                        .pl(px(162.0))
                        .child(self.checkbox(Check::Compress, self.compression, "Compression", None, |t| t.compression = !t.compression, cx))
                        .child(self.checkbox(Check::X11, self.x11, "X11 forwarding", None, |t| t.x11 = !t.x11, cx))
                        .child(self.checkbox(
                            Check::Agent,
                            self.agent,
                            "Agent forwarding",
                            Some("the remote host can use your keys while connected"),
                            |t| t.agent = !t.agent,
                            cx,
                        )),
                )
                .when(self.x11, |d| {
                    d.child(
                        div()
                            .pl(px(162.0))
                            .flex()
                            .flex_col()
                            .child(self.checkbox(
                                Check::X11Trusted,
                                self.x11_trusted,
                                "Trusted X11",
                                Some("remote X programs get full access to your display: other windows, keystrokes, screen"),
                                |t| t.x11_trusted = !t.x11_trusted,
                                cx,
                            ))
                            .child(
                                div()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(i18n_text(cx, "session-x11-hint", X11_HINT)),
                            ),
                    )
                })
                .child(
                    div()
                        .pl(px(162.0))
                        .pt_2()
                        .flex()
                        .flex_col()
                        .child(self.checkbox(
                            Check::Engine,
                            self.engine == Engine::Builtin,
                            "Use JettyTerm's SSH engine (instead of system ssh)",
                            None,
                            |t| {
                                if t.uses_named_key(){return;}
                                t.engine = match t.engine {
                                    Engine::Builtin => Engine::System,
                                    Engine::System => Engine::Builtin,
                                }
                            },
                            cx,
                        ))
                        .child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(engine_hint_text(cx, self.engine)),
                        ),
                )
                .into_any_element(),
            Some(Page::Network) => body
                .child(Self::row("Jump hosts", self.input(Field::Jump), Some("ProxyJump, in order"), cx))
                .child(Self::row("Connect timeout (s)", div().w(px(96.0)).child(self.input(Field::Timeout)), None, cx))
                .child(self.proxy_group(cx))
                .into_any_element(),
            Some(Page::Serial) => {
                let mut presets = Vec::new();
                for (i, p) in jettyterm_serial::PRESETS.iter().enumerate() {
                    let settings = p.settings;
                    let on = crate::backends::line_settings(&SerialOptions {
                        baud: self.base.serial.baud,
                        data_bits: self.data_bits,
                        parity: self.parity,
                        stop_bits: self.stop_bits,
                        flow: self.flow,
                        ..SerialOptions::default()
                    }) == settings
                        && self.text(&self.baud, cx).trim().is_empty();
                    presets.push((
                        Self::chip(
                            SharedString::from(format!("preset-{i}")),
                            format!("{} · {}", p.name, settings.summary()),
                            on,
                            cx,
                        ),
                        on,
                        pick(move |this, _, cx| {
                            let o = crate::backends::from_line_settings(String::new(), &settings);
                            this.base.serial.baud = o.baud;
                            this.data_bits = o.data_bits;
                            this.parity = o.parity;
                            this.stop_bits = o.stop_bits;
                            this.flow = o.flow;
                            this.baud.update(cx, |b, cx| b.set_text("", cx));
                            this.error = None;
                        }),
                    ));
                }
                let presets =
                    self.choices(Group::Presets, div().flex().flex_wrap().gap_2(), presets, cx);
                body.child(Self::row("Presets", presets, None, cx))
                    .child(Self::row(
                        "BREAK length (ms)",
                        div().w(px(96.0)).child(self.input(Field::BreakMs)),
                        Some("Send BREAK in the tab; 250 ms default"),
                        cx,
                    ))
                    .child(
                        div()
                            .pl(px(162.0))
                            .pt_1()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(if cfg!(target_os = "linux") {
                                "Vendor values follow each vendor's console documentation. On Linux, serial devices need the dialout group (uucp on Arch)."
                            } else {
                                "Vendor values follow each vendor's console documentation."
                            }),
                    )
                    .into_any_element()
            }
            None => body.into_any_element(),
        }
    }

    fn tag_matches(&self, cx: &App) -> Vec<(String, bool)> {
        let text = self.tag_search.read(cx).text();
        let query = text.trim();
        let lower = query.to_lowercase();
        let mut results = Vec::new();
        let mut exact = None;
        for name in &self.tag_options {
            if same_env(name, query) {
                exact = Some((name.clone(), false));
            } else if name.to_lowercase().contains(&lower)
                || crate::workspace::env_label(name)
                    .to_lowercase()
                    .contains(&lower)
            {
                results.push((name.clone(), false));
            }
        }
        if let Some(first) = exact.or_else(|| {
            jettyterm_sessions::env_labels::check_name(query)
                .ok()
                .map(|n| (n, true))
        }) {
            results.insert(0, first);
        }
        results
    }

    fn toggle_tag(&mut self, name: String, cx: &mut Context<Self>) {
        if self.tags.iter().any(|t| same_env(t, &name)) {
            self.tags.clear();
        } else {
            if !self.tag_options.iter().any(|t| same_env(t, &name)) {
                self.tag_options.push(name.clone());
            }
            self.tags.clear();
            self.tags.push(name);
        }
        self.confirm = None;
        self.tag_search
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }

    fn toggle_tags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.login_open = false;
        self.login_help = false;
        self.tags_open = !self.tags_open;
        if self.tags_open {
            let placeholder = editor_placeholder(cx, Field::TagSearch);
            self.tag_search.update(cx, |input, cx| {
                input.set_placeholder(&placeholder);
                input.set_text("", cx);
            });
            window.focus(&self.tag_search.focus_handle(cx), cx);
        } else if let Some(handle) = self.stop_handle(Group::TagPicker.into(), cx) {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn tag_chips(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let options = self.tag_matches(cx);
        let focused = self
            .stop_handle(Group::Tags.into(), cx)
            .is_some_and(|h| h.is_focused(window));
        let envs = div().flex().flex_col().gap(px(2.));
        let mut items = Vec::new();
        for (i, (name, create)) in options.into_iter().enumerate() {
            let on = self.tags.iter().any(|t| same_env(t, &name));
            let col = crate::workspace::env_style(Some(&name)).map(|(col, _)| col);
            let text_col = match col {
                Some(color::PROD) => color::PROD_TEXT,
                Some(cl) => cl,
                None => color::TEXT,
            };
            let label = if create {
                format!(
                    "＋ {} “{}”",
                    i18n_text(cx, "session-tag-create", "Create"),
                    name
                )
            } else {
                crate::workspace::env_label(&name)
            };
            let row = div()
                .id(("env-chip", i))
                .h(px(28.))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .text_size(px(size::UI_SECONDARY))
                .font_weight(FontWeight::MEDIUM)
                .when(on || self.tag_cursor == i, |d| d.bg(c(color::SELECTED)))
                .hover(|d| d.bg(c(color::HOVER)))
                .text_color(c(if on { text_col } else { color::TEXT }))
                .when(focused && self.tag_cursor == i, |d| {
                    d.shadow(theme::focus_ring())
                })
                .child(icon(
                    if on { "check" } else { "tag" },
                    14.,
                    color::TEXT_SECONDARY,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(label),
                );
            items.push((
                row,
                self.tag_cursor == i,
                pick(move |this, window, cx| {
                    this.toggle_tag(name.clone(), cx);
                    this.tags_open = false;
                    if let Some(handle) = this.stop_handle(Group::TagPicker.into(), cx) {
                        window.focus(&handle, cx);
                    }
                    cx.notify();
                }),
            ));
        }
        self.choices(Group::Tags, envs, items, cx)
    }

    /// The chosen credential's index row (no keychain access): id, label, a password (not a key passphrase), held by a
    /// password manager.
    fn chosen_credential(&self) -> Option<(String, String, bool, bool)> {
        let id = self.credential.clone()?;
        let store = crate::credentials_view::open_store().ok()?;
        let row = store.get(&id)?;
        Some((
            id,
            row.label.clone(),
            row.kind == jettyterm_vault::Kind::Password,
            row.provider.is_some(),
        ))
    }

    fn open_password_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let change = PasswordChange::new(cx);
        window.focus(&change.secret.focus_handle(cx), cx);
        self.pw_change = Some(change);
        self.pw_forget_armed = false;
        self.pw_notice = None;
        cx.notify();
    }

    /// Closes the Change password fields and wipes what was typed.
    fn close_password_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.pw_change.take() {
            p.clear(cx);
            // Back to Change password (it shows again), else the sign-in choice: never to the sheet itself, where
            // the next Tab would start over at the top (S14.01).
            let back: Stop = if self.shape(cx).pw_listed {
                Button::PwChange.into()
            } else {
                Group::SignIn.into()
            };
            if let Some(h) = self.stop_handle(back, cx) {
                window.focus(&h, cx);
            }
        }
        cx.notify();
    }

    /// Saves the typed password as the chosen credential's new secret, on the vault thread (BUG-019). The fields are
    /// wiped at once, whatever happens. A secret marked rejected may be sent again afterwards.
    fn save_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pw_busy.is_some() {
            return;
        }
        let Some(p) = &self.pw_change else { return };
        // "Type it again" is compared inside the fields; the value leaves only as the vault's zeroizing secret.
        let secret = match p.take(cx) {
            Ok(s) => s,
            Err(why) => {
                self.pw_notice = Some((why.into(), true));
                window.focus(&p.secret.focus_handle(cx), cx);
                cx.notify();
                return;
            }
        };
        let Some((id, label, _, external)) = self.chosen_credential() else {
            self.pw_notice = Some(("This credential no longer exists.".into(), true));
            cx.notify();
            return;
        };
        if external {
            self.pw_notice = Some((
                "This password lives in a password manager: change it there.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        let store = crate::credentials_view::store_name();
        self.run_password_job(
            format!("Saving the new password of \u{201c}{label}\u{201d} in the {store}\u{2026}"),
            move || crate::password_change::rotate_blocking(&id, &secret),
            move |this, r, window, cx| match r {
                Ok(()) => {
                    this.close_password_change(window, cx);
                    this.pw_notice =
                        Some((crate::password_change::saved_text(&label, store), false));
                }
                Err(e) => this.pw_notice = Some((crate::password_change::not_saved_text(&e), true)),
            },
            window,
            cx,
        );
    }

    /// "Forget password": the first press arms it, the second deletes the credential from the OS store (on the vault
    /// thread) and clears it from this session (Save the session to keep that).
    fn forget_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pw_busy.is_some() {
            return;
        }
        if !self.pw_forget_armed {
            self.pw_forget_armed = true;
            self.pw_notice = None;
            cx.notify();
            return;
        }
        self.pw_forget_armed = false;
        let Some((id, label, _, _)) = self.chosen_credential() else {
            self.pw_notice = Some(("This credential no longer exists.".into(), true));
            cx.notify();
            return;
        };
        let store = crate::credentials_view::store_name();
        let job_id = id.clone();
        self.run_password_job(
            format!("Removing \u{201c}{label}\u{201d} from the {store}\u{2026}"),
            move || {
                let _one_at_a_time = crate::vault_io::write_lock();
                let mut s = crate::credentials_view::open_store()?;
                let gone = s.delete(&job_id).map_err(|e| e.to_string());
                crate::vault_io::forget_details(&job_id);
                gone.map(|_| ())
            },
            move |this, r, window, cx| match r {
                Ok(()) => {
                    this.close_password_change(window, cx);
                    this.credentials.retain(|(i, _)| *i != id);
                    if this.credential.as_deref() == Some(id.as_str()) {
                        this.credential = None;
                    }
                    this.pw_notice = Some((
                        format!(
                            "Forgot \u{201c}{label}\u{201d}: it was removed from the {store}, for every session that used it. Save this session to keep it without a stored password."
                        ),
                        false,
                    ));
                }
                Err(e) => {
                    this.pw_notice = Some((format!("Not forgotten: {e}."), true))
                }
            },
            window,
            cx,
        );
    }

    /// Runs a Change / Forget job on the vault thread; says after [`crate::vault_io::STORE_TIMEOUT`] that the store
    /// hasn't answered and keeps waiting; `done` runs on the UI thread.
    fn run_password_job(
        &mut self,
        busy: String,
        job: impl FnOnce() -> Result<(), String> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<(), String>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pw_busy = Some(busy);
        self.pw_notice = None;
        self._pw_task = Some(crate::password_change::run_job(
            window,
            cx,
            job,
            |v: &mut Self, cx| {
                v.pw_busy = Some(crate::vault_io::slow_text(
                    crate::credentials_view::store_name(),
                ));
                cx.notify();
            },
            move |v, result, window, cx| {
                v.pw_busy = None;
                v._pw_task = None;
                done(v, result, window, cx);
                cx.emit(EditorEvent::CredentialsChanged);
                cx.notify();
            },
        ));
        cx.notify();
    }

    /// Change password / Forget password for the chosen stored credential (GitHub Discussion #87), and their state.
    fn password_actions(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.uses_named_key() {
            return None;
        }
        let id = self.credential.as_ref()?;
        if !self.credentials.iter().any(|(i, _)| i == id) && self.pw_notice.is_none() {
            return None;
        }
        let what = "password";
        let busy = self.pw_busy.is_some();
        let mut col = div().flex().flex_col().gap(px(6.0));
        if self.credentials.iter().any(|(i, _)| i == id) {
            let mut row = div().flex().flex_wrap().items_center().gap_2();
            if self.pw_change.is_none() {
                row = row.child(
                    self.stop(
                        Button::PwChange.into(),
                        Workspace::button("pw-change", "refresh", "Change password\u{2026}", false),
                        cx,
                    )
                    .h(px(26.0))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_password_change(window, cx)),
                    ),
                );
            }
            row = row.child(
                self.stop(
                    Button::PwForget.into(),
                    Workspace::button(
                        "pw-forget",
                        "close",
                        if self.pw_forget_armed {
                            "Forget it everywhere? Click again"
                        } else {
                            "Forget password"
                        },
                        false,
                    ),
                    cx,
                )
                .h(px(26.0))
                .when(self.pw_forget_armed, |d| d.text_color(c(color::ERROR)))
                .on_click(cx.listener(|this, _, window, cx| this.forget_password(window, cx))),
            );
            col = col.child(row);
            if self.pw_forget_armed {
                col = col.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .child(format!(
                            "This removes the stored {what} from the {} for every session that uses it; they ask for it again.",
                            crate::credentials_view::store_name()
                        )),
                );
            }
        }
        if self.pw_change.is_some() {
            col =
                col.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(200.0)).child(self.input(Field::PwSecret)))
                        .child(div().w(px(200.0)).child(self.input(Field::PwAgain)))
                        .child(
                            self.stop(
                                Button::PwSave.into(),
                                Workspace::button(
                                    "pw-save",
                                    "lock",
                                    if busy {
                                        "Saving\u{2026}"
                                    } else {
                                        "Save new password"
                                    },
                                    true,
                                ),
                                cx,
                            )
                            .h(px(26.0))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_password(window, cx)),
                            ),
                        )
                        .child(
                            self.stop(
                                Button::PwCancel.into(),
                                Workspace::button("pw-cancel", "close", "Cancel", false),
                                cx,
                            )
                            .h(px(26.0))
                            .on_click(cx.listener(
                                |this, _, window, cx| this.close_password_change(window, cx),
                            )),
                        ),
                );
        }
        if let Some(b) = &self.pw_busy {
            col = col.child(
                div()
                    .id("pw-busy")
                    .role(gpui::Role::Status)
                    .aria_label(b.clone())
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(b.clone()),
            );
        } else if let Some((n, failed)) = &self.pw_notice {
            col = col.child(
                div()
                    .id("pw-notice")
                    .role(if *failed {
                        gpui::Role::Alert
                    } else {
                        gpui::Role::Status
                    })
                    .aria_label(n.clone())
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if *failed { color::WARN } else { color::OK }))
                    .child(n.clone()),
            );
        }
        Some(col.into_any_element())
    }

    fn toggle_login_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.login_open = false;
        self.login_help = !self.login_help;
        if let Some(h) = self.stop_handle(Button::LoginHelp.into(), cx) {
            window.focus(&h, cx);
        }
        cx.notify();
    }

    fn login_help_text(&self, cx: &App) -> String {
        if self.uses_named_key() {
            i18n_text(
                cx,
                "session-key-binding-hint",
                "The built-in SSH engine uses only this key. The private key file in Advanced SSH is ignored.",
            )
        } else if self.kind == Kind::Rdp {
            i18n_text(
                cx,
                "session-login-rdp",
                "In an RDP tab, the password is sent during Network Level Authentication after certificate verification. The system client asks for the password separately.",
            )
        } else if self.kind != Kind::Ssh {
            i18n_text(cx, "session-login-plain", TELNET_SAVED_HINT)
        } else if self.credentials.is_empty() {
            editor_label(
                cx,
                "Add named logins in Shell > Credentials. Secrets stay in the system store.",
            )
        } else if self.engine == Engine::Builtin {
            i18n_text(
                cx,
                "session-login-builtin",
                "Built-in SSH uses the username from the selected credential. It sends the password once at the destination’s password prompt. Jump hosts use their own saved credentials. Without a credential, you can choose “Remember this password” when signing in.",
            )
        } else if cfg!(unix) {
            i18n_text(
                cx,
                "session-login-openssh",
                "System OpenSSH uses the username from the selected credential. With OpenSSH 8.4 or later, if the host key is already in known_hosts, the saved password is sent once at this host’s SSH password prompt. You can also choose “Remember this password” there. Jump host and keyboard-interactive prompts stay in the terminal and their answers are never saved.",
            )
        } else {
            i18n_text(
                cx,
                "session-login-windows",
                "Windows OpenSSH uses the username from the selected credential. Enter the password in the terminal. To use saved passwords, enable the built-in SSH engine under Advanced SSH.",
            )
        }
    }

    fn toggle_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tags_open = false;
        self.login_help = false;
        self.login_open = !self.login_open;
        if self.login_open {
            let placeholder = i18n_text(cx, "session-login-search", "Search login methods…");
            self.login_query.update(cx, |input, cx| {
                input.set_placeholder(&placeholder);
                input.set_text("", cx);
            });
            window.focus(&self.login_query.focus_handle(cx), cx);
        } else if let Some(handle) = self.stop_handle(Group::SignIn.into(), cx) {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn select_auth(&mut self, mode: SshAuthMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.ssh_auth_mode != mode {
            self.close_password_change(window, cx);
            self.pw_forget_armed = false;
            self.pw_notice = None;
            self.ssh_auth_mode = mode;
            self.credential = None;
            self.auth_password.update(cx, |secret, cx| secret.clear(cx));
            self.key_pass.update(cx, |secret, cx| secret.clear(cx));
            self.error = None;
            self.confirm = None;
        }
        self.login_open = false;
        self.login_help = false;
        self.tags_open = false;
        if let Some(handle) = self.stop_handle(Group::AuthMethod.into(), cx) {
            window.focus(&handle, cx);
        }
    }

    fn ssh_auth_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let cards = [
            (
                SshAuthMode::Password,
                "lock",
                "session-auth-password",
                "Password",
                "session-auth-password-hint",
                "Enter a password",
            ),
            (
                SshAuthMode::Key,
                "key",
                "session-auth-key",
                "Key",
                "session-auth-key-hint",
                "Use a private key or agent",
            ),
            (
                SshAuthMode::Vault,
                "folder",
                "session-auth-credential",
                "Credentials",
                "session-auth-credential-hint",
                "Use a saved login",
            ),
        ]
        .into_iter()
        .map(|(mode, glyph, id, title, hint_id, hint)| {
            let on = self.ssh_auth_mode == mode;
            let card = div()
                .id(id)
                .role(gpui::Role::Button)
                .flex_1()
                .min_w_0()
                .h(px(58.))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(8.))
                .border_1()
                .cursor_pointer()
                .border_color(c(if on { color::ACCENT } else { color::BORDER }))
                .when(on, |d| d.bg(c(color::SELECTED)))
                .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
                .child(
                    div()
                        .size(px(28.))
                        .flex_none()
                        .rounded(px(size::R_MD))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(c(if on { color::SELECTED } else { color::HOVER }))
                        .child(icon(
                            glyph,
                            15.,
                            if on {
                                color::ACCENT
                            } else {
                                color::TEXT_SECONDARY
                            },
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .text_color(c(if on { color::ACCENT } else { color::TEXT }))
                                .child(i18n_text(cx, id, title)),
                        )
                        .child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_SECONDARY))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(i18n_text(cx, hint_id, hint)),
                        ),
                );
            (
                card,
                on,
                pick(move |this, window, cx| this.select_auth(mode, window, cx)),
            )
        })
        .collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Self::label("Authentication", cx))
            .child(self.choices(Group::AuthMethod, div().flex().gap_2().w_full(), cards, cx))
            .when(self.ssh_auth_mode == SshAuthMode::Vault, |d| {
                d.child(self.credential_picker(cx))
            })
            .when(self.ssh_auth_mode != SshAuthMode::Vault, |d| {
                d.child(Self::row("Username", self.input(Field::User), None, cx))
            })
            .when(self.ssh_auth_mode == SshAuthMode::Key, |d| {
                d.child(Self::row(
                    "Private key",
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.drop_field(Field::Key, cx)),
                        )
                        .child(
                            self.stop(
                                Button::PickKey.into(),
                                Workspace::button_kind(
                                    "pick-key",
                                    "key",
                                    i18n_text(cx, "session-choose", "Choose…"),
                                    crate::workspace::ButtonKind::Secondary,
                                ),
                                cx,
                            )
                            .h(px(28.0))
                            .on_click(cx.listener(|this, _, window, cx| this.pick_key(window, cx))),
                        ),
                    None,
                    cx,
                ))
            })
            .when(
                self.ssh_auth_mode == SshAuthMode::Password && self.credential.is_none(),
                |d| {
                    d.child(Self::row(
                        "Password",
                        self.input(Field::AuthPassword),
                        None,
                        cx,
                    ))
                },
            )
            .when(self.ssh_auth_mode == SshAuthMode::Key, |d| {
                d.child(Self::row(
                    "Key passphrase",
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(self.input(Field::KeyPass)))
                        .child(
                            self.stop(
                                Button::StoreKey.into(),
                                Workspace::button_kind(
                                    "store-session-key",
                                    "key",
                                    i18n_text(cx, "session-store-key", "Store in Credentials"),
                                    crate::workspace::ButtonKind::Secondary,
                                ),
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.store_key(cx))),
                        ),
                    None,
                    cx,
                ))
            })
    }

    /// "Sign in with": a named credential from the Credentials tab, or the existing protocol default.
    fn credential_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        const HEIGHT: f32 = 28.;
        const GAP: f32 = 2.;
        const STEP: f32 = HEIGHT + GAP;
        const LIMIT: usize = 5;
        let ssh = self.kind == Kind::Ssh;
        let rdp = self.kind == Kind::Rdp;
        let mut options = Vec::new();
        if !ssh {
            let default = editor_label(
                cx,
                if rdp {
                    "Type the password"
                } else {
                    "None (type it)"
                },
            );
            options.push((
                None,
                default,
                i18n_text(cx, "session-login-default", "Default"),
            ));
        }
        let key_hint = editor_label(cx, "Private key");
        let saved_hint = i18n_text(cx, "session-login-saved", "Saved credential");
        for (id, label) in &self.credentials {
            let key = jettyterm_vault::is_ssh_key_id(id);
            if key && !ssh {
                continue;
            }
            let hint = if key { &key_hint } else { &saved_hint };
            let detail = if self.login_open {
                crate::vault_io::cached(id)
                    .and_then(|c| c.username)
                    .filter(|u| !u.is_empty())
                    .unwrap_or_else(|| hint.clone())
            } else {
                String::new()
            };
            options.push((Some(id.clone()), label.clone(), detail));
        }
        let at = options.iter().position(|(id, _, _)| id == &self.credential);
        let selected = at
            .map(|i| options[i].1.clone())
            .or_else(|| self.credential.clone())
            .unwrap_or_else(|| {
                if ssh {
                    i18n_text(cx, "session-auth-choose-credential", "Choose a credential")
                } else {
                    String::new()
                }
            });
        if self.login_open {
            let q = self.login_query.read(cx).text();
            if !q.trim().is_empty() {
                let mut ranked: Vec<_> = options
                    .into_iter()
                    .filter_map(|option| {
                        let (id, label, detail) = &option;
                        let kind = if id.as_deref().is_some_and(jettyterm_vault::is_ssh_key_id) {
                            "SSH"
                        } else {
                            ""
                        };
                        crate::palette::fuzzy_score(&q, &format!("{label} {detail} {kind}"))
                            .map(|score| (score, option))
                    })
                    .collect();
                ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
                options = ranked.into_iter().map(|(_, option)| option).collect();
            }
        }
        let picks: Rc<[Pick]> = options
            .iter()
            .map(|(id, _, _)| {
                let id = id.clone();
                pick(move |this, window, cx| {
                    this.login_open = false;
                    if this.credential != id {
                        this.close_password_change(window, cx);
                        this.pw_forget_armed = false;
                        this.pw_notice = None;
                    }
                    this.credential = id.clone();
                    if this.credential.is_some() {
                        this.ssh_auth_mode = SshAuthMode::Vault;
                    }
                    if ssh {
                        this.error = None;
                        this.auth_password.update(cx, |secret, cx| secret.clear(cx));
                        this.key_pass.update(cx, |secret, cx| secret.clear(cx));
                    }
                    if this.uses_named_key() {
                        this.engine = Engine::Builtin;
                    }
                    this.confirm = None;
                    if let Some(h) = this.stop_handle(Group::SignIn.into(), cx) {
                        window.focus(&h, cx);
                    }
                    cx.notify();
                })
            })
            .collect();
        let shortcuts = picks.clone();
        let header = div()
            .id("login-toggle")
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .px_2()
            .h(px(30.))
            .rounded(px(size::R_MD))
            .border_1()
            .border_color(c(color::CONTROL_BORDER))
            .bg(c(crate::text_input::field_fill(theme::theme())))
            .hover(|s| s.bg(c(color::HOVER)))
            .when(ssh && self.credential.is_none(), |d| {
                d.pl(px(crate::text_input::PLACEHOLDER_LEFT))
                    .text_color(c(color::TEXT_TERTIARY))
                    .font_weight(FontWeight::NORMAL)
            })
            .when(!ssh || self.credential.is_some(), |d| {
                d.child(icon("key", 14., color::TEXT_SECONDARY))
            })
            .cursor_pointer()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_ellipsis()
                    .overflow_hidden()
                    .text_size(px(size::UI_TEXT))
                    .child(selected),
            )
            .child(icon("chevron-down", 12., color::TEXT_SECONDARY))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_login(window, cx)))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let key = &ev.keystroke;
                if key.modifiers.modified() {
                    return;
                }
                if matches!(key.key.as_str(), "enter" | "space") {
                    this.toggle_login(window, cx);
                } else if let Some(i) = arrow_target(key.key.as_str(), at, shortcuts.len()) {
                    shortcuts[i](this, window, cx);
                } else {
                    return;
                }
                cx.stop_propagation();
            }));
        let header = self.stop(Group::SignIn.into(), header, cx);
        let mut row = div().relative().child(header);
        if self.login_open {
            let mut list = div()
                .id("login-options")
                .role(gpui::Role::Menu)
                .gap(px(GAP))
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .track_scroll(&self.login_scroll)
                .max_h(px(STEP * LIMIT as f32 - GAP));
            if options.is_empty() {
                list = list.child(
                    div()
                        .p_2()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(i18n_text(
                            cx,
                            "session-login-empty",
                            "No matching login methods",
                        )),
                );
            }
            for (i, (id, label, detail)) in options.into_iter().enumerate() {
                let on = id == self.credential;
                let choose = picks[i].clone();
                list = list.child(
                    div()
                        .id(("login-option", i))
                        .role(gpui::Role::MenuItem)
                        .h(px(HEIGHT))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .cursor_pointer()
                        .rounded(px(size::R_SM))
                        .when(i == self.login_cursor, |d| d.bg(c(color::SELECTED)))
                        .hover(|d| d.bg(c(color::HOVER)))
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(color::TEXT))
                        .child(icon(
                            if on { "check" } else { "key" },
                            14.,
                            color::TEXT_SECONDARY,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(label),
                        )
                        .child(
                            div()
                                .max_w(gpui::relative(0.48))
                                .overflow_hidden()
                                .text_ellipsis()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(detail),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| choose(this, window, cx))),
                );
            }
            let popup = div()
                .id("login-popup")
                .absolute()
                .top(px(34.))
                .left(px(0.))
                .right(px(0.))
                .occlude()
                .p_2()
                .flex()
                .flex_col()
                .gap_2()
                .rounded(px(size::R_MD))
                .border_1()
                .border_color(c(color::BORDER))
                .bg(c(color::RAISED))
                .shadow(theme::elevation(2))
                .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    if !this
                        .stop_bounds
                        .borrow()
                        .get(&Group::SignIn.into())
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        this.login_open = false;
                        cx.notify();
                    }
                }))
                .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    if ev.keystroke.modifiers.modified() {
                        return;
                    }
                    if key == "enter" {
                        if let Some(choose) = picks.get(this.login_cursor) {
                            choose(this, window, cx);
                        }
                    } else if matches!(key, "down" | "up" | "home" | "end") {
                        if let Some(i) = arrow_target(key, Some(this.login_cursor), picks.len()) {
                            this.login_cursor = i;
                            let top = -f32::from(this.login_scroll.offset().y);
                            let y = top
                                .clamp(i.saturating_sub(LIMIT - 1) as f32 * STEP, i as f32 * STEP);
                            this.login_scroll.set_offset(gpui::point(px(0.), px(-y)));
                            cx.notify();
                        }
                    } else {
                        return;
                    }
                    cx.stop_propagation();
                }))
                .child(self.login_query.clone())
                .child(list);
            row = row.child(gpui::deferred(popup).priority(10));
        }
        let missing = self
            .credential
            .as_ref()
            .is_some_and(|id| !self.credentials.iter().any(|(i, _)| i == id));
        let mut label = div()
            .relative()
            .flex()
            .items_center()
            .gap_1()
            .child(Self::label("Sign in with", cx))
            .child(
                self.stop(Button::LoginHelp.into(), div().id("login-help"), cx)
                    .role(gpui::Role::Button)
                    .size(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|d| d.bg(c(color::HOVER)))
                    .child(icon(
                        "info",
                        14.,
                        if self.login_help {
                            color::ACCENT
                        } else {
                            color::TEXT_SECONDARY
                        },
                    ))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_login_help(window, cx)))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                            && !event.keystroke.modifiers.modified()
                        {
                            this.toggle_login_help(window, cx);
                            cx.stop_propagation();
                        }
                    })),
            );
        if self.login_help {
            let bubble = div()
                .id("login-help-bubble")
                .absolute()
                .top(px(22.))
                .left(px(0.))
                .right(px(0.))
                .occlude()
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(color::BORDER))
                .rounded(px(size::R_MD))
                .shadow(theme::elevation(2))
                .p_3()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .child(self.login_help_text(cx))
                .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    if !this
                        .stop_bounds
                        .borrow()
                        .get(&Button::LoginHelp.into())
                        .is_some_and(|b| b.contains(&event.position))
                    {
                        this.login_help = false;
                        cx.notify();
                    }
                }));
            label = label.child(gpui::deferred(bubble).priority(10));
        }
        div().flex().flex_col().gap(px(4.)).child(label).child(row)
            .when(missing,|d|d.child(div().text_size(px(size::UI_SECONDARY)).text_color(c(color::WARN))
                .child(i18n_text(cx,"session-login-missing","This credential no longer exists. Choose another login method."))))
            .children(self.password_actions(cx))
            .when(cfg!(windows) && ssh && self.credential.is_some() && !missing && self.engine == Engine::System, |d| {
                d.child(
                    self.stop(Button::EngineHint.into(), div().id("engine-hint"), cx)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page = Some(Page::Advanced);
                            cx.notify();
                        }))
                        .child(i18n_text(cx,"session-login-windows-action","On Windows, enable the built-in SSH engine under Advanced SSH to use saved passwords.")),
                )
            })
    }

    /// "Proxy" (SSH-010): None / SOCKS5 / HTTP / Command, then the fields that apply. In front of the first hop.
    fn proxy_group(&self, cx: &mut Context<Self>) -> gpui::Div {
        let hint = |text: &'static str, warn: bool| {
            div()
                .pl(px(162.0))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if warn {
                    color::WARN
                } else {
                    color::TEXT_TERTIARY
                }))
                .child(text)
        };
        let mode = div().pl(px(162.0)).pt_2().child(self.chip_group(
            Group::ProxyMode,
            "Proxy",
            &[
                (ProxyMode::None, "None"),
                (ProxyMode::Socks5, "SOCKS5"),
                (ProxyMode::Http, "HTTP CONNECT"),
                (ProxyMode::Command, "Command"),
            ],
            self.proxy_mode,
            |t, m| t.proxy_mode = m,
            cx,
        ));
        let mut g = div().flex().flex_col().gap_1().child(mode);
        match self.proxy_mode {
            ProxyMode::None => {}
            ProxyMode::Command => {
                g = g
                    .child(Self::row("Proxy command", self.input(Field::ProxyCmd), Some("program and arguments; quote words with spaces; %h %p %r = host, port, user"), cx))
                    .child(hint(
                        if self.engine == Engine::Builtin {
                            "Run directly, never through a shell: each word reaches the program as written. It is stopped when the session closes."
                        } else {
                            "System ssh hands it to JettyTerm's helper, which starts it directly: your shell never sees the words. Jump hosts need the built-in engine."
                        },
                        false,
                    ));
            }
            ProxyMode::Socks5 | ProxyMode::Http => {
                g = g
                    .child(Self::row(
                        "Proxy host",
                        self.input(Field::ProxyHost),
                        None,
                        cx,
                    ))
                    .child(Self::row(
                        "Proxy port",
                        div().w(px(96.0)).child(self.input(Field::ProxyPort)),
                        Some(if self.proxy_mode == ProxyMode::Socks5 {
                            "empty = 1080"
                        } else {
                            "empty = 3128"
                        }),
                        cx,
                    ))
                    .child(Self::row(
                        "Proxy user",
                        self.input(Field::ProxyUser),
                        None,
                        cx,
                    ));
                if self.engine == Engine::Builtin {
                    g = g.child(
                        div()
                            .pl(px(162.0))
                            .pt_1()
                            .child(self.proxy_credential_picker(cx)),
                    );
                    g = g.child(hint(
                        "Proxy sign-in isn't encrypted: the credential must list the proxy host exactly and be marked \"May be sent unencrypted\" in Credentials. Never used for PROD sessions.",
                        false,
                    ));
                } else {
                    g = g.child(hint(
                        "Proxy sign-in (user and password) needs the built-in SSH engine: turn it on in Advanced SSH.",
                        !self.text(&self.proxy_user, cx).trim().is_empty() || self.proxy_credential.is_some(),
                    ));
                }
                g = g.child(hint(
                    if self.proxy_mode == ProxyMode::Socks5 {
                        "Host names are resolved by the proxy (no local DNS lookup). With jump hosts (built-in engine only), the proxy carries the first one."
                    } else {
                        "With jump hosts (built-in engine only), the proxy carries the first one."
                    },
                    false,
                ));
            }
        }
        g
    }

    /// The proxy password: none, or a named credential (its secret is read only while connecting).
    fn proxy_credential_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let choices = std::iter::once((None, "No password".to_string())).chain(
            self.credentials
                .iter()
                .filter(|(id, _)| !jettyterm_vault::is_ssh_key_id(id))
                .take(12)
                .map(|(id, label)| (Some(id.clone()), label.clone())),
        );
        let mut items = Vec::new();
        for (i, (id, label)) in choices.enumerate() {
            let on = self.proxy_credential == id;
            items.push((
                Self::chip(SharedString::from(format!("proxy-cred-{i}")), label, on, cx),
                on,
                pick(move |this, _, _| {
                    this.proxy_credential = id.clone();
                    this.error = None;
                    this.confirm = None;
                }),
            ));
        }
        let row = self.choices(
            Group::ProxyCred,
            div().flex().flex_wrap().gap_2(),
            items,
            cx,
        );
        let missing = self
            .proxy_credential
            .as_ref()
            .is_some_and(|id| !self.credentials.iter().any(|(i, _)| i == id));
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label("Proxy password", cx))
            .child(row)
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if missing { color::WARN } else { color::TEXT_TERTIARY }))
                    .child(if missing {
                        "This proxy credential no longer exists. Pick another."
                    } else {
                        "Sent only to the proxy, never to an SSH server, and not encrypted. The credential's host list must include the proxy host; its login is used when Proxy user is empty."
                    }),
            )
    }

    /// A small toggle chip (serial line settings, ports, presets).
    fn chip(
        id: SharedString,
        label: String,
        on: bool,
        _cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h(px(24.0))
            .px_2()
            .flex()
            .items_center()
            .flex_none()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .bg(c(if on { color::SELECTED } else { color::HOVER }))
            .hover(|s| s.bg(c(color::HOVER)))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(label)
    }

    /// One chip per value; picking it sets the field.
    fn value_chips<T: Copy + PartialEq + 'static>(
        &self,
        group: Group,
        values: &[(T, &'static str)],
        current: T,
        set: fn(&mut Self, T),
        cx: &mut Context<Self>,
    ) -> Vec<(gpui::Stateful<gpui::Div>, bool, Pick)> {
        values
            .iter()
            .enumerate()
            .map(|(i, &(v, text))| {
                (
                    Self::chip(
                        SharedString::from(format!("{}-{i}", group.id())),
                        text.to_string(),
                        v == current,
                        cx,
                    ),
                    v == current,
                    pick(move |this, _, _| {
                        set(this, v);
                        this.error = None;
                        this.confirm = None;
                    }),
                )
            })
            .collect()
    }

    /// A segmented control or chip group as ONE Tab stop (S14.01, the WAI-ARIA radio-group pattern): Tab enters and
    /// leaves it, the arrow keys (and Home / End) pick inside it, a click picks the chip under the pointer. The chips
    /// themselves are not Tab stops, so Tab never walks through a group chip by chip.
    fn choices(
        &self,
        group: Group,
        row: gpui::Div,
        items: Vec<(gpui::Stateful<gpui::Div>, bool, Pick)>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let at = items.iter().position(|(_, on, _)| *on);
        let picks: Rc<[Pick]> = items.iter().map(|(_, _, p)| p.clone()).collect();
        let mut row = self
            .stop(group.into(), row.id(group.id()), cx)
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                let Some(own) = this.stop_handle(group.into(), cx) else {
                    return;
                };
                // Only the group itself: a field inside it (the tunnel search) keeps its own keys.
                if !own.is_focused(window) || k.modifiers.modified() {
                    return;
                }
                if group == Group::Tags && matches!(k.key.as_str(), "enter" | "space") {
                    if let Some(pick) = picks.get(this.tag_cursor) {
                        pick(this, window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                let Some(i) = arrow_target(k.key.as_str(), at, picks.len()) else {
                    return;
                };
                if group == Group::Tags {
                    this.tag_cursor = i;
                } else {
                    picks[i](this, window, cx);
                }
                window.focus(&own, cx);
                cx.notify();
                cx.stop_propagation();
            }));
        for (chip, _, pick) in items {
            row = row.child(chip.on_click(cx.listener(move |this, _, window, cx| {
                pick(this, window, cx);
                if group == Group::Kind {
                    this.focus_first_field(window, cx);
                }
                cx.notify();
            })));
        }
        row
    }

    /// A labelled group of chips, one per value, that sets a field when picked. One Tab stop.
    fn chip_group<T: Copy + PartialEq + 'static>(
        &self,
        group: Group,
        label: &'static str,
        values: &[(T, &'static str)],
        current: T,
        set: fn(&mut Self, T),
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let items = self.value_chips(group, values, current, set, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(label, cx))
            .child(self.choices(group, div().flex().gap_1(), items, cx))
    }

    fn serial_basic(&self, cx: &mut Context<Self>) -> gpui::Div {
        let current = self.text(&self.serial_port, cx);
        let mut found = Vec::new();
        let status: Option<(String, u32)> = match &self.ports {
            None => Some(("Looking for serial ports…".into(), color::TEXT_TERTIARY)),
            Some(Err(e)) => Some((format!("Couldn't list ports: {e}"), color::WARN)),
            Some(Ok(ports)) if ports.is_empty() => Some((
                "No serial ports found. Plug in the console cable, then Refresh.".into(),
                color::TEXT_TERTIARY,
            )),
            Some(Ok(ports)) => {
                for (i, p) in ports.iter().take(16).enumerate() {
                    let path = p.path.clone();
                    let short = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_string();
                    let on = current.trim() == path;
                    found.push((
                        Self::chip(
                            SharedString::from(format!("port-{i}")),
                            format!("{short} · {}", p.friendly()),
                            on,
                            cx,
                        ),
                        on,
                        pick(move |this, _, cx| {
                            this.serial_port.update(cx, |t, cx| t.set_text(&path, cx));
                            this.error = None;
                        }),
                    ));
                }
                None
            }
        };
        let found = (!found.is_empty()).then(|| {
            self.choices(
                Group::SerialPorts,
                div().flex().flex_wrap().gap_1(),
                found,
                cx,
            )
        });
        let custom = !self.text(&self.baud, cx).trim().is_empty();
        let mut bauds = Vec::new();
        for b in jettyterm_serial::BAUD_PRESETS {
            let on = !custom && self.base.serial.baud == b;
            bauds.push((
                Self::chip(
                    SharedString::from(format!("baud-{b}")),
                    b.to_string(),
                    on,
                    cx,
                ),
                on,
                pick(move |this, _, cx| {
                    this.base.serial.baud = b;
                    this.baud.update(cx, |t, cx| t.set_text("", cx));
                    this.error = None;
                }),
            ));
        }
        // The presets are one stop; the custom speed field after them is the next.
        let bauds = div()
            .flex()
            .gap_1()
            .items_center()
            .child(self.choices(Group::Baud, div().flex().gap_1().items_center(), bauds, cx))
            .child(div().w(px(84.0)).child(self.input(Field::Baud)));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_end()
                    .child(div().flex_1().min_w_0().child(self.field(
                        "Serial port *",
                        Field::SerialPort,
                        cx,
                    )))
                    .child(
                        self.stop(
                            Button::PortsRefresh.into(),
                            Workspace::button("ports-refresh", "refresh", "Refresh", false),
                            cx,
                        )
                        .h(px(28.0))
                        .on_click(cx.listener(|this, _, _, cx| this.scan_ports(cx))),
                    ),
            )
            .children(found)
            .children(status.map(|(t, col)| {
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(col))
                    .child(t)
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(Self::label("Speed (baud)", cx))
                    .child(bauds),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_5()
                    .gap_y_2()
                    .child(self.chip_group(
                        Group::DataBits,
                        "Data bits",
                        &[(5u8, "5"), (6, "6"), (7, "7"), (8, "8")],
                        self.data_bits,
                        |t, v| t.data_bits = v,
                        cx,
                    ))
                    .child(self.chip_group(
                        Group::Parity,
                        "Parity",
                        &[
                            (Parity::None, "None"),
                            (Parity::Odd, "Odd"),
                            (Parity::Even, "Even"),
                        ],
                        self.parity,
                        |t, v| t.parity = v,
                        cx,
                    ))
                    .child(self.chip_group(
                        Group::StopBits,
                        "Stop bits",
                        &[(1u8, "1"), (2, "2")],
                        self.stop_bits,
                        |t, v| t.stop_bits = v,
                        cx,
                    ))
                    .child(self.chip_group(
                        Group::Flow,
                        "Flow control",
                        &[
                            (Flow::None, "None"),
                            (Flow::RtsCts, "RTS/CTS"),
                            (Flow::XonXoff, "XON/XOFF"),
                        ],
                        self.flow,
                        |t, v| t.flow = v,
                        cx,
                    )),
            )
    }

    /// RDP / VNC basic settings: host, user (RDP), port, display options and the optional SSH tunnel (SESS-111).
    fn desktop_basic(&self, cx: &mut Context<Self>) -> gpui::Div {
        let rdp = self.kind == Kind::Rdp;
        let mut fields = div()
            .flex()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.field("Remote host *", Field::Host, cx)),
            );
        if rdp {
            fields = fields.child(div().w(px(180.0)).flex_none().child(self.field(
                "Username",
                Field::User,
                cx,
            )));
        }
        fields = fields.child(div().w(px(76.0)).flex_none().child(self.field(
            "Port",
            if rdp { Field::RdpPort } else { Field::VncPort },
            cx,
        )));

        let chip = |id: Option<String>, label: String, on: bool, cx: &mut Context<Self>| {
            (
                Self::chip(
                    SharedString::from(format!("via-{}", id.as_deref().unwrap_or("-"))),
                    label,
                    on,
                    cx,
                ),
                on,
                pick(move |this, _, _| {
                    this.tunnel_via = id.clone();
                    this.error = None;
                    this.confirm = None;
                }),
            )
        };
        let mut items = vec![chip(None, "Direct".into(), self.tunnel_via.is_none(), cx)];
        let mut search = None;
        match self
            .tunnel_via
            .as_deref()
            .and_then(|id| self.tunnel_hosts.iter().find(|h| h.id == id))
        {
            Some(h) => {
                items.push(chip(
                    Some(h.id.clone()),
                    format!("via {}", h.name),
                    true,
                    cx,
                ));
            }
            None => {
                // Search instead of one chip per host: scales to thousands of sessions, never preselects. The field
                // comes first (S14.01): type, then Tab to the matches and pick one with the arrow keys.
                let q = self.via_query.read(cx).text();
                search = Some(div().w(px(260.0)).child(self.input(Field::ViaQuery)));
                if !q.trim().is_empty() {
                    let mut ranked: Vec<(i32, &TunnelHost)> = self
                        .tunnel_hosts
                        .iter()
                        .filter_map(|h| crate::palette::fuzzy_score(&q, &h.name).map(|s| (s, h)))
                        .collect();
                    ranked.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
                    for (_, h) in ranked.into_iter().take(5) {
                        items.push(chip(
                            Some(h.id.clone()),
                            format!("via {}", h.name),
                            false,
                            cx,
                        ));
                    }
                }
            }
        }
        let vias = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .children(search)
            .child(self.choices(
                Group::Via,
                div().flex().flex_wrap().items_center().gap_1(),
                items,
                cx,
            ));
        let missing = self
            .tunnel_via
            .as_ref()
            .is_some_and(|id| !self.tunnel_hosts.iter().any(|h| h.id == *id));
        let via_hint = if missing {
            "This session's tunnel host no longer exists. Pick another or Direct."
        } else if self.tunnel_hosts.is_empty() {
            "Save an SSH session first to tunnel through it."
        } else {
            "Through SSH: a local forward to this host's port, then the client connects to 127.0.0.1. Keys or agent only."
        };

        let mut checks = div().flex().flex_wrap().gap_x_6();
        if rdp {
            checks = checks
                .child(self.checkbox(
                    Check::Fullscreen,
                    self.fullscreen,
                    "Full screen",
                    None,
                    |t| t.fullscreen = !t.fullscreen,
                    cx,
                ))
                .child(self.checkbox(
                    Check::Tofu,
                    self.cert_tofu,
                    "FreeRDP: trust the certificate on first use",
                    Some("only the first certificate is trusted"),
                    |t| t.cert_tofu = !t.cert_tofu,
                    cx,
                ));
        }
        // PROTO-003/004: where this session opens. "As in Settings" follows Settings > RDP client or VNC client.
        let open_in = {
            let chip = |key: &'static str,
                        label: &'static str,
                        value: Option<bool>,
                        cx: &mut Context<Self>| {
                let on = self.embed == value;
                (
                    Self::chip(SharedString::from(key), label.to_string(), on, cx),
                    on,
                    pick(move |this, _, _| this.embed = value),
                )
            };
            let items = vec![
                chip("embed-auto", "As in Settings", None, cx),
                chip("embed-tab", "JettyTerm tab (built-in)", Some(true), cx),
                chip("embed-system", "System app", Some(false), cx),
            ];
            let open = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(Self::label("Open in", cx))
                .child(self.choices(Group::OpenIn, div().flex().flex_wrap().gap_1(), items, cx));
            if rdp {
                open.child(self.checkbox(
                    Check::RequireNla,
                    self.require_nla,
                    jettyterm_rdp::REQUIRE_NLA_SETTING,
                    Some("servers without NLA (xrdp, for example) are refused; off, JettyTerm asks once per host before TLS without NLA"),
                    |t| t.require_nla = !t.require_nla,
                    cx,
                ))
                .child(self.checkbox(
                    Check::LegacyGraphics,
                    self.legacy_graphics,
                    jettyterm_rdp::LEGACY_GRAPHICS_SETTING,
                    Some("uses less memory and CPU in the RDP engine but more network traffic (on xrdp: 4-6x less memory, a third less CPU, 1.5x the bytes for scrolling text); GNOME Remote Desktop has no other graphics and refuses the connection"),
                    |t| t.legacy_graphics = !t.legacy_graphics,
                    cx,
                ))
            } else {
                self.vnc_security(open, cx)
            }
        };
        let client = match (crate::remote_desktop::Os::current(), rdp) {
            (crate::remote_desktop::Os::Mac, true) => {
                "Opens in a JettyTerm tab unless \u{201c}Open in\u{201d} or Settings > RDP client says the system app: Microsoft's Windows App (or FreeRDP from Homebrew), which asks for the password itself. With no such app installed, the tab opens."
            }
            (crate::remote_desktop::Os::Mac, false) => {
                "Opens in Screen Sharing unless \u{201c}Open in\u{201d} or Settings > VNC client says the JettyTerm tab. Screen Sharing asks for the password; JettyTerm never stores or passes one."
            }
            (crate::remote_desktop::Os::Windows, true) => {
                "Opens in a JettyTerm tab unless \u{201c}Open in\u{201d} or Settings > RDP client says the system app: Remote Desktop Connection (mstsc), which asks for the password itself."
            }
            (crate::remote_desktop::Os::Windows, false) => {
                "Opens in TigerVNC, RealVNC, TightVNC or UltraVNC if installed, unless \u{201c}Open in\u{201d} or Settings > VNC client says the JettyTerm tab. The viewer asks for the password."
            }
            (crate::remote_desktop::Os::Linux, true) => {
                "Opens in a JettyTerm tab unless \u{201c}Open in\u{201d} or Settings > RDP client says the system app: Remmina or FreeRDP, which asks for the password itself. With neither installed, the tab opens."
            }
            (crate::remote_desktop::Os::Linux, false) => {
                "Opens in vncviewer (TigerVNC) or Remmina if installed, unless \u{201c}Open in\u{201d} or Settings > VNC client says the JettyTerm tab. The viewer asks for the password."
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(fields)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(Self::label("Connect", cx))
                    .child(vias)
                    .child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(if missing {
                                color::WARN
                            } else {
                                color::TEXT_TERTIARY
                            }))
                            .child(via_hint),
                    ),
            )
            .when(rdp, |d| d.child(checks))
            .child(open_in)
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(client),
            )
            // VAULT_R1 §5: no embedded VNC yet, and the system viewer takes a password only through its URL or
            // command line (visible to other processes), so no "Remember this password" is offered for VNC.
            .when(!rdp, |d| {
                d.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(vnc_remember_note()),
                )
            })
    }

    /// VNC in a tab: Require TLS (ticked and locked when PROD or a record decides it) and "Forget TLS record…".
    fn vnc_security(&self, mut col: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        if self.embed == Some(true) && !self.vnc_tab_possible {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::WARN))
                    .child(if jettyterm_vnc::engine_path().is_some() {
                        "Opens in the system VNC app until Settings > Remote desktop > VNC client is set to Built-in tab (experimental)."
                    } else {
                        "Opens in the system VNC app: the built-in VNC tab is not included in this build."
                    }),
            );
        } else if self.embed != Some(false) && !self.vnc_tab_possible && self.tunnel_via.is_none() {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child("Require TLS applies in the JettyTerm tab only; the system VNC app decides its own encryption."),
            );
        }
        if self.vnc_security_shown() {
            let lock = self.require_tls_lock(cx);
            col = col.child(self.checkbox(
                Check::RequireTls,
                self.require_tls || lock.is_some(),
                "Require TLS (VeNCrypt with a certificate)",
                lock.or(Some("servers without TLS are refused; off, JettyTerm asks once per host and port before a connection without encryption")),
                move |t| {
                    if lock.is_none() {
                        t.require_tls = !t.require_tls;
                    }
                },
                cx,
            ));
        } else if self.kind == Kind::Vnc && self.tunnel_via.is_some() {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child("Through an SSH tunnel this session opens in the system VNC app: the JettyTerm tab can't use tunnels yet."),
            );
        }
        let k = self.vnc_known(cx);
        if k.unreadable {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::WARN))
                    .child("JettyTerm can't read its VNC TLS record or trusted certificates, so the tab won't connect until the file is repaired or removed."),
            );
        }
        if self.tls_forget_shown(cx) {
            col = col.child(
                self.stop(
                    Button::TlsForget.into(),
                    Workspace::button(
                        "tls-forget",
                        "close",
                        if self.tls_forget_armed {
                            "Forget it? Click again"
                        } else {
                            "Forget TLS record\u{2026}"
                        },
                        false,
                    ),
                    cx,
                )
                .h(px(26.0))
                .when(self.tls_forget_armed, |d| d.text_color(c(color::ERROR)))
                .on_click(cx.listener(|this, _, _, cx| this.forget_tls(cx))),
            );
            if self.tls_forget_armed {
                col = col.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .child("JettyTerm will forget that this host and port used TLS and its trusted certificate: a server that now offers no TLS is no longer stopped as a downgrade. Only do this if the server was really reconfigured."),
                );
            }
        }
        if let Some((t, err)) = &self.tls_note {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if *err {
                        color::ERROR
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .child(t.clone()),
            );
        }
        col
    }

    /// Local shell picker (TERM-111): the platform default, every detected shell, and WSL distributions on Windows.
    fn shell_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let chip = |key: String,
                    label: String,
                    on: bool,
                    shell: Option<String>,
                    wsl: Option<String>,
                    cx: &mut Context<Self>| {
            (
                Self::chip(SharedString::from(key), label, on, cx),
                on,
                pick(move |this, _, _| {
                    this.shell = shell.clone();
                    this.wsl_distro = wsl.clone();
                    this.error = None;
                }),
            )
        };
        let default = format!("Default · {}", crate::platform::local_shell().2);
        let none_chosen = self.shell.is_none() && self.wsl_distro.is_none();
        let mut row = vec![chip(
            "sh-default".into(),
            default,
            none_chosen,
            None,
            None,
            cx,
        )];
        let mut listed = false;
        let status = match &self.shells {
            None => Some("Looking for shells…"),
            Some(found) => {
                for (i, p) in found.iter().take(24).enumerate() {
                    let on = match &p.wsl_distro {
                        Some(d) => self.wsl_distro.as_deref() == Some(d.as_str()),
                        None => {
                            self.wsl_distro.is_none()
                                && self.shell.as_deref() == Some(p.path.as_str())
                        }
                    };
                    listed |= on;
                    let (shell, wsl) = match &p.wsl_distro {
                        Some(d) => (None, Some(d.clone())),
                        None => (Some(p.path.clone()), None),
                    };
                    row.push(chip(format!("sh-{i}"), p.name.clone(), on, shell, wsl, cx));
                }
                None
            }
        };
        // A saved choice that detection didn't find stays visible (and selected), marked as missing.
        let saved_missing = !none_chosen && !listed && self.shells.is_some();
        if saved_missing {
            let label = match (&self.wsl_distro, &self.shell) {
                (Some(d), _) => format!("WSL · {d} (not found)"),
                (None, Some(s)) => format!("{s} (not found)"),
                (None, None) => String::new(),
            };
            row.push(chip(
                "sh-saved".into(),
                label,
                true,
                self.shell.clone(),
                self.wsl_distro.clone(),
                cx,
            ));
        }
        let row = self.choices(Group::Shell, div().flex().flex_wrap().gap_1(), row, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label("Shell", cx))
            .child(row)
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if saved_missing {
                        color::WARN
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    .child(match status {
                        Some(s) => s.to_string(),
                        None if saved_missing => {
                            "The saved shell isn't on this machine; the default shell opens instead.".into()
                        }
                        None if cfg!(windows) => {
                            "WSL distributions open with wsl.exe -d <name>; their start directory is ~ or an absolute Linux path.".into()
                        }
                        None => "Shells from /etc/shells and PATH; they start as login shells.".into(),
                    }),
            )
    }

    fn preview(&self, cx: &App) -> Option<String> {
        match self.build(cx) {
            Ok(e) if e.kind == Kind::Ssh => connect::from_entry(&e)
                .ok()
                .map(|t| connect::display_command(&t)),
            Ok(e) if e.kind == Kind::Mosh => connect::mosh_command(
                &e,
                std::path::Path::new("mosh"),
                "ssh",
                None,
                &[("LANG", Some("C.UTF-8"))],
            )
            .ok()
            .map(|c| connect::display_mosh(&c)),
            _ => None,
        }
    }
}

/// The body's new scroll offset (≤ 0, at least `-max`) that shows the field `(top, bottom)` inside the viewport
/// `(top, bottom)` with an 12 px margin, moving as little as possible. All in window coordinates of the last frame.
fn reveal_offset(offset: f32, max: f32, view: (f32, f32), field: (f32, f32)) -> f32 {
    const MARGIN: f32 = 12.0;
    let y = if field.1 + MARGIN > view.1 {
        offset - (field.1 + MARGIN - view.1)
    } else if field.0 - MARGIN < view.0 {
        offset + (view.0 - (field.0 - MARGIN))
    } else {
        offset
    };
    y.clamp(-max.max(0.0), 0.0)
}

impl Render for SessionEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rendered.get_mut().clear();
        self.refresh_placeholders(cx);
        let fit = editor_fit(f32::from(window.viewport_size().width));
        let title = if self.is_new {
            i18n_text(cx, "session-title-new", "New session")
        } else {
            i18n_text(cx, "session-title-edit", "Edit session · $name")
                .replace("$name", &self.base.name)
        };
        let preview = self.preview(cx);
        let basic = match self.kind {
            Kind::Rdp | Kind::Vnc => self.desktop_basic(cx),
            Kind::Ssh => div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.field("Remote host *", Field::Host, cx)),
                )
                .child(
                    div()
                        .w(px(76.0))
                        .flex_none()
                        .child(self.field("Port", Field::Port, cx)),
                ),
            Kind::Mosh => div()
                .flex()
                .gap_3()
                .child(div().flex_1().min_w_0().child(self.field(
                    "Remote host *",
                    Field::Host,
                    cx,
                )))
                .child(div().w(px(180.0)).flex_none().child(self.field(
                    "Username",
                    Field::User,
                    cx,
                )))
                .child(div().w(px(76.0)).flex_none().child(self.field(
                    "Port",
                    Field::Port,
                    cx,
                ))),
            Kind::Local => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.field("Start directory", Field::Workdir, cx))
                .child(self.shell_picker(cx)),
            Kind::Serial => self.serial_basic(cx),
            Kind::Telnet => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.field("Remote host *", Field::Host, cx)),
                        )
                        .child(
                            div()
                                .w(px(76.0))
                                .flex_none()
                                .child(self.field("Port", Field::TelnetPort, cx)),
                        ),
                )
                .child(
                    // The icon stays with the first line; the text takes the rest of the width and wraps.
                    div()
                        .flex()
                        .items_start()
                        .gap_1()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .child(div().flex_none().pt(px(2.0)).child(icon("lock", 12.0, color::WARN)))
                        .child(div().flex_1().min_w_0().child(
                            "Telnet is unencrypted: everything you type, passwords included, crosses the network in clear text. Use SSH where the device supports it.",
                        )),
                ),
        };
        let picker = match self.kind {
            Kind::Ssh => Some(self.ssh_auth_picker(cx).into_any_element()),
            Kind::Rdp | Kind::Telnet | Kind::Serial => {
                Some(self.credential_picker(cx).into_any_element())
            }
            _ => None,
        };
        let selected_tag = self
            .tags
            .first()
            .map(|name| crate::workspace::env_label(name))
            .unwrap_or_else(|| i18n_text(cx, "session-tag-select", "Select a tag"));
        let header = self.stop(
            Group::TagPicker.into(),
            div()
                .id("tags-toggle")
                .role(gpui::Role::Button)
                .flex()
                .items_center()
                .gap_2()
                .w_full()
                .px_2()
                .h(px(30.))
                .rounded(px(size::R_MD))
                .border_1()
                .border_color(c(color::CONTROL_BORDER))
                .bg(c(crate::text_input::field_fill(theme::theme())))
                .hover(|s| s.bg(c(color::HOVER)))
                .cursor_pointer()
                .when(self.tags.is_empty(), |d| {
                    d.pl(px(crate::text_input::PLACEHOLDER_LEFT))
                        .text_color(c(color::TEXT_TERTIARY))
                        .font_weight(FontWeight::NORMAL)
                })
                .when(!self.tags.is_empty(), |d| {
                    d.child(icon("tag", 14., color::TEXT_SECONDARY))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_ellipsis()
                        .overflow_hidden()
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(if self.tags.is_empty() {
                            color::TEXT_TERTIARY
                        } else {
                            color::TEXT
                        }))
                        .child(selected_tag),
                )
                .child(icon("chevron-down", 12., color::TEXT_SECONDARY))
                .on_click(cx.listener(|this, _, window, cx| this.toggle_tags(window, cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        this.toggle_tags(window, cx);
                        cx.stop_propagation();
                    }
                })),
            cx,
        );
        let mut tags = div()
            .id("tag-picker")
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(Self::label("Tag", cx))
            .child(header);
        if self.tags_open {
            let popup = div()
                .id("tag-options")
                .role(gpui::Role::Menu)
                .absolute()
                .top(px(54.))
                .left(px(0.))
                .right(px(0.))
                .occlude()
                .rounded(px(size::R_MD))
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(color::BORDER))
                .shadow(theme::elevation(2))
                .p_2()
                .gap_2()
                .flex()
                .flex_col()
                .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    if !this
                        .stop_bounds
                        .borrow()
                        .get(&Group::TagPicker.into())
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        this.tags_open = false;
                        this.tag_search
                            .update(cx, |input, cx| input.set_text("", cx));
                        cx.notify();
                    }
                }))
                .child(self.input(Field::TagSearch))
                .child(
                    self.tag_chips(window, cx)
                        .max_h(px(148.))
                        .overflow_y_scroll(),
                )
                .child(
                    div()
                        .pt_1()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(i18n_text(
                            cx,
                            "session-tag-hint",
                            "Choosing a tag replaces the current one. Edit colors in Settings.",
                        )),
                );
            tags = tags.child(gpui::deferred(popup).priority(10));
        }
        let name_row = div()
            .flex()
            .items_start()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.field("Session name", Field::Name, cx)),
            )
            .child(tags);
        let form = div().flex().flex_col().gap_3();
        let basic = if name_first(self.kind) {
            form.child(name_row).child(basic).children(picker)
        } else {
            form.child(basic).children(picker).child(name_row)
        };
        let kind_items = visible_kinds(self.show_more_session_types, self.kind)
            .iter()
            .map(|&k| self.type_tile(k, !fit.type_labels, cx))
            .collect();
        let kind_row = self.choices(
            Group::Kind,
            div()
                .flex_none()
                .mx_5()
                .p(px(2.0))
                .rounded(px(size::R_LG))
                .bg(c(if theme::theme() == theme::Theme::Light {
                    color::HOVER
                } else {
                    color::APP
                }))
                .flex()
                .gap(px(2.0)),
            kind_items,
            cx,
        );
        let tabs = self.page.map(|_| {
            let tab_items = pages_for(self.kind)
                .into_iter()
                .map(|(page, text)| self.page_tab(page, text, cx))
                .collect();
            self.choices(
                Group::Pages,
                div().flex().border_b_1().border_color(c(color::SEPARATOR)),
                tab_items,
                cx,
            )
        });

        let footer_left = match (&self.error, preview) {
            (None, _) if self.confirm.is_some() => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::WARN))
                .child(env_plate("prod", true))
                .child(
                    // Wraps rather than cuts: every change listed must be readable before the second Save.
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(confirm_text(self.confirm.as_deref().unwrap_or_default())),
                ),
            (Some(e), _) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(size::UI_TEXT))
                .text_color(c(color::ERROR))
                .child(e.clone()),
            (None, Some(p)) => {
                let p2 = p.clone();
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(p),
                    )
                    .child(
                        self.stop(Button::CopyCmd.into(), div().id("copy-cmd"), cx)
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_1()
                            .h(px(22.0))
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(p2.clone()));
                                this.copied = true;
                                cx.notify();
                            }))
                            .child(icon("copy", 12.0, color::TEXT_SECONDARY))
                            .child(if self.copied { "Copied" } else { "Copy" }),
                    )
            }
            (None, None) => div().flex_1(),
        };

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::scrim())
            .occlude()
            .child(
                div()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key))
                    // Tab / Shift+Tab outside a text field arrive as the workspace's FocusNextControl /
                    // FocusPrevControl, which would walk the whole window: the sheet takes them and stays inside.
                    .on_action(
                        cx.listener(|this, _: &crate::FocusNextControl, window, cx| {
                            this.move_focus(true, window, cx)
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &crate::FocusPrevControl, window, cx| {
                            this.move_focus(false, window, cx)
                        }),
                    )
                    // DES-007 §5.9 / R2 #4: 680 wide, subtle border; RAISED in dark/HC, SURFACE in light.
                    .w(px(SHEET_W))
                    .max_w(gpui::relative(SHEET_MAX))
                    .max_h(gpui::relative(SHEET_MAX))
                    .bg(c(if theme::theme() == theme::Theme::Light {
                        color::SURFACE
                    } else {
                        color::RAISED
                    }))
                    .border_1()
                    .border_color(c(color::BORDER))
                    .rounded(px(size::R_XL))
                    .shadow(theme::elevation(3))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .font_family(theme::UI_FONT)
                    .children(band(primary_tag(&self.tags), false))
                    // Header
                    .child(
                        div()
                            .flex_none()
                            .px_5()
                            .pt_4()
                            .pb_3()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color::TEXT))
                                    .child(title),
                            )
                            .children(primary_tag(&self.tags).map(|e| env_plate(e, true)))
                            .child(
                                self.stop(Button::Close.into(), div().id("ed-close"), cx)
                                    .size(px(28.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(size::R_MD))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(color::HOVER)))
                                    .tooltip(crate::files_panel::tip(
                                        editor_label(cx, "Close"),
                                        &["esc"],
                                    ))
                                    .on_click(
                                        cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Cancel)),
                                    )
                                    .child(icon("close", 14.0, color::TEXT_TERTIARY)),
                            ),
                    )
                    // Everything between the header and the footer scrolls, so Save and Cancel stay visible
                    // on a short window (owner finding: the buttons were cut off until the window was resized).
                    .child(
                        div()
                            .id("ed-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.body_scroll)
                            .flex()
                            .flex_col()
                            // Owner review 2026-11-30: the wheel didn't move the body and the Advanced page's last
                            // hint hid behind the footer. The settings block had `min_h(200)`, which replaced its
                            // content-based minimum, so the column shrank it to fit and nothing was left to scroll.
                            // Every block of the body keeps its full height (`flex_none`); the body scrolls instead.
                            // Session type row
                            .child(kind_row)
                            .child(
                                div()
                                    .flex_none()
                                    .mx_5()
                                    .mt(px(6.0))
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(i18n_text(
                                        cx,
                                        &format!(
                                            "session-type-{}-description",
                                            kind_name(self.kind).to_lowercase()
                                        ),
                                        kind_blurb(self.kind),
                                    )),
                            )
                            // Basic settings: no inner panel (DES-007 §5.9), just the fields.
                            .child(
                                div()
                                    .flex_none()
                                    .mx_5()
                                    .mt_4()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(basic),
                            )
                            // Settings pages
                            .when_some(tabs, |d, tabs| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .px_5()
                                        .pt_3()
                                        .pb_3()
                                        .min_h(px(200.0))
                                        .flex()
                                        .flex_col()
                                        .child(tabs)
                                        .child(self.page_body(cx)),
                                )
                            }),
                    )
                    // Footer: preview / error, actions
                    .child(
                        div()
                            .flex_none()
                            .mt_3()
                            .px_5()
                            .py_3()
                            .border_t_1()
                            .border_color(c(color::SEPARATOR))
                            .bg(c(color::APP))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().h(px(22.0)).flex().items_center().child(footer_left))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    // RC1 S13.05: the hints give way first (they shrink, then go in a small
                                    // window); the three buttons never shrink, so Save & connect stays whole.
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .text_size(px(size::UI_SECONDARY))
                                            .text_color(c(color::TEXT_TERTIARY))
                                            .when(fit.key_hints, |d| {
                                                d.child(
                                                    div()
                                                        .flex()
                                                        .flex_none()
                                                        .gap(px(2.0))
                                                        .items_center()
                                                        .child(keycap(crate::platform::SECONDARY))
                                                        .child(keycap("↩"))
                                                        .child(format!(
                                                            " {}",
                                                            i18n_text(
                                                                cx,
                                                                "session-key-save",
                                                                "save"
                                                            )
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_none()
                                                        .gap(px(2.0))
                                                        .items_center()
                                                        .child(keycap("⇧"))
                                                        .child(keycap(crate::platform::SECONDARY))
                                                        .child(keycap("↩"))
                                                        .child(format!(
                                                            " {}",
                                                            i18n_text(
                                                                cx,
                                                                "session-key-connect",
                                                                "connect"
                                                            )
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_none()
                                                        .gap(px(2.0))
                                                        .items_center()
                                                        .child(keycap("tab"))
                                                        .child(format!(
                                                            " {}",
                                                            i18n_text(
                                                                cx,
                                                                "session-key-next",
                                                                "next"
                                                            )
                                                        )),
                                                )
                                            }),
                                    )
                                    .child(
                                        self.stop(
                                            Button::Cancel.into(),
                                            Workspace::button_kind(
                                                "ed-cancel",
                                                "",
                                                editor_label(cx, "Cancel"),
                                                crate::workspace::ButtonKind::Ghost,
                                            ),
                                            cx,
                                        )
                                        .flex_none()
                                        .on_click(
                                            cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Cancel)),
                                        ),
                                    )
                                    .child(
                                        self.stop(
                                            Button::Save.into(),
                                            Workspace::button_kind(
                                                "ed-save",
                                                "",
                                                i18n_text(
                                                    cx,
                                                    if self.confirm.is_some() {
                                                        "session-confirm-save"
                                                    } else {
                                                        "session-save"
                                                    },
                                                    save_labels(self.confirm.is_some()).0,
                                                ),
                                                crate::workspace::ButtonKind::Secondary,
                                            ),
                                            cx,
                                        )
                                        .flex_none()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.save(false, cx)),
                                        ),
                                    )
                                    .child(
                                        self.stop(
                                            Button::Connect.into(),
                                            Workspace::button_kind(
                                                "ed-connect",
                                                "plug",
                                                i18n_text(
                                                    cx,
                                                    if self.confirm.is_some() {
                                                        "session-confirm-connect"
                                                    } else {
                                                        "session-save-connect"
                                                    },
                                                    save_labels(self.confirm.is_some()).1,
                                                ),
                                                crate::workspace::ButtonKind::Primary,
                                            ),
                                            cx,
                                        )
                                        .flex_none()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.save(true, cx)),
                                        ),
                                    ),
                            ),
                    ),
            )
    }
}

/// Telnet / serial credential hint (VAULT_R1 §5).
const TELNET_SAVED_HINT: &str = "Never sent by itself. The tab shows Send saved password (one key press, one send) when the credential is marked \u{201c}May be sent unencrypted\u{201d} in Credentials and lists this host (for serial: serial: plus the port name, e.g. serial:ttyUSB0 or serial:COM3). Never on PROD sessions.";

/// Why VNC sessions have no "Remember this password" (the session editor's note).
fn vnc_remember_note() -> &'static str {
    match jettyterm_vault::remember::offer(
        jettyterm_vault::remember::Channel::NoSafePath,
        true,
        false,
    ) {
        jettyterm_vault::remember::Offer::NotOffered(why) => why,
        jettyterm_vault::remember::Offer::Offered { .. } => "",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tags_other_spellings_are_the_same_chip() {
        assert!(super::same_env("prod", " PRODUCTION "));
        assert!(!super::same_env("Staging", "stg"));
        assert!(super::same_env("Dev", " dev "));
        assert!(super::same_env("Acme DR", " acme dr"));
        assert!(!super::same_env("prod", "Acme DR"));
        assert!(!super::same_env("lab", "staging"));
        // Production's other names are the PROD chip, never a chip or a custom label of their own.
        assert!(super::same_env("prod", " Live "));
        assert!(super::same_env("PRD", "production"));
        assert!(!super::same_env("prod", "preprod"));
    }

    #[test]
    fn tag_options_merge_saved_and_available_tags_without_alias_duplicates() {
        let installed = jettyterm_sessions::env_labels::installed();
        let options = super::tag_options(
            &["Imported".into()],
            vec![vec!["QA".into()], vec!["qa".into()], vec!["live".into()]],
        );
        let mut installed_names: Vec<String> = Vec::new();
        for label in installed.labels() {
            if !installed_names
                .iter()
                .any(|name| super::same_env(name, &label.name))
            {
                installed_names.push(label.name.clone());
            }
        }
        assert_eq!(&options[..installed_names.len()], installed_names);
        for name in installed_names
            .iter()
            .map(String::as_str)
            .chain(["QA", "live", "Imported"])
        {
            assert_eq!(
                options.iter().filter(|t| super::same_env(t, name)).count(),
                1
            );
        }
    }

    /// SESS-002 safety: a custom environment named like production is PROD on every plate and in every guard, and a
    /// custom name can't quietly take the PROD mark away.
    #[test]
    fn a_custom_production_name_is_prod_and_a_custom_name_never_drops_prod_silently() {
        for env in ["live", "LIVE", " prd ", "Production"] {
            assert!(jettyterm_sessions::is_prod_env(env), "{env}");
            assert_eq!(crate::workspace::env_label(env), "PROD", "{env}");
            assert_eq!(
                crate::workspace::env_style(Some(env)).map(|(c, _)| c),
                Some(color::PROD),
                "{env}"
            );
        }
        let mut old = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        // PROD → a custom production word: still PROD, nothing to confirm.
        new.environment = Some("live".into());
        assert!(risky_changes(&old, &new, false).is_empty());
        // PROD → any other custom name: the second Save, naming the change.
        new.environment = Some("qa".into());
        assert_eq!(
            risky_changes(&old, &new, false),
            vec!["environment: prod → qa".to_string()]
        );
        // A session saved as "live" is PROD too: changing it to a custom name asks the same way.
        let mut live = old.clone();
        live.environment = Some("live".into());
        assert_eq!(
            risky_changes(&live, &new, false),
            vec!["environment: live → qa".to_string()]
        );
    }

    /// SESS-002: a custom (or imported) environment shows in capitals, in the neutral colour that is none of
    /// PROD / STG / LAB.
    #[test]
    fn a_custom_environment_shows_in_capitals_and_neutral() {
        for (env, label) in [("qa", "QA"), ("QA-2", "QA-2"), (" dr site ", "DR SITE")] {
            assert_eq!(crate::workspace::env_label(env), label);
            let (col, _) = crate::workspace::env_style(Some(env)).expect("a tag is styled");
            assert_eq!(col, color::TEXT_TERTIARY, "{env}");
            for builtin in ["prod", "dev", "test"] {
                assert_ne!(
                    Some(col),
                    crate::workspace::env_style(Some(builtin)).map(|(c, _)| c),
                    "{env} vs {builtin}"
                );
            }
        }
    }

    use super::*;

    /// RC1 S13.05: from the smallest window (480 × 300, `window_min_size` in main.rs) up, every type tile and all
    /// three footer buttons fit inside the sheet; names and hints give way in that order and come back as the window
    /// widens. Fails while the row needs its seven names and the footer its hints at any width.
    #[test]
    fn the_editor_fits_every_window_from_the_smallest_up() {
        let inner = |w: f32| SHEET_W.min(w * SHEET_MAX) - SHEET_PAD;
        let mut last = editor_fit(480.0);
        assert_eq!(
            last,
            EditorFit {
                type_labels: false,
                key_hints: false
            },
            "480 px: compact type row, no hints"
        );
        for w in (480..3000).step_by(5) {
            let w = w as f32;
            let f = editor_fit(w);
            let row = if f.type_labels {
                TYPE_ROW_NAMED_W
            } else {
                TYPE_ROW_COMPACT_W
            };
            assert!(row <= inner(w), "{w}: type row {row} > {}", inner(w));
            let footer = FOOTER_BUTTONS_W + if f.key_hints { FOOTER_HINTS_W } else { 0.0 };
            assert!(footer <= inner(w), "{w}: footer {footer} > {}", inner(w));
            // Wider never shows less.
            assert!(f.type_labels >= last.type_labels && f.key_hints >= last.key_hints);
            last = f;
        }
        assert_eq!(
            editor_fit(1280.0),
            EditorFit {
                type_labels: true,
                key_hints: true
            },
            "a normal window shows everything"
        );
    }

    /// The render uses the fit: the sheet's width comes from the same constants, the hints are conditional and the
    /// buttons never shrink.
    #[test]
    fn the_editor_render_follows_the_fit() {
        let src = include_str!("session_editor.rs");
        let render = &src[src
            .find("fn render(&mut self, window: &mut Window")
            .unwrap()..];
        assert!(render.contains("let fit = editor_fit(f32::from(window.viewport_size().width));"));
        assert!(render.contains(".w(px(SHEET_W))"));
        assert!(render.contains("self.type_tile(k, !fit.type_labels, cx)"));
        assert!(render.contains(".when(fit.key_hints, |d| {"));
        for id in ["\"ed-cancel\"", "\"ed-save\"", "\"ed-connect\""] {
            let at = render.find(id).expect(id);
            let button = &render[at..];
            let button = &button[..button.find(".on_click(").expect("button click handler")];
            assert!(button.contains(".flex_none()"), "{id}");
        }
    }

    /// A new session of `kind` as the editor opens it: the type's first page, nothing chosen yet.
    fn new_shape(kind: Kind) -> Shape {
        Shape {
            kind,
            page: pages_for(kind).first().map(|(page, _)| *page),
            ports_listed: false,
            via_search: true,
            pw_listed: false,
            pw_fields: false,
            engine_hint: false,
            x11: false,
            builtin: true,
            proxy: ProxyMode::None,
            copy_cmd: false,
            vnc_tls: kind == Kind::Vnc,
            tls_forget: false,
            auth: SshAuthMode::Password,
        }
    }

    #[test]
    fn dropped_scripts_preserve_lines_and_reject_invalid_input() {
        assert_eq!(script_command("whoami\r\n").as_deref(), Some("whoami"));
        assert_eq!(
            script_command("#!/bin/bash\r\necho 'a%'\n").as_deref(),
            Some(r"printf '#!/bin/bash\necho \047a\045\047\n' | bash")
        );
        for bad in [
            "",
            "x\0y",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            &"a".repeat(1025),
        ] {
            assert!(script_command(bad).is_none());
        }
    }

    #[test]
    fn session_type_tabs_keep_mosh_telnet_and_serial_at_the_end() {
        assert_eq!(
            visible_kinds(false, Kind::Ssh),
            &[Kind::Ssh, Kind::Rdp, Kind::Vnc]
        );
        assert_eq!(visible_kinds(true, Kind::Ssh), &KINDS);
        for kind in &KINDS[3..] {
            assert!(visible_kinds(false, *kind).contains(kind));
        }
        assert_eq!(
            KINDS,
            [
                Kind::Ssh,
                Kind::Rdp,
                Kind::Vnc,
                Kind::Local,
                Kind::Mosh,
                Kind::Telnet,
                Kind::Serial,
            ]
        );
    }

    const FOOTER: [Stop; 3] = [
        Stop::Button(Button::Cancel),
        Stop::Button(Button::Save),
        Stop::Button(Button::Connect),
    ];

    fn stops(v: &[Stop]) -> Vec<Stop> {
        let mut o = vec![Stop::Button(Button::Close), Stop::Group(Group::Kind)];
        o.extend_from_slice(v);
        o.extend(FOOTER);
        o
    }

    /// RC2 S14.01: from Remote host, Tab skipped Username and Port and then walked the Environment chips one by one,
    /// so a session couldn't be made without the mouse. Every type's form, as it first opens, in visual order.
    #[test]
    fn tab_visits_every_control_of_each_type_in_visual_order() {
        use Button as B;
        use Check as C;
        use Field as F;
        use Group as G;
        let f = Stop::Field;
        let g = Stop::Group;
        let c = Stop::Check;
        let b = Stop::Button;
        let cases: [(Kind, Vec<Stop>); 7] = [
            (
                Kind::Ssh,
                stops(&[
                    f(F::Name),
                    g(G::TagPicker),
                    f(F::TagSearch),
                    g(G::Tags),
                    f(F::Host),
                    f(F::Port),
                    g(G::AuthMethod),
                    f(F::User),
                    f(F::AuthPassword),
                    g(G::Pages),
                    f(F::RemoteCmd),
                    f(F::Keepalive),
                    c(C::Compress),
                    c(C::X11),
                    c(C::Agent),
                    c(C::Engine),
                ]),
            ),
            (
                Kind::Mosh,
                stops(&[
                    f(F::Host),
                    f(F::User),
                    f(F::Port),
                    f(F::Name),
                    g(G::TagPicker),
                    f(F::TagSearch),
                    g(G::Tags),
                    g(G::Pages),
                    f(F::Key),
                    b(B::PickKey),
                ]),
            ),
            (
                Kind::Telnet,
                stops(&[
                    f(F::Host),
                    f(F::TelnetPort),
                    b(B::LoginHelp),
                    g(G::SignIn),
                    f(F::Name),
                    g(G::TagPicker),
                    f(F::TagSearch),
                    g(G::Tags),
                ]),
            ),
            (
                Kind::Serial,
                stops(&[
                    f(F::SerialPort),
                    b(B::PortsRefresh),
                    g(G::Baud),
                    f(F::Baud),
                    g(G::DataBits),
                    g(G::Parity),
                    g(G::StopBits),
                    g(G::Flow),
                    b(B::LoginHelp),
                    g(G::SignIn),
                    f(F::Name),
                    g(G::TagPicker),
                    f(F::TagSearch),
                    g(G::Tags),
                    g(G::Pages),
                    g(G::Presets),
                    f(F::BreakMs),
                ]),
            ),
            (
                Kind::Rdp,
                stops(&[
                    f(F::Name),
                    g(G::TagPicker),
                    f(F::TagSearch),
                    g(G::Tags),
                    f(F::Host),
                    f(F::User),
                    f(F::RdpPort),
                    f(F::ViaQuery),
                    g(G::Via),
                    c(C::Fullscreen),
                    c(C::Tofu),
                    g(G::OpenIn),
                    c(C::RequireNla),
                    c(C::LegacyGraphics),
                    b(B::LoginHelp),
                    g(G::SignIn),
                ]),
            ),
            (
                Kind::Vnc,
                stops(&[
                    f(F::Name),
                    g(G::TagPicker),
                    f(F::TagSearch),
                    g(G::Tags),
                    f(F::Host),
                    f(F::VncPort),
                    f(F::ViaQuery),
                    g(G::Via),
                    g(G::OpenIn),
                    c(C::RequireTls),
                ]),
            ),
            (
                Kind::Local,
                stops(&[
                    f(F::Workdir),
                    g(G::Shell),
                    f(F::Name),
                    g(G::TagPicker),
                    f(F::TagSearch),
                    g(G::Tags),
                ]),
            ),
        ];
        for (kind, want) in cases {
            assert_eq!(tab_order(&new_shape(kind)), want, "{kind:?}");
        }
    }

    /// The pages and the optional controls slot in where they are drawn.
    #[test]
    fn pages_and_optional_controls_take_their_drawn_place() {
        use Button as B;
        use Check as C;
        use Field as F;
        use Group as G;
        let after = |s: &Shape, from: Stop| -> Vec<Stop> {
            let o = tab_order(s);
            let i = o.iter().position(|x| *x == from).expect("from");
            o[i + 1..o.len() - FOOTER.len()].to_vec()
        };
        let pages = Stop::Group(G::Pages);

        let mut s = new_shape(Kind::Ssh);
        let password_stops = tab_order(&s);
        assert!(password_stops.contains(&Stop::Field(F::AuthPassword)));
        for hidden in [F::Key, F::KeyPass] {
            assert!(!password_stops.contains(&Stop::Field(hidden)));
        }
        assert!(!password_stops.contains(&Stop::Button(B::PickKey)));
        assert!(!password_stops.contains(&Stop::Button(B::StoreKey)));

        s.auth = SshAuthMode::Key;
        let credential_stops = tab_order(&s);
        assert!(!credential_stops.contains(&Stop::Field(F::AuthPassword)));
        assert!(credential_stops.contains(&Stop::Field(F::Key)));
        assert!(credential_stops.contains(&Stop::Field(F::KeyPass)));

        let mut s = new_shape(Kind::Ssh);
        s.x11 = true;
        assert_eq!(
            after(&s, Stop::Check(C::Agent)),
            vec![Stop::Check(C::X11Trusted), Stop::Check(C::Engine)]
        );

        s.page = Some(Page::Network);
        s.proxy = ProxyMode::Socks5;
        assert_eq!(
            after(&s, pages),
            vec![
                Stop::Field(F::Jump),
                Stop::Field(F::Timeout),
                Stop::Group(G::ProxyMode),
                Stop::Field(F::ProxyHost),
                Stop::Field(F::ProxyPort),
                Stop::Field(F::ProxyUser),
                Stop::Group(G::ProxyCred),
            ]
        );
        s.builtin = false;
        assert!(!tab_order(&s).contains(&Stop::Group(G::ProxyCred)));
        s.proxy = ProxyMode::Command;
        assert_eq!(
            after(&s, Stop::Group(G::ProxyMode)),
            vec![Stop::Field(F::ProxyCmd)]
        );

        // Sign-in: a stored credential's buttons, then the Change password fields in place of Change.
        let mut s = new_shape(Kind::Ssh);
        s.auth = SshAuthMode::Vault;
        s.pw_listed = true;
        assert_eq!(
            after(&s, Stop::Group(G::SignIn))[..2],
            [Stop::Button(B::PwChange), Stop::Button(B::PwForget)]
        );
        s.pw_fields = true;
        assert_eq!(
            after(&s, Stop::Group(G::SignIn))[..5],
            [
                Stop::Button(B::PwForget),
                Stop::Field(F::PwSecret),
                Stop::Field(F::PwAgain),
                Stop::Button(B::PwSave),
                Stop::Button(B::PwCancel),
            ]
        );

        // A chosen tunnel host hides the search; found serial ports are one stop after Refresh.
        let mut s = new_shape(Kind::Vnc);
        s.via_search = false;
        assert_eq!(after(&s, Stop::Field(F::VncPort))[0], Stop::Group(G::Via));
        let mut s = new_shape(Kind::Serial);
        s.ports_listed = true;
        assert_eq!(
            after(&s, Stop::Button(B::PortsRefresh))[0],
            Stop::Group(G::SerialPorts)
        );
        // Copyable command preview.
        let mut s = new_shape(Kind::Local);
        s.copy_cmd = true;
        let o = tab_order(&s);
        let at = |x: Stop| o.iter().position(|y| *y == x).unwrap();
        assert_eq!(
            at(Stop::Button(B::CopyCmd)) + 1,
            at(Stop::Button(B::Cancel))
        );
    }

    /// Every combination of type, page and optional control: each stop once, the header first and the footer last,
    /// one stop per group (Environment included), and every control of the editor reachable somewhere.
    #[test]
    fn every_form_has_each_stop_once_and_every_control_is_reachable() {
        let mut seen = std::collections::HashSet::new();
        for kind in KINDS {
            let pages = pages_for(kind);
            let pages = pages.iter().map(|(page, _)| Some(*page));
            for page in pages.chain(new_shape(kind).page.is_none().then_some(None)) {
                for proxy in [
                    ProxyMode::None,
                    ProxyMode::Socks5,
                    ProxyMode::Http,
                    ProxyMode::Command,
                ] {
                    for bits in 0u32..(1 << 9) {
                        let bit = |i: u32| bits & (1 << i) != 0;
                        let s = Shape {
                            kind,
                            page,
                            ports_listed: bit(0),
                            via_search: bit(1),
                            pw_listed: bit(2),
                            pw_fields: bit(3),
                            engine_hint: bit(4),
                            x11: bit(5),
                            builtin: bit(6),
                            proxy,
                            copy_cmd: bit(8),
                            // Only VNC reads these; the bits of controls VNC doesn't have are reused.
                            vnc_tls: bit(0),
                            tls_forget: bit(2),
                            auth: if bit(7) {
                                SshAuthMode::Password
                            } else {
                                SshAuthMode::Key
                            },
                        };
                        let o = tab_order(&s);
                        let unique: std::collections::HashSet<_> = o.iter().collect();
                        assert_eq!(unique.len(), o.len(), "{s:?}: {o:?}");
                        assert_eq!(
                            o[..2],
                            [Stop::Button(Button::Close), Stop::Group(Group::Kind)]
                        );
                        assert_eq!(o[o.len() - 3..], FOOTER, "{s:?}");
                        for must in [
                            Stop::Field(Field::Name),
                            Stop::Group(Group::TagPicker),
                            Stop::Group(Group::Tags),
                        ] {
                            assert!(o.contains(&must), "{s:?}: {must:?}");
                        }
                        assert_eq!(
                            o.contains(&Stop::Group(Group::Pages)),
                            s.page.is_some(),
                            "{s:?}"
                        );
                        seen.extend(o);
                    }
                }
            }
        }
        use Button as B;
        use Check as C;
        use Field as F;
        use Group as G;
        let all: Vec<Stop> = [
            F::Host,
            F::User,
            F::Port,
            F::TelnetPort,
            F::RdpPort,
            F::VncPort,
            F::Workdir,
            F::SerialPort,
            F::Baud,
            F::ViaQuery,
            F::PwSecret,
            F::PwAgain,
            F::Name,
            F::TagSearch,
            F::Key,
            F::KeyPass,
            F::AuthPassword,
            F::RemoteCmd,
            F::Keepalive,
            F::Jump,
            F::Timeout,
            F::ProxyCmd,
            F::ProxyHost,
            F::ProxyPort,
            F::ProxyUser,
            F::BreakMs,
        ]
        .map(Stop::Field)
        .into_iter()
        .chain(
            [
                G::Kind,
                G::Shell,
                G::SerialPorts,
                G::Baud,
                G::DataBits,
                G::Parity,
                G::StopBits,
                G::Flow,
                G::Via,
                G::OpenIn,
                G::SignIn,
                G::AuthMethod,
                G::TagPicker,
                G::Tags,
                G::Pages,
                G::Presets,
                G::ProxyMode,
                G::ProxyCred,
            ]
            .map(Stop::Group),
        )
        .chain(
            [
                C::Fullscreen,
                C::Tofu,
                C::RequireNla,
                C::LegacyGraphics,
                C::RequireTls,
                C::Compress,
                C::X11,
                C::Agent,
                C::X11Trusted,
                C::Engine,
            ]
            .map(Stop::Check),
        )
        .chain(
            [
                B::Close,
                B::PortsRefresh,
                B::PwChange,
                B::PwForget,
                B::PwSave,
                B::PwCancel,
                B::TlsForget,
                B::LoginHelp,
                B::EngineHint,
                B::StoreKey,
                B::PickKey,
                B::CopyCmd,
                B::Cancel,
                B::Save,
                B::Connect,
            ]
            .map(Stop::Button),
        )
        .collect();
        for s in &all {
            assert!(seen.contains(s), "{s:?} is never reachable with Tab");
        }
        assert_eq!(seen.len(), all.len());
    }

    /// VNC-UI-R4 B2/M2: Require TLS only where the tab can open the session; Forget right after it when shown.
    #[test]
    fn the_vnc_security_controls_take_their_drawn_place() {
        let mut s = new_shape(Kind::Vnc);
        s.tls_forget = true;
        let o = tab_order(&s);
        let at = |x: Stop| o.iter().position(|y| *y == x).expect("present");
        assert_eq!(
            at(Stop::Group(Group::OpenIn)) + 1,
            at(Stop::Check(Check::RequireTls))
        );
        assert_eq!(
            at(Stop::Check(Check::RequireTls)) + 1,
            at(Stop::Button(Button::TlsForget))
        );
        s.vnc_tls = false;
        s.tls_forget = false;
        let o = tab_order(&s);
        assert!(!o.contains(&Stop::Check(Check::RequireTls)));
        assert!(!o.contains(&Stop::Button(Button::TlsForget)));
        assert!(
            o.contains(&Stop::Group(Group::OpenIn)),
            "Open in is always there for VNC"
        );
    }

    /// Tab and Shift+Tab wrap inside the sheet; from the sheet itself they start at either end.
    #[test]
    fn tab_wraps_within_the_sheet() {
        assert_eq!(step(5, Some(0), true), Some(1));
        assert_eq!(step(5, Some(4), true), Some(0));
        assert_eq!(step(5, Some(0), false), Some(4));
        assert_eq!(step(5, Some(3), false), Some(2));
        assert_eq!(step(5, None, true), Some(0));
        assert_eq!(step(5, None, false), Some(4));
        assert_eq!(step(0, None, true), None);
    }

    /// Inside a group the arrow keys move the choice, wrapping like radio buttons; other keys pass through.
    #[test]
    fn arrow_keys_pick_inside_a_group() {
        assert_eq!(arrow_target("right", Some(0), 4), Some(1));
        assert_eq!(arrow_target("down", Some(3), 4), Some(0));
        assert_eq!(arrow_target("left", Some(0), 4), Some(3));
        assert_eq!(arrow_target("up", Some(2), 4), Some(1));
        assert_eq!(arrow_target("home", Some(2), 4), Some(0));
        assert_eq!(arrow_target("end", Some(0), 4), Some(3));
        // Nothing chosen (a tunnel host that no longer exists): → takes the first, ← the last.
        assert_eq!(arrow_target("right", None, 4), Some(0));
        assert_eq!(arrow_target("left", None, 4), Some(3));
        assert_eq!(arrow_target("tab", Some(0), 4), None);
        assert_eq!(arrow_target("space", Some(0), 4), None);
        assert_eq!(arrow_target("right", None, 0), None);
    }

    /// The wiring behind the order: Tab and the workspace's FocusNextControl / FocusPrevControl both go through
    /// `move_focus`, nothing in the editor uses GPUI's window-wide `focus_next`, every control has its own stop
    /// (no implicit `tab_index` chips), and the scroll follows the focus.
    #[test]
    fn tab_goes_through_the_explicit_order() {
        let src = include_str!("session_editor.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        assert!(
            !code.contains("window.focus_next("),
            "focus_next walks the whole window"
        );
        assert!(
            !code.contains("window.focus_prev("),
            "focus_prev walks the whole window"
        );
        assert!(
            !code.contains("workspace::focusable("),
            "a control without an explicit stop"
        );
        assert!(code.contains("\"tab\" => self.move_focus(!k.modifiers.shift, window, cx)"));
        let flat: String = code.split_whitespace().collect();
        assert!(
            flat.contains("_:&crate::FocusNextControl,window,cx|{this.move_focus(true,window,cx)")
        );
        assert!(
            flat.contains("_:&crate::FocusPrevControl,window,cx|{this.move_focus(false,window,cx)")
        );
        let mv = &code[code.find("fn move_focus(").unwrap()..];
        let mv = &mv[..mv.find("\n    }\n").unwrap()];
        assert!(mv.contains("tab_order(&self.shape(cx))"));
        assert!(mv.contains("self.reveal(next, cx);"));
        assert!(code.contains("self.choices(Group::Tags, envs, items, cx)"));
    }

    #[test]
    fn tab_into_a_field_below_or_above_the_body_scrolls_just_enough() {
        // Viewport 100..500, content can scroll 300 px.
        let view = (100.0, 500.0);
        // Visible field: no change.
        assert_eq!(reveal_offset(0.0, 300.0, view, (200.0, 230.0)), 0.0);
        // Field under the footer (480..510): up by 22 (to 12 px above the bottom).
        assert_eq!(reveal_offset(0.0, 300.0, view, (480.0, 510.0)), -22.0);
        // Field above the top after scrolling down: back down.
        assert_eq!(reveal_offset(-200.0, 300.0, view, (60.0, 90.0)), -148.0);
        // Never past either end.
        assert_eq!(reveal_offset(0.0, 300.0, view, (1000.0, 1030.0)), -300.0);
        assert_eq!(reveal_offset(-10.0, 300.0, view, (0.0, 30.0)), 0.0);
        assert_eq!(reveal_offset(0.0, 0.0, view, (480.0, 510.0)), 0.0);
    }

    /// Owner review 2026-11-30: every block of the scrolling body keeps its content height, else the column
    /// squeezes the settings page (it had only `min_h(200)`) and the wheel has nothing to scroll.
    #[test]
    fn body_blocks_never_shrink() {
        let src = include_str!("session_editor.rs");
        let start = src.find(".id(\"ed-body\")").unwrap();
        let end = start + src[start..].find("// Footer").unwrap();
        let body = &src[start..end];
        assert!(body.contains(".track_scroll(&self.body_scroll)"));
        assert_eq!(
            body.matches(".child(\n").count(),
            body.matches(".flex_none()").count(),
            "{body}"
        );
    }

    /// S13.02 (BUG-044): removing PROD from a session is a deliberate two-step Save (UI_SPEC §5), and the editor
    /// says so: the first Save only asks, names the change, and turns the buttons into "Confirm save" /
    /// "Confirm & connect"; the second Save of the same change applies it; any edit in between asks again.
    #[test]
    fn removing_prod_takes_a_visible_second_save() {
        let mut tagged = jettyterm_sessions::entry("fw", "192.0.2.1", None, None);
        tagged.set_tags(vec!["qa".into(), "prod".into()]);
        let mut changed = tagged.clone();
        changed.set_tags(vec!["qa".into()]);
        assert_eq!(
            risky_changes(&tagged, &changed, false),
            vec!["environment: prod → qa"]
        );

        let mut old = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.environment = None;
        let risky = risky_changes(&old, &new, false);
        assert_eq!(risky, vec!["environment: prod → (none)".to_string()]);
        // First Save: nothing shown yet, so it asks.
        assert!(needs_confirm(&risky, None));
        assert_eq!(save_labels(false), ("Save", "Save & connect"));
        // While it asks, the buttons and the footer say the next press applies it.
        assert_eq!(save_labels(true), ("Confirm save", "Confirm & connect"));
        let text = confirm_text(&risky);
        assert!(
            text.starts_with("Removes the PROD mark: environment: prod → (none)."),
            "{text}"
        );
        assert!(text.contains("Nothing is saved yet"), "{text}");
        assert!(text.contains("Confirm save"), "{text}");
        // Second Save of the same change: applied.
        assert!(!needs_confirm(&risky, Some(&risky)));
        // Picking another environment in between: asks again, with the new change.
        new.environment = Some("lab".into());
        let other = risky_changes(&old, &new, false);
        assert!(needs_confirm(&other, Some(&risky)));
        // A custom label is not PROD either.
        new.environment = Some("Acme DR".into());
        assert_eq!(
            risky_changes(&old, &new, false),
            vec!["environment: prod → Acme DR".to_string()]
        );
        // Non-environment PROD changes keep the general wording.
        let mut moved = old.clone();
        moved.host = "192.0.2.9".into();
        let r = risky_changes(&old, &moved, false);
        assert!(confirm_text(&r).starts_with("Changes a PROD session: host:"));
        // Nothing risky (or a non-PROD session): one Save applies.
        assert!(!needs_confirm(&[], None));
        let mut lab = old.clone();
        lab.environment = Some("lab".into());
        let mut none = lab.clone();
        none.environment = None;
        assert!(risky_changes(&lab, &none, false).is_empty());
    }

    #[test]
    fn prod_edits_that_change_the_target_need_confirmation() {
        let mut old = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.notes = Some("renamed rack".into());
        new.name = "fw-renamed".into();
        assert!(
            risky_changes(&old, &new, false).is_empty(),
            "cosmetic edits pass"
        );
        new.host = "192.0.2.2".into();
        new.environment = Some("lab".into());
        new.ssh.agent_forwarding = true;
        let r = risky_changes(&old, &new, false);
        assert_eq!(r.len(), 3, "{r:?}");
        assert!(r[0].starts_with("host: 192.0.2.1 → 192.0.2.2"));
        let mut x = old.clone();
        x.ssh.x11 = true;
        assert!(
            risky_changes(&old, &x, false).is_empty(),
            "untrusted X11 isn't a widening worth a second Save"
        );
        x.ssh.x11_trusted = true;
        assert_eq!(
            risky_changes(&old, &x, false),
            vec!["X11 forwarding: off → trusted".to_string()]
        );
        assert!(
            risky_changes(&old, &new, true).is_empty(),
            "new sessions have nothing to diff"
        );
        old.environment = Some("lab".into());
        assert!(
            risky_changes(&old, &new, false).is_empty(),
            "non-PROD sessions edit freely"
        );
    }

    #[test]
    fn prod_proxy_changes_need_confirmation() {
        let mut old = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.ssh.proxy = Some(Proxy {
            kind: ProxyKind::Socks5,
            host: "proxy.corp".into(),
            port: 1080,
            username: None,
            credential: None,
        });
        assert_eq!(
            risky_changes(&old, &new, false),
            vec!["proxy: (none) → socks5 proxy.corp:1080".to_string()]
        );
        new.ssh.proxy = None;
        new.ssh.proxy_command = vec!["aws".into(), "ssm".into(), "start-session".into()];
        let r = risky_changes(&old, &new, false);
        assert_eq!(r, vec!["proxy: (none) → aws ssm start-session".to_string()]);
    }

    #[test]
    fn prod_serial_port_and_type_changes_need_confirmation() {
        let mut old = jettyterm_sessions::entry("core console", "", None, None);
        old.kind = Kind::Serial;
        old.serial.port = "/dev/cu.usbserial-1".into();
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.serial.port = "/dev/cu.usbserial-2".into();
        let r = risky_changes(&old, &new, false);
        assert_eq!(
            r,
            ["serial port: /dev/cu.usbserial-1 → /dev/cu.usbserial-2"]
        );
        new.serial.port = old.serial.port.clone();
        new.kind = Kind::Telnet;
        assert_eq!(risky_changes(&old, &new, false), ["type: Serial → Telnet"]);
    }

    /// SESSION_LOGGING_R1 M8: on PROD, turning automatic logging off or moving or renaming the log is a risky change.
    #[test]
    fn prod_log_changes_need_confirmation() {
        let mut old = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.log.format = Some(jettyterm_sessions::LogFormat::Raw);
        new.log.timestamps = Some(jettyterm_sessions::LogStamps::Utc);
        new.log.mode = LogMode::Always;
        assert!(
            risky_changes(&old, &new, false).is_empty(),
            "more logging is not risky"
        );
        new.log.mode = LogMode::Never;
        new.log.folder = Some("Elsewhere".into());
        new.log.template = Some("{host}.log".into());
        new.log.if_exists = Some(LogIfExists::Append);
        let r = risky_changes(&old, &new, false);
        assert_eq!(r.len(), 4, "{r:?}");
        assert!(
            r[0].starts_with("log automatically: app setting → never"),
            "{r:?}"
        );
        assert!(
            r.iter()
                .any(|x| x == "log folder: (app setting) → Elsewhere"),
            "{r:?}"
        );
        assert!(
            r.iter()
                .any(|x| x == "if the log exists: (app setting) → append"),
            "{r:?}"
        );
        old.environment = None;
        assert!(risky_changes(&old, &new, false).is_empty());
    }
}

#[cfg(test)]
mod tag_ui_tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    #[gpui::test]
    fn editor_uses_app_log_defaults_and_preserves_saved_bookmarks(cx: &mut TestAppContext) {
        let mut existing = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        existing.log.mode = LogMode::Always;
        existing.log.folder = Some("legacy-logs".into());
        existing.favorite = true;
        existing.notes = Some("Existing note".into());
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(
                Some(&existing),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                window,
                cx,
            )
        });
        let saved = cx.update(|_, cx| ed.read(cx).build(cx)).unwrap();
        assert_eq!(saved.log, LogOptions::default());
        assert!(saved.favorite);
        assert_eq!(saved.notes, existing.notes);
        assert_eq!(
            pages_for(Kind::Ssh)
                .iter()
                .map(|(page, _)| *page)
                .collect::<Vec<_>>(),
            [Page::Advanced, Page::Network]
        );
        assert!(pages_for(Kind::Rdp).is_empty());
        assert!(pages_for(Kind::Vnc).is_empty());
    }

    fn open<'a>(
        cx: &'a mut TestAppContext,
        env: Option<&str>,
    ) -> (Entity<SessionEditor>, &'a mut VisualTestContext) {
        let mut e = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        e.environment = env.map(str::to_string);
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (ed, cx)
    }

    #[gpui::test]
    fn the_open_editor_updates_labels_and_placeholders_when_language_changes(
        cx: &mut TestAppContext,
    ) {
        cx.update(|app| crate::i18n::install_initial_language(crate::i18n::Language::English, app));
        let (ed, cx) = open(cx, None);
        ed.update(cx, |e, cx| {
            e.credentials.push(("id".into(), "demo".into()));
            e.engine = Engine::System;
            e.ssh_auth_mode = SshAuthMode::Vault;
            cx.notify();
        });
        cx.run_until_parked();
        focus(&ed, Stop::Button(Button::LoginHelp), cx);
        cx.simulate_keystrokes("enter");
        assert!(ed.read_with(cx, |e, cx| e.login_help
            && e.login_help_text(cx).contains("OpenSSH")));
        let host = ed.read_with(cx, |editor, _| editor.host.clone());
        ed.read_with(cx, |e, cx| {
            assert_eq!(
                e.auth_password.read(cx).placeholder(),
                "Enter your login password"
            );
            assert_eq!(
                e.key_pass.read(cx).placeholder(),
                "Enter the key passphrase (if set)"
            );
            assert!(e.auth_password.read(cx).is_empty() && e.key_pass.read(cx).is_empty());
        });
        assert_eq!(
            host.read_with(cx, |input, _| input.placeholder().to_owned()),
            "server.example or 192.0.2.10"
        );
        assert_eq!(
            cx.update(|_, app| editor_label(app, "Remote host")),
            "Remote host"
        );

        cx.update(|_, app| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::SimplifiedChinese, app)
        });
        cx.run_until_parked();
        assert!(ed.read_with(cx, |e, cx| e.login_help
            && e.login_help_text(cx).contains("用户名")));
        cx.simulate_keystrokes("escape");
        assert!(!ed.read_with(cx, |e, _| e.login_help));

        ed.read_with(cx, |e, cx| {
            for field in [
                Field::Name,
                Field::Host,
                Field::Port,
                Field::TagSearch,
                Field::User,
                Field::Key,
                Field::RemoteCmd,
                Field::Keepalive,
            ] {
                let hint = e.entity(field).unwrap().read(cx).placeholder();
                assert!(!hint.is_empty(), "{field:?}");
                assert_eq!(hint, hint.trim(), "{field:?}");
            }
            assert_eq!(e.auth_password.read(cx).placeholder(), "请输入登录密码");
            assert_eq!(
                e.key_pass.read(cx).placeholder(),
                "请输入私钥密码（未设置可留空）"
            );
            assert!(e.auth_password.read(cx).is_empty() && e.key_pass.read(cx).is_empty());
        });
        assert_eq!(
            host.read_with(cx, |input, _| input.placeholder().to_owned()),
            "请输入 IP 地址或主机名"
        );
        assert_eq!(
            cx.update(|_, app| editor_label(app, "Remote host")),
            "远程主机"
        );
    }

    fn focused(ed: &Entity<SessionEditor>, stop: Stop, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            ed.read(cx)
                .stop_handle(stop, cx)
                .is_some_and(|h| h.is_focused(window))
        })
    }

    fn focus(ed: &Entity<SessionEditor>, stop: Stop, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let h = ed.read(cx).stop_handle(stop, cx).expect("a stop");
            window.focus(&h, cx);
        });
        cx.run_until_parked();
    }

    /// Review VNC-VIEW-R1 round 2, E1: Require TLS is offered only where the MyXterm tab can open the session.
    #[gpui::test]
    fn require_tls_shows_only_where_the_tab_opens_the_session(cx: &mut TestAppContext) {
        let mut e = jettyterm_sessions::entry("vnc", "192.0.2.9", None, None);
        e.kind = Kind::Vnc;
        e.environment = Some("prod".into());
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.run_until_parked();
        let shows = |ed: &Entity<SessionEditor>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let s = ed.read(cx).shape(cx);
                tab_order(&s).contains(&Stop::Check(Check::RequireTls))
            })
        };
        assert!(
            !shows(&ed, cx),
            "the system app (default setting) decides its own encryption"
        );
        ed.update(cx, |e, cx| {
            e.set_vnc_tab_possible(true);
            cx.notify();
        });
        assert!(shows(&ed, cx));
        ed.update(cx, |e, _| e.embed = Some(false));
        assert!(!shows(&ed, cx), "Open in: System app");
        assert!(
            !cx.update(|_, cx| ed.read(cx).tls_forget_shown(cx)),
            "never for a saved PROD session"
        );
    }

    fn vnc_editor<'a>(
        cx: &'a mut TestAppContext,
        env: Option<&str>,
    ) -> (Entity<SessionEditor>, &'a mut VisualTestContext) {
        let mut e = jettyterm_sessions::entry("vnc", "192.0.2.9", None, None);
        e.kind = Kind::Vnc;
        e.environment = env.map(Into::into);
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.run_until_parked();
        (ed, cx)
    }

    fn tunnel_host(id: &str, host: &str, port: u16) -> TunnelHost {
        TunnelHost {
            id: id.into(),
            name: format!("ssh {id}"),
            via: jettyterm_vnc::records::via_addr(host, port),
        }
    }

    fn set_host(ed: &Entity<SessionEditor>, host: &str, cx: &mut VisualTestContext) {
        let field = ed.read_with(cx, |e, _| e.host.clone());
        cx.update(|_, cx| field.update(cx, |t, cx| t.set_text(host, cx)));
    }

    /// Review VNC-TUNNEL-R1 B1: the editor locks Require TLS for PROD by the same path the tab uses. Through a
    /// tunnel only a loopback literal target leaves it free; the SSH server's own name and any other host lock it.
    #[gpui::test]
    fn require_tls_locks_for_prod_by_the_tunnel_path(cx: &mut TestAppContext) {
        const DIRECT: &str = "always on for PROD on a direct connection";
        const TUNNEL: &str =
            "always on for PROD unless the host is 127.0.0.1, ::1 or localhost on the SSH server";
        for prod in [false, true] {
            let (ed, cx) = vnc_editor(cx, prod.then_some("prod"));
            ed.update(cx, |e, cx| {
                e.set_tunnel_hosts(vec![tunnel_host("kvm", "kvm.lab", 22)], cx);
                // Nothing recorded for any of these identities: only PROD can lock the tick.
                e.vnc_tls_known = None;
            });
            // (via id, target) -> the PROD lock
            let cases: [(Option<&str>, &str, Option<&str>); 9] = [
                (None, "192.0.2.9", Some(DIRECT)),
                (None, "127.0.0.1", Some(DIRECT)),
                (Some("kvm"), "127.0.0.1", None),
                (Some("kvm"), "::1", None),
                (Some("kvm"), "LOCALHOST", None),
                (Some("kvm"), "KVM.lab", Some(TUNNEL)),
                (Some("kvm"), "db1.corp", Some(TUNNEL)),
                (Some("kvm"), "127.1", Some(TUNNEL)),
                // The tunnel session no longer exists: only the target can say loopback.
                (Some("gone"), "db1.corp", Some(TUNNEL)),
            ];
            for (via, target, lock) in cases {
                ed.update(cx, |e, _| e.tunnel_via = via.map(Into::into));
                set_host(&ed, target, cx);
                let got = cx.update(|_, cx| ed.read(cx).require_tls_lock(cx));
                let want = if prod { lock } else { None };
                assert_eq!(got, want, "prod {prod}, via {via:?}, {target}");
            }
            ed.update(cx, |e, _| e.tunnel_via = Some("gone".into()));
            set_host(&ed, "127.0.0.1", cx);
            let loopback = cx.update(|_, cx| ed.read(cx).vnc_path(cx));
            assert_eq!(loopback, jettyterm_vnc::policy::Path::TunnelLoopback);
        }
    }

    /// Review VNC-TUNNEL-R1 B2: the editor's identity carries the via session's host and port (22 by default); a
    /// direct session has none; editing the via host, or picking another via, is a new identity with nothing
    /// recorded.
    #[gpui::test]
    fn the_editor_identity_carries_the_via(cx: &mut TestAppContext) {
        let (ed, cx) = vnc_editor(cx, None);
        set_host(&ed, "127.0.0.1", cx);
        let id = cx.update(|_, cx| ed.read(cx).vnc_identity(cx));
        assert_eq!(id, Some((None, "127.0.0.1".into(), 5900)), "direct");
        ed.update(cx, |e, cx| {
            e.tunnel_via = Some("a".into());
            e.set_tunnel_hosts(
                vec![
                    tunnel_host("a", "kvm-a.lab", 22),
                    tunnel_host("b", "kvm-b.lab", 2222),
                    tunnel_host("bad", "two words", 22),
                ],
                cx,
            );
        });
        let id = cx.update(|_, cx| ed.read(cx).vnc_identity(cx));
        assert_eq!(
            id,
            Some((Some("kvm-a.lab:22".into()), "127.0.0.1".into(), 5900))
        );
        // What was read for via a counts for via a only.
        let seen = crate::vnc_view::TlsKnown {
            tls: true,
            ..Default::default()
        };
        ed.update(cx, |e, _| e.vnc_tls_known = id.clone().map(|id| (id, seen)));
        assert!(cx.update(|_, cx| ed.read(cx).vnc_known(cx)).tls);
        ed.update(cx, |e, _| e.tunnel_via = Some("b".into()));
        assert!(
            !cx.update(|_, cx| ed.read(cx).vnc_known(cx)).any(),
            "another via"
        );
        ed.update(cx, |e, _| e.tunnel_via = None);
        assert!(
            !cx.update(|_, cx| ed.read(cx).vnc_known(cx)).any(),
            "direct"
        );
        // The via session's host was edited: a new identity.
        ed.update(cx, |e, cx| {
            e.tunnel_via = Some("a".into());
            e.set_tunnel_hosts(vec![tunnel_host("a", "kvm-a2.lab", 22)], cx);
            e.vnc_tls_known = id.clone().map(|id| (id, seen));
        });
        assert!(
            !cx.update(|_, cx| ed.read(cx).vnc_known(cx)).any(),
            "edited via host"
        );
        // A via that can't be keyed, or one that no longer exists: no identity, nothing looked up or forgotten.
        ed.update(cx, |e, _| e.tunnel_via = Some("gone".into()));
        assert_eq!(cx.update(|_, cx| ed.read(cx).vnc_identity(cx)), None);
        ed.update(cx, |e, cx| {
            e.set_tunnel_hosts(vec![tunnel_host("bad", "two words", 22)], cx);
            e.tunnel_via = Some("bad".into());
        });
        assert_eq!(cx.update(|_, cx| ed.read(cx).vnc_identity(cx)), None);
    }

    #[gpui::test]
    fn file_drop_sets_path_and_imports_only_valid_scripts(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("example.sh");
        std::fs::write(&path, "echo demo").unwrap();
        for field in [Field::Key, Field::RemoteCmd] {
            ed.update(cx, |e, cx| {
                e.receive_file(field, std::slice::from_ref(&path), cx)
            });
            cx.run_until_parked();
        }
        ed.read_with(cx, |e, cx| {
            assert_eq!(e.text(&e.key, cx), path.to_str().unwrap());
            assert_eq!(e.text(&e.remote_cmd, cx), "echo demo");
        });
        std::fs::write(&path, [0xff]).unwrap();
        ed.update(cx, |e, cx| e.receive_file(Field::RemoteCmd, &[path], cx));
        cx.run_until_parked();
        ed.read_with(cx, |e, cx| {
            assert!(e.error.is_some());
            assert_eq!(e.text(&e.remote_cmd, cx), "echo demo");
        });
    }

    #[gpui::test]
    fn tag_picker_opens_search_selects_creates_and_clears(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        ed.update(cx, |e, cx| {
            e.tag_options = vec!["QA".into()];
            cx.notify();
        });
        cx.run_until_parked();

        ed.read_with(cx, |e, _| {
            assert!(e.rendered.borrow().contains(&Stop::Group(Group::TagPicker)));
            assert!(!e.rendered.borrow().contains(&Stop::Field(Field::TagSearch)));
        });
        focus(&ed, Stop::Group(Group::TagPicker), cx);
        cx.simulate_keystrokes("enter");
        ed.read_with(cx, |e, _| {
            assert!(e.tags_open);
            assert!(e.rendered.borrow().contains(&Stop::Field(Field::TagSearch)));
        });
        assert!(cx.update(|window, cx| ed.read(cx).tag_search.focus_handle(cx).is_focused(window)));

        ed.update(cx, |e, cx| {
            e.tag_search
                .update(cx, |input, cx| input.set_text("QA", cx));
        });
        cx.simulate_keystrokes("enter");
        ed.read_with(cx, |e, _| {
            assert_eq!(e.tags, vec!["QA".to_owned()]);
            assert!(!e.tags_open);
        });

        focus(&ed, Stop::Group(Group::TagPicker), cx);
        cx.simulate_keystrokes("enter");
        ed.update(cx, |e, cx| {
            e.tag_search
                .update(cx, |input, cx| input.set_text("Custom-blue", cx));
        });
        cx.simulate_keystrokes("enter");
        ed.read_with(cx, |e, _| {
            assert_eq!(e.tags, vec!["Custom-blue".to_owned()]);
            assert!(e.tag_options.iter().any(|tag| tag == "Custom-blue"));
            assert!(!e.tags_open);
        });

        focus(&ed, Stop::Group(Group::TagPicker), cx);
        cx.simulate_keystrokes("enter");
        ed.update(cx, |e, cx| {
            e.tag_search
                .update(cx, |input, cx| input.set_text("Custom-blue", cx));
        });
        cx.simulate_keystrokes("enter");
        ed.read_with(cx, |e, _| assert!(e.tags.is_empty()));
    }

    #[gpui::test]
    fn ssh_manual_auth_requires_a_username(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        ed.update(cx, |e, cx| {
            let message = i18n_text(cx, "session-ssh-username-required", "Enter a username");
            assert_eq!(e.user.read(cx).placeholder(), message);
            for mode in [SshAuthMode::Password, SshAuthMode::Key] {
                e.ssh_auth_mode = mode;
                for blank in ["", "   "] {
                    e.user.update(cx, |input, cx| input.set_text(blank, cx));
                    assert_eq!(e.build(cx).err(), Some(message.clone()));
                    e.save(false, cx);
                    assert_eq!(e.error.as_ref(), Some(&message));
                }
                e.user.update(cx, |input, cx| input.set_text(" admin ", cx));
                assert_eq!(e.build(cx).unwrap().user.as_deref(), Some("admin"));
            }
        });
    }

    #[gpui::test]
    fn vault_card_restores_saved_login_and_accepts_keys(cx: &mut TestAppContext) {
        let mut entry = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        entry.credential = Some("saved".into());
        let credentials = vec![
            ("saved".into(), "Password".into()),
            ("sshkey-test".into(), "Key".into()),
        ];
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(
                Some(&entry),
                Vec::new(),
                Vec::new(),
                credentials,
                window,
                cx,
            )
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        ed.read_with(cx, |e, cx| {
            assert_eq!(e.ssh_auth_mode, SshAuthMode::Vault);
            assert_eq!(e.build(cx).unwrap().credential, entry.credential);
            assert!(e.build(cx).unwrap().user.is_none());
            assert!(!e.rendered.borrow().contains(&Stop::Field(Field::User)));
            assert!(!tab_order(&e.shape(cx)).contains(&Stop::Field(Field::User)));
        });
        focus(&ed, Stop::Group(Group::SignIn), cx);
        cx.simulate_keystrokes("down");
        ed.read_with(cx, |e, cx| {
            assert_eq!(e.ssh_auth_mode, SshAuthMode::Vault);
            assert_eq!(
                e.build(cx).unwrap().credential.as_deref(),
                Some("sshkey-test")
            );
            assert!(!e.rendered.borrow().contains(&Stop::Field(Field::Key)));
        });
        focus(&ed, Stop::Group(Group::AuthMethod), cx);
        cx.simulate_keystrokes("home");
        ed.read_with(cx, |e, cx| {
            assert!(e.build(cx).unwrap().credential.is_none());
            assert_eq!(e.build(cx).unwrap().user, entry.user);
            assert!(e.rendered.borrow().contains(&Stop::Field(Field::User)));
            assert!(!e.rendered.borrow().contains(&Stop::Group(Group::SignIn)));
        });
    }

    #[gpui::test]
    fn auth_cards_switch_visible_fields_and_keep_mosh_key_paths(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        focus(&ed, Stop::Group(Group::AuthMethod), cx);
        cx.simulate_keystrokes("right");
        ed.read_with(cx, |e, _| {
            assert_eq!(e.ssh_auth_mode, SshAuthMode::Key);
            assert!(e.rendered.borrow().contains(&Stop::Field(Field::User)));
            assert!(e.rendered.borrow().contains(&Stop::Field(Field::KeyPass)));
            assert!(
                !e.rendered
                    .borrow()
                    .contains(&Stop::Field(Field::AuthPassword))
            );
        });
        ed.update(cx, |e, cx| {
            e.key
                .update(cx, |key, cx| key.set_text("/demo/id_ed25519", cx))
        });
        cx.simulate_keystrokes("right");
        ed.update(cx, |e, cx| {
            assert_eq!(e.ssh_auth_mode, SshAuthMode::Vault);
            assert!(e.rendered.borrow().contains(&Stop::Group(Group::SignIn)));
            assert!(!e.rendered.borrow().contains(&Stop::Field(Field::KeyPass)));
            e.save(false, cx);
            assert!(e.error.is_some());
        });
        cx.simulate_keystrokes("home");
        ed.read_with(cx, |e, cx| {
            assert_eq!(e.ssh_auth_mode, SshAuthMode::Password);
            assert!(
                e.rendered
                    .borrow()
                    .contains(&Stop::Field(Field::AuthPassword))
            );
            assert!(!e.rendered.borrow().contains(&Stop::Field(Field::KeyPass)));
            assert!(e.build(cx).unwrap().identity_file.is_none());
        });
        ed.update(cx, |e, cx| {
            e.kind = Kind::Mosh;
            assert_eq!(
                e.build(cx).unwrap().identity_file.as_deref(),
                Some("/demo/id_ed25519")
            );
        });
    }

    #[gpui::test]
    fn login_dropdown_opens_and_selects_beyond_five_rows(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        ed.update(cx, |e, cx| {
            e.ssh_auth_mode = SshAuthMode::Vault;
            e.credentials = (0..8)
                .map(|i| (format!("id{i}"), format!("user{i}")))
                .collect();
            cx.notify();
        });
        cx.run_until_parked();
        focus(&ed, Stop::Group(Group::SignIn), cx);
        cx.simulate_keystrokes("enter");
        assert!(ed.read_with(cx, |e, _| e.login_open));
        cx.simulate_keystrokes("escape");
        assert!(!ed.read_with(cx, |e, _| e.login_open));
        cx.simulate_keystrokes("enter z z z enter");
        assert!(ed.read_with(cx, |e, _| e.login_open && e.credential.is_none()));
        cx.simulate_keystrokes("escape enter u S e r 7 enter");
        ed.read_with(cx, |e, _| {
            assert!(!e.login_open);
            assert_eq!(e.credential.as_deref(), Some("id7"));
        });
    }

    #[gpui::test]
    fn search_create_and_remove_tags_by_keyboard(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, Some("qa"));
        focus(&ed, Stop::Group(Group::TagPicker), cx);
        cx.simulate_keystrokes("enter");
        assert!(ed.read_with(cx, |e, _| e.tags_open));
        assert!(!ed.read_with(cx, |e, _| e.editor_prod()));
        cx.simulate_keystrokes("d r enter");
        let saved = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .unwrap()
                .tag_names()
        };
        assert_eq!(saved(cx), vec!["dr"]);
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("l i v e enter");
        assert!(ed.read_with(cx, |e, _| e.editor_prod()));
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("q a enter");
        assert_eq!(saved(cx), vec!["qa"]);
        assert!(!ed.read_with(cx, |e, _| e.editor_prod()));
        cx.simulate_keystrokes("tab");
        assert!(focused(&ed, Stop::Field(Field::Host), cx));
    }
}
