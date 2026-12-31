//! Saved sessions and session importers.
//!
//! Session definitions and folder structure live in the profile SQLite database. Passwords and keys
//! stay in their existing credential stores.

#![forbid(unsafe_code)]

pub mod demo;
pub mod env_labels;
pub mod mobaxterm;
pub mod putty;
pub mod securecrt;
pub mod workspaces;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Session type (the icon row of the session editor). Only types that really work are listed; new ones are
/// added together with their transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Ssh,
    /// Local shell on this machine (`host` unused).
    Local,
    /// Serial console (`serial` holds the port and line settings; `host` unused).
    Serial,
    /// Telnet (cleartext): `host`, and `port` (default 23).
    Telnet,
    /// Remote Desktop, opened in the system client (SESS-111): `host`, `user`, `port` (default 3389), `desktop`.
    Rdp,
    /// VNC, opened in the system viewer (SESS-111): `host`, `port` (default 5900), `desktop`.
    Vnc,
    /// Mosh through the external `mosh` client (PROTO-002): `host`, `user`, `port` (the SSH port, default 22).
    Mosh,
}

impl Kind {
    pub fn is_default(&self) -> bool {
        *self == Kind::Ssh
    }

    /// Display name ("SSH", "RDP" …).
    pub fn name(self) -> &'static str {
        match self {
            Kind::Ssh => "SSH",
            Kind::Local => "Local shell",
            Kind::Serial => "Serial",
            Kind::Telnet => "Telnet",
            Kind::Rdp => "RDP",
            Kind::Vnc => "VNC",
            Kind::Mosh => "Mosh",
        }
    }

    /// RDP or VNC: opened in an external client, never in a terminal tab.
    pub fn is_remote_desktop(self) -> bool {
        matches!(self, Kind::Rdp | Kind::Vnc)
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Default telnet port.
pub const TELNET_PORT: u16 = 23;
/// Default Remote Desktop port.
pub const RDP_PORT: u16 = 3389;
/// Default VNC port (display :0).
pub const VNC_PORT: u16 = 5900;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Parity {
    #[default]
    None,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    #[default]
    None,
    /// Hardware flow control.
    RtsCts,
    /// Software flow control.
    XonXoff,
}

fn default_baud() -> u32 {
    9600
}
fn is_default_baud(b: &u32) -> bool {
    *b == 9600
}
fn default_data_bits() -> u8 {
    8
}
fn is_default_data_bits(b: &u8) -> bool {
    *b == 8
}
fn default_stop_bits() -> u8 {
    1
}
fn is_default_stop_bits(b: &u8) -> bool {
    *b == 1
}
fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Serial port and line settings (SER-001). Defaults are 9600 8N1 without flow control; only what differs is
/// written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SerialOptions {
    /// `/dev/cu.usbserial-1410`, `/dev/ttyUSB0`, `COM3`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub port: String,
    #[serde(default = "default_baud", skip_serializing_if = "is_default_baud")]
    pub baud: u32,
    #[serde(
        default = "default_data_bits",
        skip_serializing_if = "is_default_data_bits"
    )]
    pub data_bits: u8,
    #[serde(default, skip_serializing_if = "is_default")]
    pub parity: Parity,
    #[serde(
        default = "default_stop_bits",
        skip_serializing_if = "is_default_stop_bits"
    )]
    pub stop_bits: u8,
    #[serde(default, skip_serializing_if = "is_default")]
    pub flow: Flow,
    /// BREAK length in milliseconds; `None` = 250 ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub break_ms: Option<u32>,
}

impl Default for SerialOptions {
    fn default() -> Self {
        SerialOptions {
            port: String::new(),
            baud: default_baud(),
            data_bits: default_data_bits(),
            parity: Parity::None,
            stop_bits: default_stop_bits(),
            flow: Flow::None,
            break_ms: None,
        }
    }
}

impl SerialOptions {
    pub fn is_default(&self) -> bool {
        *self == SerialOptions::default()
    }

    /// "9600 8N1", with the flow control when it isn't none: "115200 8N1 RTS/CTS".
    pub fn summary(&self) -> String {
        let p = match self.parity {
            Parity::None => 'N',
            Parity::Odd => 'O',
            Parity::Even => 'E',
        };
        let flow = match self.flow {
            Flow::None => "",
            Flow::RtsCts => " RTS/CTS",
            Flow::XonXoff => " XON/XOFF",
        };
        format!(
            "{} {}{p}{}{flow}",
            self.baud, self.data_bits, self.stop_bits
        )
    }
}

/// "Advanced SSH settings" of the session editor. Every option maps to one structured `ssh -o` argument;
/// nothing is passed through a shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SshOptions {
    /// One saved SSH session id per Entry::jump position. None is manual, empty is legacy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jump_refs: Vec<Option<String>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub compression: bool,
    /// X11 forwarding (SSH-018). Untrusted unless `x11_trusted` is set too: see [`SshOptions::x11_mode`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub x11: bool,
    /// Trusted X11 forwarding: remote X clients get full access to the local display. Written only when set, so
    /// files with untrusted or no forwarding stay readable by earlier versions.
    #[serde(default, skip_serializing_if = "is_false")]
    pub x11_trusted: bool,
    /// Agent forwarding (`ForwardAgent`): off by default, shown with a warning in the editor.
    #[serde(default, skip_serializing_if = "is_false")]
    pub agent_forwarding: bool,
    /// `ServerAliveInterval` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keepalive_secs: Option<u32>,
    /// Command run on the remote instead of the login shell (`RemoteCommand`), e.g. `sudo -i`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_command: Option<String>,
    /// `ConnectTimeout` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_timeout_secs: Option<u32>,
    /// Which SSH implementation opens the terminal. Written only when it differs from this platform's default.
    #[serde(default, skip_serializing_if = "Engine::is_platform_default")]
    pub engine: Engine,
    /// ProxyCommand as an argv list (SSH-010): element 0 is the program (absolute path or bare name), each later
    /// element one argument; `%h %p %r %%` are filled in. Never a shell string. Exclusive with `proxy`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proxy_command: Vec<String>,
    /// SOCKS5 / HTTP CONNECT proxy in front of the first hop (SSH-010).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<Proxy>,
}

/// Proxy protocol (SSH-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyKind {
    Socks5,
    Http,
}

/// A SOCKS5 or HTTP CONNECT proxy. The password, if any, is a named credential (OS keychain), never this file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proxy {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Id of a named credential whose secret is the proxy password (built-in engine). Its login name is used when
    /// `username` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

/// Proxy host names: letters, digits and `. - _ :` (IPv6 literals), not starting with `-`, at most 253 bytes. The
/// set is safe unquoted in any shell, which the system-OpenSSH engine relies on.
pub fn valid_proxy_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with('-')
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
}

impl Proxy {
    /// Host, port 1–65535, user name (printable, no spaces, ≤ 255 bytes, not an option, no `:` for HTTP Basic).
    pub fn validate(&self) -> Result<(), String> {
        if !valid_proxy_host(&self.host) {
            return Err(format!(
                "invalid proxy host `{}` (letters, digits and . - _ : only)",
                self.host
            ));
        }
        if self.port == 0 {
            return Err("proxy port must be 1–65535".into());
        }
        if let Some(u) = &self.username {
            let bad = u.is_empty()
                || u.len() > 255
                || u.starts_with('-')
                || u.chars().any(|c| c.is_control() || c.is_whitespace())
                || (self.kind == ProxyKind::Http && u.contains(':'));
            if bad {
                return Err(format!("invalid proxy user name `{u}`"));
            }
        }
        Ok(())
    }
}

/// ProxyCommand argv rules: 1–64 elements of at most 4096 bytes, no control characters, element 0 an absolute path
/// (`/x`, `C:\x`, `\\server\x`) or a bare program name and never an option, and only the `%h %p %r %%` tokens.
pub fn validate_proxy_command(argv: &[String]) -> Result<(), String> {
    let Some(program) = argv.first() else {
        return Err("the proxy command is empty".into());
    };
    if argv.len() > 64 {
        return Err("the proxy command has more than 64 arguments".into());
    }
    for a in argv {
        if a.len() > 4096 {
            return Err("a proxy command argument is too long".into());
        }
        if a.chars().any(char::is_control) {
            return Err("the proxy command can't contain control characters".into());
        }
        let mut it = a.chars();
        while let Some(c) = it.next() {
            if c == '%' && !matches!(it.next(), Some('h' | 'p' | 'r' | '%')) {
                return Err(format!(
                    "`{a}`: only %h, %p, %r and %% are allowed in the proxy command"
                ));
            }
        }
    }
    let b = program.as_bytes();
    let absolute = program.starts_with('/')
        || program.starts_with("\\\\")
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'\\' | b'/'));
    let bare = program
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'));
    if program.is_empty() || program.starts_with('-') || !(absolute || bare) {
        return Err(format!(
            "the proxy program must be an absolute path or a plain program name, not `{program}`"
        ));
    }
    Ok(())
}

/// The SSH implementation behind a session's terminal (ADR-0004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// The system OpenSSH client in a PTY (ControlMaster shares the connection with Files).
    System,
    /// MyXterm's built-in engine (russh): in-pane sign-in cards and stored passwords.
    Builtin,
}

impl Engine {
    /// System OpenSSH on macOS and Linux; the built-in engine on Windows, whose OpenSSH has no ControlMaster.
    pub const fn platform_default() -> Engine {
        if cfg!(windows) {
            Engine::Builtin
        } else {
            Engine::System
        }
    }

    pub fn is_platform_default(&self) -> bool {
        *self == Engine::platform_default()
    }
}

impl Default for Engine {
    fn default() -> Engine {
        Engine::platform_default()
    }
}

/// X11 forwarding of a session, from [`SshOptions::x11`] and [`SshOptions::x11_trusted`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X11Forward {
    Off,
    /// Remote clients are restricted by the X SECURITY extension (OpenSSH `ForwardX11Trusted no`). The default.
    Untrusted,
    Trusted,
}

impl SshOptions {
    pub fn is_default(&self) -> bool {
        *self == SshOptions::default()
    }

    /// The X11 forwarding mode both engines use. `x11_trusted` without `x11` is Off (X11_R1 S9).
    pub fn x11_mode(&self) -> X11Forward {
        match (self.x11, self.x11_trusted) {
            (false, _) => X11Forward::Off,
            (true, false) => X11Forward::Untrusted,
            (true, true) => X11Forward::Trusted,
        }
    }

    pub fn set_x11_mode(&mut self, m: X11Forward) {
        self.x11 = m != X11Forward::Off;
        self.x11_trusted = m == X11Forward::Trusted;
    }

    /// The proxy settings, validated (SSH-010).
    pub fn validate_proxy(&self) -> Result<(), String> {
        if self.proxy.is_some() && !self.proxy_command.is_empty() {
            return Err("choose either a proxy or a proxy command, not both".into());
        }
        if let Some(p) = &self.proxy {
            p.validate()?;
        }
        if !self.proxy_command.is_empty() {
            validate_proxy_command(&self.proxy_command)?;
        }
        Ok(())
    }
}

/// RDP in a tab: whether Network Level Authentication is required (PROTO-003, RDP_TLS_GFX_R1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RdpNla {
    /// Offer NLA and TLS; the server picks (NLA whenever it can). TLS without NLA needs the user's consent per host.
    #[default]
    Prefer,
    /// Offer NLA only; a server without it is refused.
    Require,
}

fn is_prefer(n: &RdpNla) -> bool {
    *n == RdpNla::Prefer
}

/// RDP / VNC settings (SESS-111). The client asks for the password itself: MyXterm never writes one to a file or a
/// command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(from = "DesktopOptionsFile")]
pub struct DesktopOptions {
    /// Id of a saved SSH session whose connection carries a local forward to `host:port`; the client then connects
    /// to `127.0.0.1:<local port>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel_via: Option<String>,
    /// RDP: full screen instead of a window.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fullscreen: bool,
    /// FreeRDP clients only: accept the server certificate on first use (`/cert:tofu`). Off unless ticked.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cert_tofu: bool,
    /// RDP (PROTO-003): `Some(true)` always opens in a MyXterm tab, `Some(false)` always in the system client,
    /// `None` follows the app setting "Open RDP sessions in a tab".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed: Option<bool>,
    /// RDP in a tab: `nla = "require"` refuses servers without NLA; the default offers NLA and TLS. Replaces the
    /// old `tls_without_nla = true` (which meant what is now the default; read, never written).
    #[serde(default, skip_serializing_if = "is_prefer")]
    pub nla: RdpNla,
    /// Built-in RDP: opt in to legacy RDP security and sign in on the Windows desktop.
    #[serde(default, skip_serializing_if = "is_false")]
    pub rdp_legacy: bool,
    /// RDP in a tab: don't use the graphics pipeline (MS-RDPEGFX), bitmap updates only.
    #[serde(default, skip_serializing_if = "is_false")]
    pub legacy_graphics: bool,
    /// VNC in a tab (PROTO-004): only connect with VeNCrypt X.509 TLS. Written only when ticked, so a file only
    /// becomes unreadable for an older build when the user really set it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub require_tls: bool,
    /// Password credential for the VNC tab's separate SFTP connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vnc_sftp_credential: Option<String>,
}

/// What the file may hold: [`DesktopOptions`] plus keys only read for older files.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct DesktopOptionsFile {
    #[serde(default)]
    tunnel_via: Option<String>,
    #[serde(default)]
    fullscreen: bool,
    #[serde(default)]
    cert_tofu: bool,
    #[serde(default)]
    embed: Option<bool>,
    #[serde(default)]
    nla: Option<RdpNla>,
    #[serde(default)]
    rdp_legacy: bool,
    #[serde(default)]
    legacy_graphics: bool,
    #[serde(default)]
    require_tls: bool,
    #[serde(default)]
    vnc_sftp_credential: Option<String>,
    /// Before RDP_TLS_GFX: "allow TLS without NLA". It maps to `prefer`, which is the default now; an explicit `nla`
    /// beside it wins (both present: the stricter one, since `tls_without_nla` can only loosen).
    #[serde(default)]
    tls_without_nla: bool,
}

impl From<DesktopOptionsFile> for DesktopOptions {
    fn from(f: DesktopOptionsFile) -> DesktopOptions {
        let nla = match (f.nla, f.tls_without_nla) {
            (Some(n), _) => n,
            (None, true) => RdpNla::Prefer,
            (None, false) => RdpNla::default(),
        };
        DesktopOptions {
            tunnel_via: f.tunnel_via,
            fullscreen: f.fullscreen,
            cert_tofu: f.cert_tofu,
            embed: f.embed,
            nla,
            rdp_legacy: f.rdp_legacy,
            legacy_graphics: f.legacy_graphics,
            require_tls: f.require_tls,
            vnc_sftp_credential: f.vnc_sftp_credential,
        }
    }
}

impl DesktopOptions {
    pub fn is_default(&self) -> bool {
        *self == DesktopOptions::default()
    }
}

/// Whether a session logs by itself when it opens (TERM-014, per session). Unknown values fail the load like any
/// other unknown field, so an older build never silently stops logging a session marked "always"
/// (SESSION_LOGGING_R1 M5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogMode {
    /// As Settings → Logging says.
    #[default]
    Follow,
    Always,
    /// Not started automatically (Pane → Start or stop logging still works, with this session's settings). A
    /// policy that forces logging for PROD wins over this.
    Never,
}

/// Per-session log format override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    Plain,
    Raw,
}

/// Per-session timestamp override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogStamps {
    Off,
    Local,
    Utc,
}

/// "If the log file exists". There is no overwrite (SESSION_LOGGING_R1 M4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogIfExists {
    #[default]
    New,
    Append,
}

/// A session's own logging settings, the `[session.log]` table. Every field left out follows Settings → Logging, so
/// files from before this table load as "follow app settings".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct LogOptions {
    #[serde(default, skip_serializing_if = "is_default")]
    pub mode: LogMode,
    /// Log folder. Relative = inside the app's log folder (the normal form, portable between machines); a full path
    /// or `~/…` only as typed in this machine's editor (imports drop it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// File name template (`jettyterm_sessionlog::expand`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_exists: Option<LogIfExists>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<LogFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamps: Option<LogStamps>,
}

impl LogOptions {
    pub fn is_default(&self) -> bool {
        *self == LogOptions::default()
    }

    /// Whether `folder` is a full path (or `~/…`) rather than a folder inside the app's log folder.
    pub fn folder_is_absolute(&self) -> bool {
        self.folder.as_deref().is_some_and(|f| {
            let f = f.trim();
            f.starts_with('~')
                || f.starts_with('/')
                || f.starts_with('\\')
                || std::path::Path::new(f).is_absolute()
                || f.as_bytes().get(1) == Some(&b':')
        })
    }

    /// What an imported entry may keep (SESSION_LOGGING_R1 M1.3): a session file from elsewhere chooses no folder
    /// outside the app's log folder and never appends to an existing file. Returns whether anything was dropped.
    pub fn neutralise_for_import(&mut self) -> bool {
        let mut changed = false;
        if self.folder_is_absolute() {
            self.folder = None;
            changed = true;
        }
        if self.if_exists == Some(LogIfExists::Append) {
            self.if_exists = None;
            changed = true;
        }
        changed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Stable id (kept across renames and moves).
    pub id: String,
    pub name: String,
    /// Folder path, e.g. ["DC-East", "Firewalls"]; empty = top level.
    #[serde(default)]
    pub folder: Vec<String>,
    /// User-defined position among sessions in `folder`; absent keeps the legacy name order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_order: Option<u32>,
    pub host: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    /// ProxyJump chain, comma-separated like OpenSSH.
    #[serde(default)]
    pub jump: Option<String>,
    #[serde(default)]
    pub identity_file: Option<String>,
    /// Ordered session tags. Legacy entries derive their labels from folder and environment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Primary label for consumers that display a single environment.
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Kind::is_default")]
    pub kind: Kind,
    /// Id of a named credential (username + secret held in the OS keychain), shared by many sessions.
    /// The secret itself is never in this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "SshOptions::is_default")]
    pub ssh: SshOptions,
    /// Serial sessions: port and line settings.
    #[serde(default, skip_serializing_if = "SerialOptions::is_default")]
    pub serial: SerialOptions,
    /// Local shell sessions: start directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// Local shell sessions: absolute path of the shell (TERM-111); `None` = the platform default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Local shell sessions on Windows: a WSL distribution, opened as `wsl.exe -d <name>`; wins over `shell`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wsl_distro: Option<String>,
    /// RDP / VNC sessions.
    #[serde(default, skip_serializing_if = "DesktopOptions::is_default")]
    pub desktop: DesktopOptions,
    #[serde(default, skip_serializing_if = "is_false")]
    pub favorite: bool,
    /// Terminal sessions: this session's logging (TERM-014). Default = follow Settings → Logging.
    #[serde(default, skip_serializing_if = "LogOptions::is_default")]
    pub log: LogOptions,
}

/// The words that mean production on their own, whatever the labels say: `prod`, `production`, `prd` and `live`.
pub const PROD_ALIASES: [&str; 4] = ["prod", "production", "prd", "live"];

/// Whether `env` is one of the [`PROD_ALIASES`] (any case, surrounding spaces ignored). A custom environment typed in
/// the session editor that is one of them is PROD, never a label of its own (SESS-002).
pub fn is_prod_alias(env: &str) -> bool {
    let e = env.trim();
    PROD_ALIASES.iter().any(|a| e.eq_ignore_ascii_case(a))
}

/// Whether an environment tag means production: one of the [`PROD_ALIASES`], any case, surrounding spaces ignored, or
/// a custom label marked production-like ([`env_labels`], installed by the app). The one PROD test for every gate
/// (open-all, reconnect, restore, close sheets, paste guard) and every plate, so what the user sees and what the app
/// enforces can never disagree (WORKSPACES_R1 M1).
pub fn is_prod_env(env: &str) -> bool {
    is_prod_alias(env) || env_labels::installed_production_like(env.trim())
}

/// [`is_prod_env`] for an optional tag (`None` = unclassified, never PROD).
pub fn is_prod_tag(env: Option<&str>) -> bool {
    env.is_some_and(is_prod_env)
}

impl Entry {
    fn labels(&self) -> impl Iterator<Item = &str> {
        self.tags
            .iter()
            .chain(&self.folder)
            .chain(&self.environment)
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
    }

    /// The effective tag as a list for consumers that display or iterate over labels.
    pub fn tag_names(&self) -> Vec<String> {
        self.primary_environment()
            .map(str::to_owned)
            .into_iter()
            .collect()
    }

    /// Replace the legacy fields and persist at most one tag.
    pub fn set_tags(&mut self, tags: Vec<String>) {
        self.folder.clear();
        self.environment = None;
        self.tags = tags;
        self.tags = self.tag_names();
        self.environment = self.tags.first().cloned();
    }

    /// Legacy entries may have several labels. Keep a production label first to preserve safeguards,
    /// then prefer a configured label, then take the first remaining label.
    pub fn primary_environment(&self) -> Option<&str> {
        self.labels()
            .find(|name| is_prod_env(name))
            .or_else(|| {
                let labels = env_labels::installed();
                self.labels().find(|name| labels.get(name).is_some())
            })
            .or_else(|| self.labels().next())
    }

    /// Any production label makes the session production.
    pub fn is_prod(&self) -> bool {
        self.labels().any(is_prod_env)
    }

    /// `user@host:port` for display; "COM3 · 9600 8N1" for serial, "telnet host:23" for telnet.
    pub fn label(&self) -> String {
        match self.kind {
            Kind::Local => {
                let shell = match (&self.wsl_distro, &self.shell) {
                    (Some(d), _) => Some(format!("WSL {d}")),
                    (None, Some(s)) => Some(
                        s.rsplit(['/', '\\'])
                            .next()
                            .unwrap_or(s)
                            .trim_end_matches(".exe")
                            .to_string(),
                    ),
                    (None, None) => None,
                };
                return match (shell, &self.working_dir) {
                    (Some(s), Some(d)) => format!("{s} · {d}"),
                    (Some(s), None) => s,
                    (None, Some(d)) => format!("local · {d}"),
                    (None, None) => "local shell".into(),
                };
            }
            Kind::Rdp | Kind::Vnc => {
                let (scheme, default) = if self.kind == Kind::Rdp {
                    ("rdp", RDP_PORT)
                } else {
                    ("vnc", VNC_PORT)
                };
                let user = match (&self.user, self.kind) {
                    (Some(u), Kind::Rdp) => format!("{u}@"),
                    _ => String::new(),
                };
                let via = if self.desktop.tunnel_via.is_some() {
                    " · via SSH"
                } else {
                    ""
                };
                return format!(
                    "{scheme} {user}{}:{}{via}",
                    self.host,
                    self.port.unwrap_or(default)
                );
            }
            Kind::Serial => {
                let port = if self.serial.port.is_empty() {
                    "(no port)"
                } else {
                    &self.serial.port
                };
                return format!("{port} · {}", self.serial.summary());
            }
            Kind::Telnet => {
                return format!("telnet {}:{}", self.host, self.port.unwrap_or(TELNET_PORT));
            }
            Kind::Ssh | Kind::Mosh => {}
        }
        let mut s = String::new();
        if self.kind == Kind::Mosh {
            s.push_str("mosh ");
        }
        if let Some(u) = &self.user {
            s.push_str(u);
            s.push('@');
        }
        s.push_str(&self.host);
        if let Some(p) = self.port.filter(|p| *p != 22) {
            s.push_str(&format!(":{p}"));
        }
        s
    }

    /// Case-insensitive match against name, host, user, folder, environment and tags (the sidebar filter).
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        search_text_matches(&self.search_text(), &q)
    }

    /// The lower-cased text [`Entry::matches`] searches. A list that filters many entries per keystroke keeps
    /// this per entry and calls [`search_text_matches`], instead of building it again for every entry.
    pub fn search_text(&self) -> String {
        format!(
            "{} {} {} {} {} {} {}",
            self.name,
            self.host,
            self.serial.port,
            self.user.as_deref().unwrap_or(""),
            self.folder.join("/"),
            self.environment.as_deref().unwrap_or(""),
            self.tag_names().join(" ")
        )
        .to_lowercase()
    }
}

/// Whether every word of `query` occurs in `search_text` (from [`Entry::search_text`]). `query` is already
/// trimmed and lower-cased; an empty one matches everything.
pub fn search_text_matches(search_text: &str, query: &str) -> bool {
    query.split_whitespace().all(|w| search_text.contains(w))
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    version: u32,
    /// Explicit folders (empty ones included); every folder implied by a session path exists as well
    /// (SESSION_TREE_R1 §1.1).
    #[serde(default, rename = "folder", skip_serializing_if = "Vec::is_empty")]
    folders: Vec<FolderRecord>,
    #[serde(default, rename = "session")]
    sessions: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderRecord {
    id: String,
    explicit: bool,
    path: Vec<String>,
}

pub use jettyterm_paths::profile_db::FILE_NAME as PROFILE_DB_FILE;

const SESSION_STORE: &str = jettyterm_paths::profile_db::SESSIONS_KEY;
const STORE_VERSION: u32 = 1;

/// What [`Store::import_counting`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Imported {
    pub added: usize,
    pub duplicates: usize,
    /// Entries whose log folder (outside the app's log folder) or "append" was dropped.
    pub log_reset: usize,
}

/// What an import would do ([`Store::import_preview`]): the counts [`Store::import_counting`] would report and the
/// folders the new sessions go in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportPreview {
    pub counts: Imported,
    pub folders: Vec<Vec<String>>,
}

/// The saved-session store.
#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    entries: Vec<Entry>,
    /// Saved folder identities, including paths implied by a session.
    folders: Vec<FolderRecord>,
    /// The file was written by a newer MyXterm: shown, never overwritten.
    read_only: bool,
    /// Every change is refused with this reason (a portable data folder on read-only media, APP-101).
    locked: Option<String>,
    /// Changes on every mutation (process-wide unique), so views can cache what they derive from the store.
    revision: u64,
    /// The sessions and folders as last read or written: the common base when another MyXterm changed the file
    /// meanwhile and the two are merged.
    base: (Vec<Entry>, Vec<FolderRecord>),
    /// After a refused save ([`Error::Conflict`]): the file as it is now, taken over once the refused change is
    /// rolled back, so the next attempt starts from the other window's version instead of clashing again.
    on_disk: Option<(Vec<Entry>, Vec<FolderRecord>)>,
}

/// A process-wide unique revision: a reloaded store never reuses the number of the one it replaces.
fn next_revision() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static REVISION: AtomicU64 = AtomicU64::new(1);
    REVISION.fetch_add(1, Ordering::Relaxed)
}

fn compare_manual_order(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    match (a.manual_order, b.manual_order) {
        (Some(a_order), Some(b_order)) => a_order.cmp(&b_order),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    .then_with(|| a.id.cmp(&b.id))
}

fn next_manual_order(entries: &[Entry], folder: &[String]) -> Option<u32> {
    entries
        .iter()
        .filter(|entry| entry.folder == folder)
        .filter_map(|entry| entry.manual_order)
        .max()
        .map(|last| last.saturating_add(1))
}

fn assign_manual_order(entries: &mut [Entry], folder: &[String]) {
    let mut indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.folder == folder)
        .map(|(i, _)| i)
        .collect();
    indices.sort_by(|a, b| compare_manual_order(&entries[*a], &entries[*b]));
    for (position, index) in indices.into_iter().enumerate() {
        entries[index].manual_order = Some(position as u32);
    }
}

/// One undoable change to the store. Every operation writes the file once (SESSION_TREE_R1 §1.6, F5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// Set the session's one tag, or clear it when removing that same tag.
    TagSession { id: String, tag: String, add: bool },
    /// Relabel all bindings and explicit legacy groups in a single store write.
    ReplaceTag { old: String, new: Option<String> },
    /// A new, possibly empty, folder. Its parent must exist (or be the root).
    CreateFolder(Vec<String>),
    /// Rename the last component of a folder; refused if a sibling already has that name.
    RenameFolder { path: Vec<String>, name: String },
    /// Move sessions into a folder (root = empty path).
    Move {
        ids: Vec<String>,
        folder: Vec<String>,
    },
    /// Place one session in a folder, immediately before another session or at the end.
    PlaceSession {
        id: String,
        folder: Vec<String>,
        before: Option<String>,
    },
    /// Move a folder (with everything inside) under `parent`; refused into itself or its own descendants.
    MoveFolder {
        path: Vec<String>,
        parent: Vec<String>,
    },
    /// Remove the folder only: its sessions and sub-folders move up one level.
    Ungroup(Vec<String>),
    /// Delete the folder, its sub-folders and every session inside.
    DeleteFolder(Vec<String>),
    /// Delete sessions by id (the tree's Delete key; undoable like every operation here).
    DeleteSessions(Vec<String>),
    /// Rename one session (the tree's F2), undoable like the rest (RC1 S12.02). The name is trimmed; empty is refused.
    RenameSession { id: String, name: String },
    /// Several operations as one: one write and one undo (a multi-selection move). If any part is refused,
    /// nothing changes.
    Batch(Vec<Op>),
}

/// The state before an operation; [`Store::undo`] restores it exactly.
#[derive(Debug, Clone)]
pub struct Undo {
    entries: Vec<Entry>,
    folders: Vec<FolderRecord>,
    /// The state right after the operation: undoing reverts only what the operation changed, so changes another
    /// MyXterm made meanwhile (merged on save) stay.
    after: (Vec<Entry>, Vec<FolderRecord>),
}

/// Why a folder name is refused, in words for the inline editor.
pub fn validate_folder_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("A folder needs a name.".into());
    }
    if n.chars().count() > 64 {
        return Err("Folder names are at most 64 characters.".into());
    }
    if n.contains('/') || n.contains('\\') {
        return Err("Folder names can't contain / or \\.".into());
    }
    if n == "." || n == ".." {
        return Err("Choose another name.".into());
    }
    if n.chars().any(char::is_control) {
        return Err("Folder names can't contain control characters.".into());
    }
    Ok(n.to_string())
}

#[derive(Debug)]
pub enum Error {
    Io(PathBuf, std::io::Error),
    Parse(PathBuf, String),
    /// The operation was refused (name clash, bad name, impossible move); nothing was written.
    Invalid(String),
    /// The file was written by a newer MyXterm and is never overwritten by this build.
    ReadOnly(PathBuf),
    /// Another MyXterm (or an edit by hand) changed the file since this one read it, and the change here clashes
    /// with that one (the same session edited on both sides, or edited there and deleted here). Nothing was written;
    /// the other change wins and this one is refused (F-SEC-1: never a silent overwrite).
    Conflict(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Parse(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Invalid(why) => f.write_str(why),
            Error::ReadOnly(p) => write!(
                f,
                "{} was saved by a newer MyXterm; it is shown read-only and not changed",
                p.display()
            ),
            Error::Conflict(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// The directory of the profile database, credential index and certificate pins:
/// macOS `~/Library/Application Support/JettyTerm`, Windows `%APPDATA%\MyXterm`, Linux `$XDG_CONFIG_HOME/myxterm`,
/// or `<exe dir>/data/config` in portable mode. Resolved by `jettyterm-paths` (APP-101), the only place that knows.
pub fn data_dir() -> Option<PathBuf> {
    jettyterm_paths::config_dir()
}

/// Whether the data directory may be written (`Err(reason)`: a portable folder on read-only media).
pub fn data_writable() -> Result<(), String> {
    jettyterm_paths::ensure_writable()
}

fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("s-{nanos:x}-{:x}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

impl Store {
    /// Loads `path`; a missing file is an empty store. A damaged file is an error (never silently overwritten, REG-013).
    pub fn load(path: impl Into<PathBuf>) -> Result<Store, Error> {
        let path = path.into();
        let bytes = jettyterm_paths::profile_db::read(&path, SESSION_STORE)
            .map_err(|e| Error::Io(path.clone(), e))?;
        let file = match &bytes {
            Some(b) => parse_file(&path, b)?,
            None => File::default(),
        };
        let version = file.version;
        let (entries, folders) = file_state(file);
        Ok(Store {
            path,
            base: (entries.clone(), folders.clone()),
            entries,
            folders,
            read_only: version > STORE_VERSION,
            locked: None,
            revision: next_revision(),
            on_disk: None,
        })
    }

    /// Refuses every later change with `why` ([`Error::Invalid`]); nothing is written. For a data folder that
    /// can't be written (portable mode on read-only media).
    pub fn lock(&mut self, why: impl Into<String>) {
        self.locked = Some(why.into());
    }

    /// The reason given to [`Store::lock`], if any.
    pub fn locked(&self) -> Option<&str> {
        self.locked.as_deref()
    }

    fn writable(&self) -> Result<(), Error> {
        if self.read_only {
            return Err(Error::ReadOnly(self.path.clone()));
        }
        match &self.locked {
            Some(why) => Err(Error::Invalid(why.clone())),
            None => Ok(()),
        }
    }

    /// Whether the file came from a newer MyXterm (every change is refused with [`Error::ReadOnly`]).
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Changes whenever the store changes (or is reloaded); equal revisions mean equal content.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Adds a session (a fresh id is assigned) and saves. Returns the id.
    pub fn add(&mut self, mut entry: Entry) -> Result<String, Error> {
        self.writable()?;
        entry.manual_order = next_manual_order(&self.entries, &entry.folder);
        entry.id = new_id();
        let id = entry.id.clone();
        self.entries.push(entry);
        self.revision = next_revision();
        if let Err(e) = self.save() {
            self.entries.pop();
            self.adopt_disk();
            return Err(e);
        }
        Ok(id)
    }

    /// Adds imported entries keeping their stable ids, skipping ids already present (re-import is idempotent).
    /// Returns (added, already_present).
    pub fn import(&mut self, entries: Vec<Entry>) -> Result<(usize, usize), Error> {
        self.import_counting(entries)
            .map(|r| (r.added, r.duplicates))
    }

    /// [`Store::import`], also counting entries whose log settings were neutralised (absolute folder, append).
    pub fn import_counting(&mut self, entries: Vec<Entry>) -> Result<Imported, Error> {
        self.writable()?;
        let before = self.entries.len();
        let mut added = 0;
        let mut dup = 0;
        let mut log_reset = 0;
        for mut e in entries {
            if e.log.neutralise_for_import() {
                log_reset += 1;
            }
            if e.id.is_empty() {
                e.id = new_id();
            }
            if self.entries.iter().any(|x| x.id == e.id) {
                dup += 1;
                continue;
            }
            e.manual_order = next_manual_order(&self.entries, &e.folder);
            self.entries.push(e);
            added += 1;
        }
        if added > 0 {
            self.revision = next_revision();
            if let Err(e) = self.save() {
                self.entries.truncate(before);
                self.adopt_disk();
                return Err(e);
            }
        }
        Ok(Imported {
            added,
            duplicates: dup,
            log_reset,
        })
    }

    /// What [`Store::import_counting`] would do with `entries`, changing nothing: the summary shown before an import
    /// is saved (RC1 S12.01). `folders`: the distinct folders the new sessions go in, sorted (the top level not listed).
    pub fn import_preview(&self, entries: &[Entry]) -> ImportPreview {
        let mut seen: std::collections::HashSet<&str> =
            self.entries.iter().map(|e| e.id.as_str()).collect();
        let mut folders = std::collections::BTreeSet::new();
        let mut out = ImportPreview::default();
        for e in entries {
            if !e.id.is_empty() && !seen.insert(e.id.as_str()) {
                out.counts.duplicates += 1;
                continue;
            }
            if e.log.clone().neutralise_for_import() {
                out.counts.log_reset += 1;
            }
            out.counts.added += 1;
            if !e.folder.is_empty() {
                folders.insert(e.folder.clone());
            }
        }
        out.folders = folders.into_iter().collect();
        out
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Replaces the entry with the same id and saves. Returns false (nothing written) if the id is unknown.
    pub fn update(&mut self, entry: Entry) -> Result<bool, Error> {
        self.writable()?;
        let Some(old) = self.entries.iter().find(|e| e.id == entry.id).cloned() else {
            return Ok(false);
        };
        let mut entry = entry;
        if old.folder != entry.folder {
            entry.manual_order = next_manual_order(&self.entries, &entry.folder);
        } else {
            entry.manual_order = old.manual_order;
        }
        let slot = self
            .entries
            .iter_mut()
            .find(|e| e.id == entry.id)
            .expect("entry found above");
        let old = std::mem::replace(slot, entry);
        self.revision = next_revision();
        if let Err(e) = self.save() {
            if let Some(slot) = self.entries.iter_mut().find(|e| e.id == old.id) {
                *slot = old;
            }
            self.adopt_disk();
            return Err(e);
        }
        Ok(true)
    }

    /// Copies a session as "<name> (copy)" next to the original. Returns the new id.
    pub fn duplicate(&mut self, id: &str) -> Result<Option<String>, Error> {
        let Some(mut e) = self.get(id).cloned() else {
            return Ok(None);
        };
        e.name = format!("{} (copy)", e.name);
        self.add(e).map(Some)
    }

    /// Distinct folder paths (every prefix included), sorted, for folder pickers and the tree.
    pub fn folders(&self) -> Vec<Vec<String>> {
        // A set, not `Vec::contains`: 10,000 sessions in 800 folders must not cost 10⁷ comparisons (R1 F3).
        let mut out: std::collections::BTreeSet<&[String]> = std::collections::BTreeSet::new();
        let paths = self
            .folders
            .iter()
            .filter(|f| f.explicit)
            .map(|f| f.path.as_slice())
            .chain(self.entries.iter().map(|e| e.folder.as_slice()));
        for f in paths {
            for n in 1..=f.len() {
                if !out.insert(&f[..n]) {
                    // Every shorter prefix of a known path is known too.
                    if out.contains(f) {
                        break;
                    }
                }
            }
        }
        out.into_iter().map(<[String]>::to_vec).collect()
    }

    /// Renames the folder at `path` (last component) for every session inside it, sub-folders included.
    /// Returns how many sessions moved.
    /// Refuses to rename onto an existing sibling (it would silently merge two folders, SESSION_TREE_R1 F6).
    pub fn rename_folder(&mut self, path: &[String], new_name: &str) -> Result<usize, Error> {
        let n = self.in_folder(path).len();
        match self.apply(Op::RenameFolder {
            path: path.to_vec(),
            name: new_name.to_string(),
        }) {
            Ok(Some(_)) => Ok(n),
            Ok(None) => Ok(0),
            Err(e) => Err(e),
        }
    }

    /// Moves sessions into `folder` (drag and drop, "Move to…"). Only `folder` changes on each entry.
    pub fn move_to(&mut self, ids: &[String], folder: &[String]) -> Result<usize, Error> {
        let n = self
            .entries
            .iter()
            .filter(|e| ids.contains(&e.id) && e.folder != folder)
            .count();
        self.apply(Op::Move {
            ids: ids.to_vec(),
            folder: folder.to_vec(),
        })?;
        Ok(n)
    }

    fn folder_exists(&self, path: &[String]) -> bool {
        path.is_empty()
            || self
                .folders
                .iter()
                .any(|f| f.explicit && f.path.starts_with(path))
            || self.entries.iter().any(|e| e.folder.starts_with(path))
    }

    /// Applies one operation and saves once. `Ok(None)`: nothing to do (no write). `Ok(Some(undo))`: done.
    pub fn apply(&mut self, op: Op) -> Result<Option<Undo>, Error> {
        self.writable()?;
        let mut undo = Undo {
            entries: self.entries.clone(),
            folders: self.folders.clone(),
            after: Default::default(),
        };
        let changed = match self.apply_in_memory(op) {
            Ok(changed) => changed,
            Err(e) => {
                // A refused part of a batch may follow parts already applied in memory.
                self.entries = undo.entries;
                self.folders = undo.folders;
                return Err(e);
            }
        };
        if !changed {
            return Ok(None);
        }
        reconcile_folders(&self.entries, &mut self.folders);
        self.revision = next_revision();
        undo.after = (self.entries.clone(), self.folders.clone());
        if let Err(e) = self.save() {
            self.entries = undo.entries;
            self.folders = undo.folders;
            self.adopt_disk();
            return Err(e);
        }
        Ok(Some(undo))
    }

    /// The change itself, without saving: `Ok(false)` = nothing to do.
    fn apply_in_memory(&mut self, op: Op) -> Result<bool, Error> {
        let invalid = |s: &str| Err(Error::Invalid(s.to_string()));
        Ok(match op {
            Op::TagSession { id, tag, add } => {
                let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else {
                    return invalid("Unknown session");
                };
                let tag = tag.trim();
                if tag.is_empty() {
                    return invalid("Empty tag");
                }
                let key = tag.to_lowercase();
                let same = e
                    .primary_environment()
                    .is_some_and(|current| current.to_lowercase() == key);
                if same == add {
                    return Ok(false);
                }
                e.set_tags(add.then(|| tag.to_owned()).into_iter().collect());
                true
            }
            Op::ReplaceTag { old, new } => {
                let key = old.trim().to_lowercase();
                let mut changed = false;
                let mut replace = |names: &mut Vec<String>| {
                    if !names.iter().any(|s| s.trim().to_lowercase() == key) {
                        return false;
                    }
                    names.retain_mut(|s| {
                        if s.trim().to_lowercase() != key {
                            return true;
                        }
                        if let Some(name) = &new {
                            *s = name.clone();
                            true
                        } else {
                            false
                        }
                    });
                    changed = true;
                    true
                };
                for e in &mut self.entries {
                    let mut names = e.tag_names();
                    if replace(&mut names) {
                        e.set_tags(names);
                    }
                }
                let mut seen = std::collections::HashSet::new();
                self.folders.retain_mut(|f| {
                    replace(&mut f.path);
                    !f.path.is_empty() && seen.insert((f.path.clone(), f.explicit))
                });
                changed
            }
            Op::CreateFolder(path) => {
                let Some((name, parent)) = path.split_last() else {
                    return invalid("Choose where the folder goes.");
                };
                let name = validate_folder_name(name).map_err(Error::Invalid)?;
                if !self.folder_exists(parent) {
                    return invalid("The parent folder no longer exists.");
                }
                let mut full = parent.to_vec();
                full.push(name);
                if self.folder_exists(&full) {
                    return Err(Error::Invalid(format!(
                        "A folder named \"{}\" already exists here.",
                        full.last().map(String::as_str).unwrap_or_default()
                    )));
                }
                self.folders.push(FolderRecord {
                    id: new_id(),
                    explicit: true,
                    path: full,
                });
                true
            }
            Op::RenameFolder { path, name } => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                let name = validate_folder_name(&name).map_err(Error::Invalid)?;
                if path.last() == Some(&name) {
                    return Ok(false);
                }
                let mut target = path[..path.len() - 1].to_vec();
                target.push(name.clone());
                if self.folder_exists(&target) {
                    return Err(Error::Invalid(format!(
                        "A folder named \"{name}\" already exists here; rename it first or move the sessions instead."
                    )));
                }
                let at = path.len() - 1;
                for e in &mut self.entries {
                    if e.folder.starts_with(&path) {
                        e.folder[at] = name.clone();
                    }
                }
                for f in &mut self.folders {
                    if f.path.starts_with(&path) {
                        f.path[at] = name.clone();
                    }
                }
                true
            }
            Op::Move { ids, folder } => {
                let mut next_order = next_manual_order(&self.entries, &folder);
                if !self.folder_exists(&folder) {
                    return invalid("The target folder no longer exists.");
                }
                let mut n = 0;
                for e in &mut self.entries {
                    if ids.contains(&e.id) && e.folder != folder {
                        e.folder = folder.clone();
                        e.manual_order = next_order;
                        next_order = next_order.map(|order| order.saturating_add(1));
                        n += 1;
                    }
                }
                n > 0
            }
            Op::PlaceSession { id, folder, before } => {
                if !self.folder_exists(&folder) {
                    return invalid("The target folder no longer exists.");
                }
                let Some(source) = self.entries.iter().position(|e| e.id == id) else {
                    return invalid("That session no longer exists.");
                };
                if before.as_deref() == Some(id.as_str()) && self.entries[source].folder == folder {
                    return Ok(false);
                }
                if let Some(target) = before.as_deref()
                    && !self
                        .entries
                        .iter()
                        .any(|e| e.id == target && e.folder == folder)
                {
                    return invalid("The target session no longer exists in that folder.");
                }
                let old_folder = self.entries[source].folder.clone();
                let mut ordered: Vec<(usize, String)> = self
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.folder == folder && e.id != id)
                    .map(|(i, e)| (i, e.id.clone()))
                    .collect();
                ordered.sort_by(|(ai, _), (bi, _)| {
                    compare_manual_order(&self.entries[*ai], &self.entries[*bi])
                });
                let insert_at = before
                    .as_deref()
                    .and_then(|target| ordered.iter().position(|(_, other)| other == target))
                    .unwrap_or(ordered.len());
                let mut id_order: Vec<String> = ordered.into_iter().map(|(_, id)| id).collect();
                id_order.insert(insert_at, id.clone());
                self.entries[source].folder = folder.clone();
                for (position, entry_id) in id_order.iter().enumerate() {
                    if let Some(entry) = self.entries.iter_mut().find(|e| e.id == *entry_id) {
                        entry.manual_order = Some(position as u32);
                    }
                }
                if old_folder != folder {
                    assign_manual_order(&mut self.entries, &old_folder);
                }
                true
            }
            Op::MoveFolder { path, parent } => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                if parent.starts_with(&path) {
                    return invalid("A folder can't move into itself.");
                }
                if !self.folder_exists(&parent) {
                    return invalid("The target folder no longer exists.");
                }
                if path[..path.len() - 1] == parent[..] {
                    return Ok(false); // dropped on its own parent: no write (R1 §2.2)
                }
                let mut target = parent.clone();
                target.push(path[path.len() - 1].clone());
                if self.folder_exists(&target) {
                    return Err(Error::Invalid(format!(
                        "A folder named \"{}\" already exists there.",
                        target.last().map(String::as_str).unwrap_or_default()
                    )));
                }
                let rebase = |p: &mut Vec<String>| {
                    if p.starts_with(&path) {
                        let rest = p[path.len()..].to_vec();
                        *p = target.iter().cloned().chain(rest).collect();
                    }
                };
                self.entries.iter_mut().for_each(|e| rebase(&mut e.folder));
                for folder in &mut self.folders {
                    rebase(&mut folder.path);
                    if folder.path == target {
                        folder.explicit = true;
                    }
                }
                true
            }
            Op::Ungroup(path) => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                let at = path.len() - 1;
                // A sub-folder that would land next to a same-named sibling is refused, never merged (R1 §1.5).
                let parent = &path[..at];
                let children: std::collections::BTreeSet<&String> = self
                    .folders
                    .iter()
                    .filter(|f| f.explicit)
                    .map(|f| &f.path)
                    .chain(self.entries.iter().map(|e| &e.folder))
                    .filter(|p| p.len() > path.len() && p.starts_with(&path))
                    .map(|p| &p[path.len()])
                    .collect();
                for child in children {
                    let mut target = parent.to_vec();
                    target.push(child.clone());
                    if self.folder_exists(&target) {
                        let at_name = if parent.is_empty() {
                            "The top level".to_string()
                        } else {
                            parent.join(" / ")
                        };
                        return Err(Error::Invalid(format!(
                            "{at_name} already has a folder named \"{child}\"; rename one of them first."
                        )));
                    }
                }
                for e in &mut self.entries {
                    if e.folder.starts_with(&path) {
                        e.folder.remove(at);
                    }
                }
                self.folders.retain(|f| f.path != path);
                for f in &mut self.folders {
                    if f.path.starts_with(&path) {
                        f.path.remove(at);
                    }
                }
                true
            }
            Op::DeleteFolder(path) => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                self.entries.retain(|e| !e.folder.starts_with(&path));
                self.folders.retain(|f| !f.path.starts_with(&path));
                true
            }
            Op::DeleteSessions(ids) => {
                let before = self.entries.len();
                self.entries.retain(|e| !ids.contains(&e.id));
                self.entries.len() != before
            }
            Op::RenameSession { id, name } => {
                let name = name.trim();
                if name.is_empty() {
                    return invalid("A session needs a name.");
                }
                let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else {
                    return invalid("That session no longer exists.");
                };
                if e.name == name {
                    return Ok(false);
                }
                e.name = name.to_string();
                true
            }
            Op::Batch(ops) => {
                let mut changed = false;
                for op in ops {
                    if self.apply_in_memory(op)? {
                        reconcile_folders(&self.entries, &mut self.folders);
                        changed = true;
                    }
                }
                changed
            }
        })
    }

    /// Restores the state before an operation, in one write. Only what the operation changed is reverted: changes
    /// merged in from another MyXterm since then stay. Refused ([`Error::Conflict`]) when one of them touched the
    /// same session.
    pub fn undo(&mut self, undo: Undo) -> Result<(), Error> {
        self.writable()?;
        let entries =
            jettyterm_paths::store::merge_keyed(&undo.after.0, &undo.entries, &self.entries, |e| {
                e.id.as_str()
            })
            .map_err(|ids| {
                Error::Conflict(format!(
                    "Can't undo: {} changed since, in another MyXterm window or by hand.",
                    self.names(&ids)
                ))
            })?;
        let folders = merge_folders(&undo.after.1, &undo.folders, &self.folders)?;
        let redo = (
            std::mem::replace(&mut self.entries, entries),
            std::mem::replace(&mut self.folders, folders),
        );
        self.revision = next_revision();
        if let Err(e) = self.save() {
            (self.entries, self.folders) = redo;
            self.adopt_disk();
            return Err(e);
        }
        Ok(())
    }

    /// Ids of every session in `path` and its sub-folders (for "Open all" and folder delete confirmation).
    pub fn in_folder(&self, path: &[String]) -> Vec<String> {
        self.entries
            .iter()
            .filter(|e| e.folder.starts_with(path))
            .map(|e| e.id.clone())
            .collect()
    }

    pub fn remove(&mut self, id: &str) -> Result<bool, Error> {
        self.writable()?;
        let before = self.entries.len();
        let snapshot = self.entries.clone();
        self.entries.retain(|e| e.id != id);
        let removed = self.entries.len() != before;
        if removed {
            self.revision = next_revision();
            if let Err(e) = self.save() {
                self.entries = snapshot;
                self.adopt_disk();
                return Err(e);
            }
        }
        Ok(removed)
    }

    /// Saves sessions and folders together, merging independent edits from other windows.
    pub fn save(&mut self) -> Result<(), Error> {
        self.writable()?;
        let path = self.path.clone();
        let mut merged = None;
        let mut clash = None;
        let mut folders = self.folders.clone();
        reconcile_folders(&self.entries, &mut folders);
        let result = jettyterm_paths::profile_db::update(&path, SESSION_STORE, |current| {
            let state = if let Some(bytes) = current {
                let file = parse_file(&path, bytes).map_err(|e| {
                    Error::Conflict(format!(
                        "Saved sessions could not be read ({e}). Nothing was saved."
                    ))
                })?;
                if file.version > STORE_VERSION {
                    return Err(Error::ReadOnly(path.clone()));
                }
                let (theirs, their_folders) = file_state(file);
                let entries = jettyterm_paths::store::merge_keyed(
                    &self.base.0, &self.entries, &theirs, |e| e.id.as_str(),
                )
                .map_err(|ids| {
                    clash = Some((theirs.clone(), their_folders.clone()));
                    Error::Conflict(format!(
                        "Not saved: {} was also changed in another MyXterm window. That version was kept.",
                        self.names(&ids)
                    ))
                })?;
                let mut folders = merge_folders(&self.base.1, &folders, &their_folders)
                    .inspect_err(|_| {
                        clash = Some((theirs.clone(), their_folders.clone()));
                    })?;
                reconcile_folders(&entries, &mut folders);
                (entries, folders)
            } else {
                (self.entries.clone(), folders)
            };
            let bytes = encode(&state.0, &state.1)
                .map_err(|e| Error::Parse(path.clone(), e.to_string()))?;
            merged = Some(state);
            Ok(bytes)
        });
        if let Err(e) = result {
            self.on_disk = clash;
            return Err(match e {
                Error::Io(_, source) => Error::Io(path, source),
                e => e,
            });
        }
        let (entries, folders) = merged.expect("committed session state");
        if entries != self.entries || folders != self.folders {
            self.entries = entries.clone();
            self.folders = folders.clone();
            self.revision = next_revision();
        }
        self.base = (entries, folders);
        Ok(())
    }

    /// After a refused save and its rollback: adopts the other window's state.
    fn adopt_disk(&mut self) {
        if let Some((entries, folders)) = self.on_disk.take() {
            self.base = (entries.clone(), folders.clone());
            self.entries = entries;
            self.folders = folders;
            self.revision = next_revision();
        }
    }

    /// "Session “a”, “b”" for a conflict message (ids of sessions gone here are named by id).
    fn names(&self, ids: &[String]) -> String {
        let list: Vec<String> = ids
            .iter()
            .take(3)
            .map(|id| {
                let name = self
                    .entries
                    .iter()
                    .chain(&self.base.0)
                    .find(|e| &e.id == id)
                    .map_or(id.as_str(), |e| e.name.as_str());
                format!("\u{201c}{name}\u{201d}")
            })
            .collect();
        let more = ids.len().saturating_sub(3);
        let s = if ids.len() == 1 {
            "session"
        } else {
            "sessions"
        };
        if more > 0 {
            format!("{s} {} and {more} more", list.join(", "))
        } else {
            format!("{s} {}", list.join(", "))
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(PathBuf::new(), e)
    }
}

fn parse_file(path: &Path, bytes: &[u8]) -> Result<File, Error> {
    serde_json::from_slice(bytes).map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))
}

fn file_state(mut file: File) -> (Vec<Entry>, Vec<FolderRecord>) {
    reconcile_folders(&file.sessions, &mut file.folders);
    (file.sessions, file.folders)
}

/// Keep identities for real folders and for every parent implied by a session or an explicit folder.
fn reconcile_folders(entries: &[Entry], folders: &mut Vec<FolderRecord>) {
    use std::collections::{BTreeMap, BTreeSet};
    let mut live = BTreeSet::new();
    for path in entries
        .iter()
        .map(|e| &e.folder)
        .chain(folders.iter().filter(|f| f.explicit).map(|f| &f.path))
    {
        for n in 1..=path.len() {
            live.insert(path[..n].to_vec());
        }
    }
    let mut existing: BTreeMap<_, _> = std::mem::take(folders)
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect();
    folders.extend(live.into_iter().map(|path| {
        existing.remove(&path).unwrap_or_else(|| FolderRecord {
            id: new_id(),
            explicit: false,
            path,
        })
    }));
}

fn merge_folders(
    base: &[FolderRecord],
    ours: &[FolderRecord],
    theirs: &[FolderRecord],
) -> Result<Vec<FolderRecord>, Error> {
    let conflict = || {
        Error::Conflict(
        "Not saved: the folder arrangement changed in another MyXterm window. That version was kept.".into(),
    )
    };
    let mut merged =
        jettyterm_paths::store::merge_keyed(base, ours, theirs, |folder| folder.id.as_str())
            .map_err(|_| conflict())?;
    // Two windows may independently add sessions to the same previously unseen folder.
    // Keep a single identity for that path, preferring the one already on disk.
    let saved_ids: std::collections::HashSet<_> = theirs.iter().map(|folder| &folder.id).collect();
    merged.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| saved_ids.contains(&b.id).cmp(&saved_ids.contains(&a.id)))
    });
    merged.dedup_by(|a, b| {
        if a.path == b.path {
            b.explicit |= a.explicit;
            true
        } else {
            false
        }
    });
    Ok(merged)
}

fn encode(entries: &[Entry], folders: &[FolderRecord]) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&File {
        version: STORE_VERSION,
        folders: folders.to_vec(),
        sessions: entries.to_vec(),
    })
}

/// A new saved-session entry (id assigned by [`Store::add`]).
pub fn entry(name: &str, host: &str, user: Option<&str>, port: Option<u16>) -> Entry {
    Entry {
        name: name.to_string(),
        host: host.to_string(),
        user: user.map(str::to_string),
        port,
        ..Entry::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(path: &Path) -> String {
        let bytes = jettyterm_paths::profile_db::read(path, SESSION_STORE)
            .expect("read database")
            .expect("session data");
        String::from_utf8(bytes).expect("JSON")
    }

    fn write_payload(path: &Path, bytes: &[u8]) {
        jettyterm_paths::profile_db::update::<std::io::Error>(path, SESSION_STORE, |_| {
            Ok(bytes.to_vec())
        })
        .expect("write database");
    }

    fn write_fixture(path: &Path, fixture: &str) {
        let data: toml::Value = toml::from_str(fixture).expect("test fixture");
        write_payload(path, &serde_json::to_vec(&data).expect("JSON fixture"));
    }

    fn path(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    fn store_with(name: &str, sessions: &[(&str, &[&str], Option<&str>)]) -> Store {
        let mut s = Store::load(tmp(name)).expect("load");
        for (n, folder, env) in sessions {
            let mut e = entry(n, "192.0.2.1", Some("ops"), None);
            e.folder = path(folder);
            e.environment = env.map(str::to_string);
            s.add(e).expect("add");
        }
        s
    }

    #[test]
    fn empty_folders_round_trip() {
        let mut s = store_with("folders-rt", &[("a", &["DC"], None)]);
        s.apply(Op::CreateFolder(path(&["Empty"]))).expect("create");
        s.apply(Op::CreateFolder(path(&["DC", "Racks"])))
            .expect("nested");
        let again = Store::load(s.path()).expect("reload");
        assert!(again.folders().contains(&path(&["Empty"])));
        assert!(again.folders().contains(&path(&["DC", "Racks"])));
        assert!(!again.read_only());
    }

    #[test]
    fn folder_ids_survive_rename_move_and_reopen() {
        let mut store = store_with("folder-ids", &[("one", &["Lab", "Nested"], None)]);
        let id = store
            .folders
            .iter()
            .find(|f| f.path == ["Lab", "Nested"])
            .unwrap()
            .id
            .clone();
        store
            .apply(Op::Batch(vec![
                Op::CreateFolder(path(&["Target"])),
                Op::RenameFolder {
                    path: path(&["Lab", "Nested"]),
                    name: "Renamed".into(),
                },
                Op::MoveFolder {
                    path: path(&["Lab", "Renamed"]),
                    parent: path(&["Target"]),
                },
            ]))
            .unwrap();
        let reopened = Store::load(store.path()).unwrap();
        let moved = reopened
            .folders
            .iter()
            .find(|f| f.path == ["Target", "Renamed"])
            .unwrap();
        assert_eq!(moved.id, id);
        assert_eq!(reopened.entries()[0].folder, moved.path);
    }

    #[test]
    fn legacy_sessions_do_not_enter_the_sqlite_profile() {
        let db = tmp("legacy-is-ignored");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let legacy = db.with_file_name("sessions.toml");
        let old = b"[[session]]\nid = 'old'\nname = 'old'\nhost = 'old.example'\n";
        std::fs::write(&legacy, old).unwrap();
        let mut store = Store::load(&db).unwrap();
        assert!(store.entries().is_empty());
        store.add(entry("new", "new.example", None, None)).unwrap();
        assert_eq!(Store::load(&db).unwrap().entries()[0].name, "new");
        assert_eq!(std::fs::read(&legacy).unwrap(), old);
        assert!(!db.with_file_name("sessions.toml.bak").exists());
    }

    #[test]
    fn bad_and_clashing_folder_names_are_refused_without_writing() {
        let mut s = store_with("folders-bad", &[("a", &["DC"], None)]);
        let before = payload(s.path());
        for bad in ["", "  ", "a/b", "..", "x\u{7}"] {
            assert!(
                matches!(
                    s.apply(Op::CreateFolder(path(&[bad]))),
                    Err(Error::Invalid(_))
                ),
                "{bad:?}"
            );
        }
        assert!(matches!(
            s.apply(Op::CreateFolder(path(&["DC"]))),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            s.apply(Op::CreateFolder(path(&["Nope", "Child"]))),
            Err(Error::Invalid(_))
        ));
        assert_eq!(payload(s.path()), before);
    }

    #[test]
    fn rename_never_merges_into_a_sibling() {
        let mut s = store_with("folders-merge", &[("a", &["A"], None), ("b", &["B"], None)]);
        let r = s.apply(Op::RenameFolder {
            path: path(&["A"]),
            name: "B".into(),
        });
        assert!(matches!(r, Err(Error::Invalid(_))), "{r:?}");
        assert_eq!(s.rename_folder(&path(&["A"]), "C").expect("rename"), 1);
        assert!(s.folders().contains(&path(&["C"])) && !s.folders().contains(&path(&["A"])));
    }

    #[test]
    fn a_move_changes_only_the_folder_and_writes_once() {
        let mut s = store_with(
            "folders-move",
            &[("a", &["A"], Some("prod")), ("b", &["A"], None)],
        );
        s.apply(Op::CreateFolder(path(&["B"]))).expect("create");
        let ids: Vec<String> = s.entries().iter().map(|e| e.id.clone()).collect();
        let before: Vec<Entry> = s.entries().to_vec();
        let pre_file = payload(s.path());
        s.apply(Op::Move {
            ids: ids.clone(),
            folder: path(&["B"]),
        })
        .expect("move");
        for (old, new) in before.iter().zip(s.entries()) {
            assert_eq!(new.folder, path(&["B"]));
            assert_eq!(
                Entry {
                    folder: old.folder.clone(),
                    ..new.clone()
                },
                *old,
                "only `folder` may change"
            );
        }
        assert_ne!(payload(s.path()), pre_file);
        assert_eq!(
            Store::load(s.path()).expect("reload").entries(),
            s.entries()
        );
    }

    #[test]
    fn placing_a_session_reorders_and_moves_it_in_one_persisted_change() {
        let mut s = store_with(
            "place-session",
            &[
                ("Alpha", &["Source"], None),
                ("Beta", &["Target"], None),
                ("Charlie", &["Target"], None),
            ],
        );
        let source = s
            .entries()
            .iter()
            .find(|e| e.name == "Alpha")
            .unwrap()
            .id
            .clone();
        let before = s
            .entries()
            .iter()
            .find(|e| e.name == "Charlie")
            .unwrap()
            .id
            .clone();
        let undo = s
            .apply(Op::PlaceSession {
                id: source.clone(),
                folder: path(&["Target"]),
                before: Some(before),
            })
            .expect("place")
            .expect("changed");

        let mut ordered: Vec<&Entry> = s
            .entries()
            .iter()
            .filter(|e| e.folder == path(&["Target"]))
            .collect();
        ordered.sort_by_key(|entry| entry.manual_order);
        assert_eq!(
            ordered.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["Beta", "Alpha", "Charlie"]
        );
        assert_eq!(
            ordered.iter().map(|e| e.manual_order).collect::<Vec<_>>(),
            [Some(0), Some(1), Some(2)]
        );
        let reloaded = Store::load(s.path()).expect("reload");
        assert_eq!(reloaded.get(&source).unwrap().folder, path(&["Target"]));
        assert_eq!(reloaded.get(&source).unwrap().manual_order, Some(1));

        s.undo(undo).expect("undo");
        assert_eq!(s.get(&source).unwrap().folder, path(&["Source"]));
        assert_eq!(s.get(&source).unwrap().manual_order, None);
    }

    #[test]
    fn placing_a_session_refuses_stale_targets_and_ignores_its_current_position() {
        let mut s = store_with(
            "place-session-boundaries",
            &[("Alpha", &["DC"], None), ("Beta", &["DC"], None)],
        );
        let alpha = s
            .entries()
            .iter()
            .find(|entry| entry.name == "Alpha")
            .unwrap()
            .id
            .clone();
        let beta = s
            .entries()
            .iter()
            .find(|entry| entry.name == "Beta")
            .unwrap()
            .id
            .clone();
        let unchanged = s.entries().to_vec();

        assert!(
            s.apply(Op::PlaceSession {
                id: alpha.clone(),
                folder: path(&["DC"]),
                before: Some(alpha.clone()),
            })
            .expect("same position")
            .is_none()
        );
        assert_eq!(s.entries(), unchanged);
        assert!(matches!(
            s.apply(Op::PlaceSession {
                id: alpha.clone(),
                folder: path(&["Missing"]),
                before: None,
            }),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            s.apply(Op::PlaceSession {
                id: alpha,
                folder: path(&["DC"]),
                before: Some("stale-session-id".into()),
            }),
            Err(Error::Invalid(_))
        ));
        assert_eq!(s.entries(), unchanged);
        assert!(s.get(&beta).is_some());
    }

    #[test]
    fn folders_move_ungroup_delete_and_undo_restores_everything() {
        let mut s = store_with(
            "folders-ops",
            &[
                ("a", &["DC", "Fw"], Some("prod")),
                ("b", &["DC"], None),
                ("c", &["Lab"], None),
            ],
        );
        s.apply(Op::CreateFolder(path(&["DC", "Fw", "Empty"])))
            .expect("create");
        // Into itself or a descendant: refused.
        assert!(matches!(
            s.apply(Op::MoveFolder {
                path: path(&["DC"]),
                parent: path(&["DC", "Fw"])
            }),
            Err(Error::Invalid(_))
        ));
        // Onto its own parent: nothing written.
        assert!(
            s.apply(Op::MoveFolder {
                path: path(&["DC", "Fw"]),
                parent: path(&["DC"])
            })
            .expect("noop")
            .is_none()
        );
        let original: Vec<Entry> = s.entries().to_vec();
        let original_folders = s.folders();
        let undo = s
            .apply(Op::MoveFolder {
                path: path(&["DC", "Fw"]),
                parent: path(&["Lab"]),
            })
            .expect("move")
            .expect("changed");
        assert!(s.folders().contains(&path(&["Lab", "Fw", "Empty"])));
        assert_eq!(
            s.get(&original[0].id).expect("a").folder,
            path(&["Lab", "Fw"])
        );
        s.undo(undo).expect("undo");
        assert_eq!(s.entries(), &original[..]);
        assert_eq!(s.folders(), original_folders);

        let undo = s
            .apply(Op::Ungroup(path(&["DC"])))
            .expect("ungroup")
            .expect("changed");
        assert_eq!(s.get(&original[0].id).expect("a").folder, path(&["Fw"]));
        assert_eq!(
            s.get(&original[1].id).expect("b").folder,
            Vec::<String>::new()
        );
        assert!(s.folders().contains(&path(&["Fw", "Empty"])));
        s.undo(undo).expect("undo");
        assert_eq!(s.entries(), &original[..]);

        let undo = s
            .apply(Op::DeleteFolder(path(&["DC"])))
            .expect("delete")
            .expect("changed");
        assert_eq!(s.entries().len(), 1);
        assert!(!s.folders().iter().any(|f| f.starts_with(&path(&["DC"]))));
        s.undo(undo).expect("undo");
        let reloaded = Store::load(s.path()).expect("reload");
        assert_eq!(
            reloaded.entries(),
            &original[..],
            "the reverted state persists"
        );
        assert_eq!(reloaded.folders(), original_folders);
    }

    #[test]
    fn a_batch_is_one_write_one_undo_and_all_or_nothing() {
        let mut s = store_with(
            "folders-batch",
            &[
                ("a", &["A"], None),
                ("b", &["B", "Fw"], None),
                ("c", &[], None),
            ],
        );
        s.apply(Op::CreateFolder(path(&["T"]))).expect("create");
        let original: Vec<Entry> = s.entries().to_vec();
        let pre_file = payload(s.path());
        let rev = s.revision();
        let undo = s
            .apply(Op::Batch(vec![
                Op::Move {
                    ids: vec![original[0].id.clone(), original[2].id.clone()],
                    folder: path(&["T"]),
                },
                Op::MoveFolder {
                    path: path(&["B", "Fw"]),
                    parent: path(&["T"]),
                },
            ]))
            .expect("batch")
            .expect("changed");
        assert_ne!(s.revision(), rev, "a change moves the revision");
        assert_eq!(
            s.get(&original[1].id).expect("b").folder,
            path(&["T", "Fw"])
        );
        assert_ne!(payload(s.path()), pre_file);
        assert_eq!(
            Store::load(s.path()).expect("reload").entries(),
            s.entries()
        );
        s.undo(undo).expect("undo");
        assert_eq!(s.entries(), &original[..]);
        // A refused part leaves everything as it was, in memory and on disk.
        let before = payload(s.path());
        let r = s.apply(Op::Batch(vec![
            Op::Move {
                ids: vec![original[0].id.clone()],
                folder: path(&["T"]),
            },
            Op::MoveFolder {
                path: path(&["B"]),
                parent: path(&["B", "Fw"]),
            },
        ]));
        assert!(matches!(r, Err(Error::Invalid(_))), "{r:?}");
        assert_eq!(s.entries(), &original[..]);
        assert_eq!(payload(s.path()), before);
        // Deleting sessions is undoable too.
        let undo = s
            .apply(Op::DeleteSessions(vec![original[2].id.clone()]))
            .expect("delete")
            .expect("changed");
        assert_eq!(s.entries().len(), 2);
        s.undo(undo).expect("undo");
        assert_eq!(s.entries(), &original[..]);
    }

    /// RC1 S12.02: renaming is an operation too, so ⌘Z right after F2 restores the old name (fails while F2 wrote
    /// through `update`, outside the undo history).
    #[test]
    fn renaming_a_session_is_one_undoable_operation() {
        let mut s = store_with("rename-undo", &[("a", &["A"], None), ("b", &[], None)]);
        let original: Vec<Entry> = s.entries().to_vec();
        let undo = s
            .apply(Op::RenameSession {
                id: original[0].id.clone(),
                name: "  renamed  ".into(),
            })
            .expect("rename")
            .expect("changed");
        assert_eq!(s.get(&original[0].id).expect("a").name, "renamed");
        assert_eq!(
            s.apply(Op::RenameSession {
                id: original[0].id.clone(),
                name: "renamed".into(),
            })
            .expect("same name")
            .map(|_| ()),
            None,
            "the same name writes nothing"
        );
        s.undo(undo).expect("undo the rename");
        assert_eq!(s.entries(), &original[..]);
        for (id, name) in [(original[0].id.as_str(), " "), ("gone", "x")] {
            let r = s.apply(Op::RenameSession {
                id: id.into(),
                name: name.into(),
            });
            assert!(matches!(r, Err(Error::Invalid(_))), "{r:?}");
        }
        assert_eq!(s.entries(), &original[..]);
    }

    #[test]
    fn ungroup_refuses_to_merge_a_sub_folder_into_a_same_named_sibling() {
        let mut s = store_with(
            "folders-ungroup-clash",
            &[("a", &["DC", "Fw"], None), ("b", &["Fw"], None)],
        );
        let before = payload(s.path());
        let r = s.apply(Op::Ungroup(path(&["DC"])));
        assert!(
            matches!(&r, Err(Error::Invalid(m)) if m.contains("Fw")),
            "{r:?}"
        );
        assert_eq!(payload(s.path()), before);
    }

    #[test]
    fn folders_lists_every_prefix_once_in_order() {
        let mut s = store_with(
            "folders-union",
            &[
                ("a", &["B", "x"], None),
                ("b", &["A"], None),
                ("c", &["B"], None),
            ],
        );
        s.apply(Op::CreateFolder(path(&["B", "x", "y"])))
            .expect("create");
        assert_eq!(
            s.folders(),
            vec![
                path(&["A"]),
                path(&["B"]),
                path(&["B", "x"]),
                path(&["B", "x", "y"])
            ]
        );
    }

    #[test]
    fn a_locked_store_refuses_every_change_and_writes_nothing() {
        let path = tmp("locked");
        let mut s = Store::load(&path).expect("load");
        s.lock("portable folder is read-only");
        assert_eq!(s.locked(), Some("portable folder is read-only"));
        assert!(!s.read_only(), "not the newer-file case");
        assert!(matches!(s.save(), Err(Error::Invalid(ref w)) if w.contains("read-only")));
        assert!(s.add(entry("y", "h", None, None)).is_err());
        assert!(!path.exists(), "nothing written");
    }

    #[test]
    fn a_newer_file_opens_read_only_and_is_never_written() {
        let p = tmp("folders-newer");
        std::fs::create_dir_all(p.parent().expect("dir")).expect("mkdir");
        let text = r#"{"version":99,"session":[{"id":"s-1","name":"x","host":"h"}]}"#;
        write_payload(&p, text.as_bytes());
        let mut s = Store::load(&p).expect("load");
        assert!(s.read_only());
        assert_eq!(s.entries().len(), 1);
        assert!(matches!(s.save(), Err(Error::ReadOnly(_))));
        assert!(matches!(
            s.apply(Op::CreateFolder(path(&["X"]))),
            Err(Error::ReadOnly(_))
        ));
        assert!(matches!(
            s.add(entry("y", "h", None, None)),
            Err(Error::ReadOnly(_))
        ));
        assert_eq!(payload(&p), text);
    }

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jettyterm-sessions-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(jettyterm_paths::profile_db::FILE_NAME)
    }

    #[test]
    fn x11_modes_load_old_files_and_write_minimal_keys() {
        // Old files: `x11 = true` is untrusted forwarding.
        let o: SshOptions = toml::from_str("x11 = true").expect("parse");
        assert_eq!(o.x11_mode(), X11Forward::Untrusted);
        assert_eq!(SshOptions::default().x11_mode(), X11Forward::Off);
        let o: SshOptions = toml::from_str("x11_trusted = true").expect("parse");
        assert_eq!(o.x11_mode(), X11Forward::Off, "trusted without x11 is off");
        let mut o = SshOptions::default();
        o.set_x11_mode(X11Forward::Untrusted);
        let text = toml::to_string(&o).unwrap();
        assert!(
            text.contains("x11 = true") && !text.contains("x11_trusted"),
            "{text}"
        );
        o.set_x11_mode(X11Forward::Trusted);
        let text = toml::to_string(&o).unwrap();
        assert!(text.contains("x11_trusted = true"), "{text}");
        let back: SshOptions = toml::from_str(&text).unwrap();
        assert_eq!(back.x11_mode(), X11Forward::Trusted);
        o.set_x11_mode(X11Forward::Off);
        assert!(o.is_default());
    }

    #[test]
    fn jump_references_round_trip_without_changing_legacy_entries() {
        let mut e = entry("db", "db.example", None, None);
        e.jump = Some("edge,ops@inner".into());
        let legacy = serde_json::to_string(&e).unwrap();
        assert!(!legacy.contains("jump_refs"));
        e = serde_json::from_str(&legacy).unwrap();
        assert!(e.ssh.jump_refs.is_empty());
        e.ssh.jump_refs = vec![None, Some("inner-id".into())];
        let mut store = Store::load(tmp("jump-refs")).unwrap();
        let id = store.add(e.clone()).unwrap();
        let reloaded = Store::load(store.path()).unwrap();
        let restored = reloaded.get(&id).unwrap();
        assert_eq!(restored.jump, e.jump);
        assert_eq!(restored.ssh.jump_refs, e.ssh.jump_refs);
    }

    #[test]
    fn ssh_engine_defaults_per_platform_and_is_written_only_when_chosen() {
        assert_eq!(SshOptions::default().engine, Engine::platform_default());
        assert_eq!(
            Engine::platform_default(),
            if cfg!(windows) {
                Engine::Builtin
            } else {
                Engine::System
            }
        );
        // Old files have no `engine`: they get this platform's default.
        let o: SshOptions = toml::from_str("compression = true").expect("parse");
        assert_eq!(o.engine, Engine::platform_default());
        assert!(
            !toml::to_string(&SshOptions::default())
                .unwrap()
                .contains("engine")
        );
        let other = if cfg!(windows) {
            Engine::System
        } else {
            Engine::Builtin
        };
        let o = SshOptions {
            engine: other,
            ..SshOptions::default()
        };
        let text = toml::to_string(&o).unwrap();
        assert!(!o.is_default());
        let back: SshOptions = toml::from_str(&text).expect("reparse");
        assert_eq!(back.engine, other);
        assert!(toml::from_str::<SshOptions>("engine = \"putty\"").is_err());
    }

    #[test]
    fn missing_file_is_empty_and_add_round_trips() {
        let p = tmp("roundtrip");
        let mut s = Store::load(&p).expect("load");
        assert!(s.entries().is_empty());
        let mut e = entry("fw-edge-01", "10.20.0.1", Some("admin"), Some(2222));
        e.folder = vec!["DC-East".into(), "Firewalls".into()];
        e.environment = Some("prod".into());
        let id = s.add(e).expect("add");
        let s2 = Store::load(&p).expect("reload");
        assert_eq!(s2.entries().len(), 1);
        assert_eq!(s2.entries()[0].id, id);
        assert_eq!(s2.entries()[0].label(), "admin@10.20.0.1:2222");
        assert_eq!(s2.entries()[0].folder, vec!["DC-East", "Firewalls"]);
        assert!(
            std::fs::read(&p)
                .expect("read")
                .starts_with(b"SQLite format 3\0")
        );
    }

    #[test]
    fn setting_a_tag_replaces_membership_and_can_be_undone() {
        let path = tmp("tag-operations");
        let mut store = Store::load(&path).unwrap();
        store.apply(Op::CreateFolder(vec!["Empty".into()])).unwrap();
        let mut e = entry("host", "192.0.2.9", None, None);
        e.folder = vec!["Region".into(), "VPN".into()];
        e.environment = Some("prod".into());
        let id = store.add(e).unwrap();
        let add = || Op::TagSession {
            id: id.clone(),
            tag: "Backup".into(),
            add: true,
        };
        let undo = store.apply(add()).unwrap().unwrap();
        assert!(store.apply(add()).unwrap().is_none());
        store.undo(undo).unwrap();
        assert_eq!(store.get(&id).unwrap().folder, ["Region", "VPN"]);
        store.apply(add()).unwrap();
        assert_eq!(store.get(&id).unwrap().tag_names(), ["Backup"]);
        assert!(!store.get(&id).unwrap().is_prod());
        for (old, new) in [("Backup", Some("Private")), ("Private", None)] {
            store
                .apply(Op::ReplaceTag {
                    old: old.into(),
                    new: new.map(str::to_owned),
                })
                .unwrap();
        }
        let store = Store::load(&path).unwrap();
        assert_eq!(store.entries().len(), 1);
        let e = store.get(&id).unwrap();
        assert!(e.tag_names().is_empty());
        assert!(!e.is_prod());
        assert!(e.folder.is_empty());
        assert_eq!(store.folders(), vec![vec![String::from("Empty")]]);
    }

    #[test]
    fn legacy_tags_resolve_to_one_and_round_trip() {
        let _guard = env_labels::test_lock();
        let mut e = entry("edge", "192.0.2.7", None, None);
        e.folder = vec!["East".into(), "Live".into()];
        e.environment = Some("lab".into());
        let legacy = serde_json::to_value(&e).unwrap();
        assert!(legacy.get("tags").is_none());
        let mut e: Entry = serde_json::from_value(legacy).unwrap();
        assert!(e.tags.is_empty());
        assert!(e.is_prod());
        e.tags = vec![" east ".into(), " ".into(), "Backup".into()];
        assert_eq!(e.tag_names(), ["Live"]);
        e.set_tags(vec![
            " Backup ".into(),
            "dev".into(),
            "live".into(),
            "backup".into(),
        ]);
        assert!(e.folder.is_empty());
        assert_eq!(e.environment.as_deref(), Some("live"));
        let p = tmp("tags");
        Store::load(&p).unwrap().add(e).unwrap();
        let store = Store::load(&p).unwrap();
        let mut e = store.entries()[0].clone();
        assert_eq!(e.tags, ["live"]);
        assert!(!e.matches("backup"));
        e.environment = Some("dev".into());
        assert!(e.is_prod());
        e.set_tags(vec!["East".into(), "dev".into()]);
        assert_eq!(e.environment.as_deref(), Some("dev"));
        assert!(!e.is_prod());
        e.set_tags(vec!["East".into(), "West".into()]);
        assert_eq!(e.environment.as_deref(), Some("East"));
        e.set_tags(vec![]);
        assert!(e.environment.is_none());
    }

    /// SESS-002: a custom environment is saved and loaded exactly as typed (case and inner characters kept), and one
    /// named like production comes back PROD.
    #[test]
    fn custom_environments_round_trip_as_typed() {
        let p = tmp("custom-env");
        let mut s = Store::load(&p).expect("load");
        let mut ids = Vec::new();
        for env in ["QA-2", "dr site", "live"] {
            let mut e = entry(env, "192.0.2.7", None, None);
            e.environment = Some(env.into());
            ids.push((s.add(e).expect("add"), env));
        }
        let s2 = Store::load(&p).expect("reload");
        for (id, env) in ids {
            let e = s2.entries().iter().find(|e| e.id == id).expect("saved");
            assert_eq!(e.environment.as_deref(), Some(env));
            assert_eq!(e.is_prod(), env == "live", "{env}");
        }
    }

    #[test]
    fn damaged_file_is_an_error_not_silently_replaced() {
        let p = tmp("damaged");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        write_payload(&p, b"invalid JSON");
        assert!(matches!(Store::load(&p), Err(Error::Parse(..))));
        assert_eq!(payload(&p), "invalid JSON");
    }

    #[test]
    fn remove_persists() {
        let p = tmp("remove");
        let mut s = Store::load(&p).expect("load");
        let a = s.add(entry("a", "host-a", None, None)).expect("add");
        s.add(entry("b", "host-b", None, None)).expect("add");
        assert!(s.remove(&a).expect("remove"));
        assert_eq!(Store::load(&p).expect("reload").entries().len(), 1);
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn import_keeps_ids_and_is_idempotent() {
        let p = tmp("import");
        let mut s = Store::load(&p).expect("load");
        let mut a = entry("a", "host-a", None, None);
        a.id = "moba:1".into();
        let mut b = entry("b", "host-b", None, None);
        b.id = "moba:2".into();
        assert_eq!(
            s.import(vec![a.clone(), b.clone()]).expect("import"),
            (2, 0)
        );
        assert_eq!(s.import(vec![a, b]).expect("re-import"), (0, 2));
        assert_eq!(Store::load(&p).expect("reload").entries().len(), 2);
    }

    /// RC1 S12.01: the summary before an import is saved: what would be added, what is already there (also twice in
    /// one file), how many log settings would be reset and which folders the new sessions go in. Nothing is written.
    #[test]
    fn an_import_preview_counts_without_writing() {
        let p = tmp("import-preview");
        let mut s = Store::load(&p).expect("load");
        let mut old = entry("old", "host-o", None, None);
        old.id = "moba:0".into();
        s.import(vec![old.clone()]).expect("import");
        let before = payload(&p);
        let mut a = entry("a", "host-a", None, None);
        a.id = "moba:1".into();
        a.folder = path(&["DC", "Core"]);
        a.log.folder = Some("~/.ssh".into());
        let mut b = entry("b", "host-b", None, None);
        b.id = "moba:2".into();
        b.folder = path(&["DC", "Core"]);
        let mut c = entry("c", "host-c", None, None);
        c.id = "moba:3".into();
        c.folder = path(&["Lab"]);
        let top = entry("top", "host-t", None, None);
        let batch = vec![old, a.clone(), b, c, top, a];
        let preview = s.import_preview(&batch);
        assert_eq!(
            preview.counts,
            Imported {
                added: 4,
                duplicates: 2,
                log_reset: 1
            }
        );
        assert_eq!(preview.folders, [path(&["DC", "Core"]), path(&["Lab"])]);
        assert_eq!(payload(&p), before);
        assert_eq!(s.entries().len(), 1);
        let done = s.import_counting(batch).expect("import");
        assert_eq!(
            (done.added, done.duplicates),
            (preview.counts.added, preview.counts.duplicates)
        );
    }

    #[test]
    fn update_duplicate_and_folder_ops() {
        let p = tmp("folders");
        let mut s = Store::load(&p).expect("load");
        let mut a = entry("a", "host-a", None, None);
        a.folder = vec!["DC".into(), "FW".into()];
        let a = s.add(a).expect("add");
        let mut b = entry("b", "host-b", None, None);
        b.folder = vec!["DC".into()];
        let b = s.add(b).expect("add");
        assert_eq!(
            s.folders(),
            vec![vec!["DC".to_string()], vec!["DC".into(), "FW".into()]]
        );

        let mut e = s.get(&a).cloned().expect("get");
        e.ssh.compression = true;
        e.credential = Some("cred-1".into());
        assert!(s.update(e).expect("update"));
        let c = s.duplicate(&a).expect("dup").expect("id");
        assert_eq!(s.get(&c).expect("copy").name, "a (copy)");
        assert!(s.get(&c).expect("copy").ssh.compression);

        assert_eq!(s.rename_folder(&["DC".into()], "East").expect("rename"), 3);
        assert_eq!(s.in_folder(&["East".into(), "FW".into()]).len(), 2);
        assert_eq!(s.move_to(std::slice::from_ref(&b), &[]).expect("move"), 1);

        let r = Store::load(&p).expect("reload");
        assert!(r.get(&b).expect("b").folder.is_empty());
        assert_eq!(r.get(&a).expect("a").credential.as_deref(), Some("cred-1"));
        let text = payload(&p);
        assert!(text.contains("\"compression\":true"));
        assert!(!text.contains("x11"), "defaults are not written");
        assert!(!text.contains("kind"), "ssh is the default kind");
    }

    #[test]
    fn v1_files_without_new_fields_still_load() {
        let p = tmp("v1");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        write_fixture(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\n",
        );
        let s = Store::load(&p).expect("load");
        assert_eq!(s.entries()[0].kind, Kind::Ssh);
        assert!(s.entries()[0].ssh.is_default());
    }

    #[test]
    fn serial_and_telnet_round_trip_and_stay_clean() {
        let p = tmp("serial-telnet");
        let mut s = Store::load(&p).expect("load");
        let mut ser = entry("core-sw console", "", None, None);
        ser.kind = Kind::Serial;
        ser.serial.port = "/dev/cu.usbserial-1410".into();
        let ser_id = s.add(ser).expect("add");
        let mut fast = entry("lab-router console", "", None, None);
        fast.kind = Kind::Serial;
        fast.serial = SerialOptions {
            port: "COM3".into(),
            baud: 115_200,
            data_bits: 7,
            parity: Parity::Even,
            stop_bits: 2,
            flow: Flow::RtsCts,
            break_ms: Some(500),
        };
        let fast_id = s.add(fast.clone()).expect("add");
        let mut tel = entry("term-server", "ts1.lab.example", None, None);
        tel.kind = Kind::Telnet;
        let tel_id = s.add(tel).expect("add");

        let text = payload(&p);
        assert!(text.contains("\"kind\":\"serial\""));
        assert!(text.contains("\"kind\":\"telnet\""));
        assert!(text.contains("\"port\":\"/dev/cu.usbserial-1410\""));
        // Defaults (9600 8N1, no flow) are not written for the first serial session.
        let data: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let serial = &data["session"][0]["serial"];
        assert!(serial.get("baud").is_none() && serial.get("parity").is_none());
        assert!(text.contains("\"baud\":115200") && text.contains("\"flow\":\"rts_cts\""));
        assert!(text.contains("\"parity\":\"even\""));

        let r = Store::load(&p).expect("reload");
        let ser = r.get(&ser_id).expect("serial");
        assert_eq!(ser.kind, Kind::Serial);
        assert!(ser.serial.port.ends_with("usbserial-1410"));
        assert_eq!(ser.label(), "/dev/cu.usbserial-1410 · 9600 8N1");
        let fast2 = r.get(&fast_id).expect("fast");
        assert_eq!(fast2.serial, fast.serial);
        assert_eq!(fast2.label(), "COM3 · 115200 7E2 RTS/CTS");
        let tel = r.get(&tel_id).expect("telnet");
        assert_eq!(tel.kind, Kind::Telnet);
        assert_eq!(tel.port, None);
        assert_eq!(tel.label(), "telnet ts1.lab.example:23");
        let mut tel2 = tel.clone();
        tel2.port = Some(2001);
        assert_eq!(tel2.label(), "telnet ts1.lab.example:2001");
        assert!(r.get(&ser_id).expect("s").matches("usbserial"));
    }

    #[test]
    fn desktop_mosh_and_shell_fields_round_trip_and_stay_clean() {
        let p = tmp("desktop-mosh-shell");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("jump-win", "win01.lab.example", Some("ops"), None);
        rdp.kind = Kind::Rdp;
        rdp.desktop.tunnel_via = Some("s-bastion".into());
        rdp.desktop.fullscreen = true;
        let rdp_id = s.add(rdp).expect("add");
        let mut vnc = entry("kvm", "192.0.2.30", None, Some(5901));
        vnc.kind = Kind::Vnc;
        let vnc_id = s.add(vnc).expect("add");
        let mut mosh = entry("roam", "dev.example", Some("me"), Some(2222));
        mosh.kind = Kind::Mosh;
        let mosh_id = s.add(mosh).expect("add");
        let mut fish = entry("fish", "", None, None);
        fish.kind = Kind::Local;
        fish.shell = Some("/opt/homebrew/bin/fish".into());
        let fish_id = s.add(fish).expect("add");
        let mut wsl = entry("ubuntu", "", None, None);
        wsl.kind = Kind::Local;
        wsl.wsl_distro = Some("Ubuntu-24.04".into());
        wsl.working_dir = Some("~/src".into());
        let wsl_id = s.add(wsl).expect("add");

        let text = payload(&p);
        assert!(text.contains("\"kind\":\"rdp\"") && text.contains("\"kind\":\"vnc\""));
        assert!(text.contains("\"kind\":\"mosh\""));
        assert!(text.contains("\"tunnel_via\":\"s-bastion\""));
        assert!(!text.contains("cert_tofu"), "defaults are not written");
        assert!(
            !text
                .lines()
                .any(|l| l.to_lowercase().starts_with("password")),
            "{text}"
        );

        let r = Store::load(&p).expect("reload");
        let rdp = r.get(&rdp_id).expect("rdp");
        assert_eq!(rdp.kind, Kind::Rdp);
        assert!(rdp.desktop.fullscreen && !rdp.desktop.cert_tofu);
        assert!(rdp.desktop.embed.is_none() && rdp.desktop.nla == RdpNla::Prefer);
        assert!(!text.contains("embed") && !text.contains("nla"));
        assert_eq!(rdp.label(), "rdp ops@win01.lab.example:3389 · via SSH");
        assert_eq!(r.get(&vnc_id).expect("vnc").label(), "vnc 192.0.2.30:5901");
        assert_eq!(
            r.get(&mosh_id).expect("mosh").label(),
            "mosh me@dev.example:2222"
        );
        assert_eq!(r.get(&fish_id).expect("fish").label(), "fish");
        assert_eq!(
            r.get(&wsl_id).expect("wsl").label(),
            "WSL Ubuntu-24.04 · ~/src"
        );
        assert!(Kind::Rdp.is_remote_desktop() && !Kind::Mosh.is_remote_desktop());
    }

    #[test]
    fn rdp_tab_options_round_trip() {
        let p = tmp("rdp-embed");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("win", "win02.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        rdp.desktop.embed = Some(false);
        rdp.desktop.nla = RdpNla::Require;
        rdp.desktop.legacy_graphics = true;
        let id = s.add(rdp).expect("add");
        let text = payload(&p);
        assert!(text.contains("\"embed\":false") && text.contains("\"nla\":\"require\""));
        assert!(text.contains("\"legacy_graphics\":true"));
        let r = Store::load(&p).expect("reload");
        let d = &r.get(&id).expect("rdp").desktop;
        assert_eq!(d.embed, Some(false));
        assert_eq!(d.nla, RdpNla::Require);
        assert!(d.legacy_graphics);
    }

    #[test]
    fn rdp_legacy_round_trips_and_is_absent_by_default() {
        let p = tmp("rdp-legacy");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("win", "win.example", None, None);
        rdp.kind = Kind::Rdp;
        rdp.desktop.embed = Some(true);
        let plain = s.add(rdp.clone()).expect("add default");
        assert!(!payload(&p).contains("rdp_legacy"));

        rdp.desktop.rdp_legacy = true;
        let id = s.add(rdp).expect("add legacy");
        assert!(payload(&p).contains("\"rdp_legacy\":true"));
        let mut r = Store::load(&p).expect("reload");
        assert!(!r.get(&plain).expect("default").desktop.rdp_legacy);
        let mut saved = r.get(&id).expect("legacy").clone();
        assert!(saved.desktop.rdp_legacy);
        assert_eq!(saved.desktop.nla, RdpNla::Prefer);
        saved.desktop.rdp_legacy = false;
        assert!(r.update(saved).expect("clear legacy"));
        assert!(!payload(&p).contains("rdp_legacy"));
    }

    /// PROTO-004: `require_tls` is written only when ticked and reads back.
    #[test]
    fn vnc_require_tls_round_trips_and_is_absent_by_default() {
        let p = tmp("vnc-require-tls");
        let mut s = Store::load(&p).expect("load");
        let mut vnc = entry("vm", "vm01.lab.example", None, None);
        vnc.kind = Kind::Vnc;
        let plain = s.add(vnc.clone()).expect("add");
        assert!(!payload(&p).contains("require_tls"));
        vnc.desktop.require_tls = true;
        let id = s.add(vnc).expect("add");
        assert!(payload(&p).contains("\"require_tls\":true"));
        let r = Store::load(&p).expect("reload");
        assert!(r.get(&id).expect("vnc").desktop.require_tls);
        assert!(!r.get(&plain).expect("vnc").desktop.require_tls);
    }

    /// RDP_TLS_GFX_R1 A-5: the old key still loads (as the default it meant) and is gone after the next write; with
    /// both keys the explicit `nla` wins.
    #[test]
    fn the_old_tls_without_nla_key_migrates() {
        let p = tmp("rdp-legacy-nla");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        write_fixture(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h.example\"\nkind = \"rdp\"\n\
             [session.desktop]\ntls_without_nla = true\n\n\
             [[session]]\nid = \"s-2\"\nname = \"y\"\nhost = \"h.example\"\nkind = \"rdp\"\n\
             [session.desktop]\ntls_without_nla = true\nnla = \"require\"\n",
        );
        let mut s = Store::load(&p).expect("load");
        assert_eq!(s.get("s-1").expect("s-1").desktop.nla, RdpNla::Prefer);
        assert!(s.get("s-1").expect("s-1").desktop.is_default());
        assert_eq!(s.get("s-2").expect("s-2").desktop.nla, RdpNla::Require);
        let e = s.get("s-1").cloned().expect("s-1");
        s.update(e).expect("rewrite");
        let text = payload(&p);
        assert!(!text.contains("tls_without_nla"), "{text}");
        assert!(!text.contains("rdp_legacy"), "{text}");
        assert!(text.contains("\"nla\":\"require\""), "{text}");
        // Unknown keys are still refused.
        write_fixture(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\nkind = \"rdp\"\n\
             [session.desktop]\nnla_please = true\n",
        );
        assert!(Store::load(&p).is_err());
    }

    #[test]
    fn a_partial_serial_table_fills_in_defaults() {
        let p = tmp("serial-partial");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        write_fixture(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"\"\nkind = \"serial\"\n[session.serial]\nport = \"COM7\"\nbaud = 19200\n",
        );
        let s = Store::load(&p).expect("load");
        let e = &s.entries()[0];
        assert_eq!(e.serial.baud, 19200);
        assert_eq!((e.serial.data_bits, e.serial.stop_bits), (8, 1));
        assert_eq!(e.label(), "COM7 · 19200 8N1");
    }

    #[test]
    fn filter_matches_all_words_anywhere() {
        let mut e = entry("core-sw-2", "10.0.0.2", Some("ops"), None);
        e.folder = vec!["DC-West".into()];
        e.environment = Some("staging".into());
        assert!(e.matches(""));
        assert!(e.matches("core"));
        assert!(e.matches("west ops"));
        assert!(e.matches("STAGING"));
        assert!(!e.matches("east"));
    }

    #[test]
    fn proxy_settings_round_trip_and_old_files_load() {
        let mut e = entry("db", "db.example", Some("ops"), None);
        e.ssh.proxy = Some(Proxy {
            kind: ProxyKind::Socks5,
            host: "proxy.corp".into(),
            port: 1080,
            username: Some("ana".into()),
            credential: Some("c-1".into()),
        });
        let file = File {
            version: 1,
            folders: Vec::new(),
            sessions: vec![e.clone()],
        };
        let text = toml::to_string(&file).expect("serialise");
        assert!(text.contains("kind = \"socks5\""), "{text}");
        assert!(!text.contains("proxy_command"), "empty argv is not written");
        let back: File = toml::from_str(&text).expect("reparse");
        assert_eq!(back.sessions[0].ssh, e.ssh);

        let mut c = entry("ssm", "i-0abc", Some("ec2-user"), None);
        c.ssh.proxy_command = vec![
            "aws".into(),
            "ssm".into(),
            "start-session".into(),
            "--target".into(),
            "%h".into(),
            "a b; $(x)".into(),
        ];
        let text = toml::to_string(&File {
            version: 1,
            folders: Vec::new(),
            sessions: vec![c.clone()],
        })
        .expect("serialise");
        let back: File = toml::from_str(&text).expect("reparse");
        assert_eq!(back.sessions[0].ssh.proxy_command, c.ssh.proxy_command);

        // A file written before SSH-010 has neither field.
        let old: File =
            toml::from_str("[[session]]\nid = \"s\"\nname = \"x\"\nhost = \"h\"\n[session.ssh]\ncompression = true\n")
                .expect("old file");
        assert!(old.sessions[0].ssh.proxy.is_none());
        assert!(old.sessions[0].ssh.proxy_command.is_empty());
        assert!(toml::from_str::<Proxy>("kind = \"socks4\"\nhost = \"h\"\nport = 1").is_err());
    }

    #[test]
    fn proxy_validation() {
        let ok = Proxy {
            kind: ProxyKind::Http,
            host: "10.0.0.5".into(),
            port: 3128,
            username: None,
            credential: None,
        };
        assert!(ok.validate().is_ok());
        let bad = |f: &dyn Fn(&mut Proxy)| {
            let mut p = ok.clone();
            f(&mut p);
            p.validate().is_err()
        };
        assert!(bad(&|p| p.host = String::new()));
        assert!(bad(&|p| p.host = "-oProxyCommand=x".into()));
        assert!(bad(&|p| p.host = "a b".into()));
        assert!(bad(&|p| p.host = "$(id)".into()));
        assert!(bad(&|p| p.host = "h%h".into()));
        assert!(bad(&|p| p.port = 0));
        assert!(bad(&|p| p.username = Some("a:b".into())));
        assert!(bad(&|p| p.username = Some("a\nb".into())));
        assert!(bad(&|p| p.username = Some("-l".into())));

        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(
            validate_proxy_command(&v(&["aws", "ssm", "start-session", "--target", "%h"])).is_ok()
        );
        assert!(validate_proxy_command(&v(&["/opt/bin/nc", "%h", "%p"])).is_ok());
        assert!(validate_proxy_command(&v(&["C:\\Tools\\plink.exe", "-nc", "%h:%p"])).is_ok());
        for argv in [
            v(&[]),
            v(&["-oProxyCommand=evil"]),
            v(&["bin/nc"]),
            v(&["nc host"]),
            v(&["nc", "a\nb"]),
            v(&["nc", "%C"]),
            v(&["nc", "50%"]),
        ] {
            assert!(validate_proxy_command(&argv).is_err(), "{argv:?}");
        }
        let mut o = SshOptions {
            proxy: Some(ok),
            proxy_command: v(&["nc", "%h", "%p"]),
            ..SshOptions::default()
        };
        assert!(o.validate_proxy().is_err(), "both at once");
        o.proxy = None;
        assert!(o.validate_proxy().is_ok());
    }

    /// TERM-014 per-session logging: files from before `[session.log]` load as "follow app settings"; a session with
    /// overrides round-trips; default settings write no table.
    #[test]
    fn log_options_round_trip_and_old_files_follow_the_app() {
        let p = tmp("log-options");
        std::fs::create_dir_all(p.parent().expect("dir")).expect("mkdir");
        write_fixture(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\n",
        );
        let mut s = Store::load(&p).expect("old file loads");
        assert_eq!(s.entries()[0].log, LogOptions::default());
        assert_eq!(s.entries()[0].log.mode, LogMode::Follow);
        let mut e = entry("core1", "core1.example.test", None, None);
        e.log = LogOptions {
            mode: LogMode::Always,
            folder: Some("DC-East".into()),
            template: Some("{host}.log".into()),
            if_exists: Some(LogIfExists::Append),
            format: Some(LogFormat::Raw),
            timestamps: Some(LogStamps::Utc),
        };
        let id = s.add(e.clone()).expect("add");
        let text = payload(&p);
        assert!(text.contains("\"log\":"), "{text}");
        assert!(text.contains("\"mode\":\"always\"") && text.contains("\"if_exists\":\"append\""));
        let first = &text[..text.find("core1").expect("core1")];
        assert!(
            !first.contains("\"log\":"),
            "no table for a default entry: {first}"
        );
        let back = Store::load(&p).expect("reload");
        assert_eq!(back.get(&id).expect("entry").log, e.log);
    }

    /// SESSION_LOGGING_R1 M5: an unknown value fails the load like an unknown field, never silently "follow".
    #[test]
    fn an_unknown_log_mode_fails_the_load() {
        let p = tmp("log-unknown");
        std::fs::create_dir_all(p.parent().expect("dir")).expect("mkdir");
        write_fixture(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\n[session.log]\nmode = \"sometimes\"\n",
        );
        assert!(matches!(Store::load(&p), Err(Error::Parse(..))));
        write_fixture(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\n[session.log]\nif_exists = \"overwrite\"\n",
        );
        assert!(
            matches!(Store::load(&p), Err(Error::Parse(..))),
            "there is no overwrite"
        );
    }

    /// SESSION_LOGGING_R1 M1.3: an imported entry can't send a log outside the app's log folder or append to a file.
    #[test]
    fn imports_drop_absolute_log_folders_and_append() {
        let p = tmp("log-import");
        let mut s = Store::load(&p).expect("load");
        let mut evil = entry("evil", "h.example.test", None, None);
        evil.log = LogOptions {
            mode: LogMode::Always,
            folder: Some("~/.ssh".into()),
            template: Some("authorized_keys".into()),
            if_exists: Some(LogIfExists::Append),
            format: Some(LogFormat::Raw),
            timestamps: None,
        };
        let mut fine = entry("fine", "h2.example.test", None, None);
        fine.log.folder = Some("Lab/Core".into());
        let mut win = entry("win", "h3.example.test", None, None);
        win.log.folder = Some("C:\\Users\\x\\Startup".into());
        let r = s.import_counting(vec![evil, fine, win]).expect("import");
        assert_eq!((r.added, r.log_reset), (3, 2));
        let got = |n: &str| {
            s.entries()
                .iter()
                .find(|e| e.name == n)
                .expect(n)
                .log
                .clone()
        };
        let evil = got("evil");
        assert_eq!(evil.folder, None);
        assert_eq!(evil.if_exists, None);
        assert_eq!(evil.mode, LogMode::Always, "the rest stays");
        assert_eq!(got("fine").folder.as_deref(), Some("Lab/Core"));
        assert_eq!(got("win").folder, None);
        for f in ["/etc", "~/x", "\\\\server\\share", "D:logs", "C:\\x"] {
            let o = LogOptions {
                folder: Some(f.into()),
                ..LogOptions::default()
            };
            assert!(o.folder_is_absolute(), "{f}");
        }
        assert!(
            !LogOptions {
                folder: Some("DC-East/Core".into()),
                ..LogOptions::default()
            }
            .folder_is_absolute()
        );
    }

    // ---------- F-SEC-1: two MyXterm windows (two processes) on one profile database ----------

    fn named(s: &Store, name: &str) -> Entry {
        s.entries()
            .iter()
            .find(|e| e.name == name)
            .cloned()
            .expect(name)
    }

    #[test]
    fn two_windows_adding_and_editing_different_sessions_lose_nothing() {
        let mut a = store_with("two-windows", &[("one", &[], None), ("two", &[], None)]);
        let mut b = Store::load(a.path()).expect("second window");
        a.add(entry("from-a", "192.0.2.2", None, None))
            .expect("a adds");
        // B saves after A without having seen A's change: A's session must survive.
        b.add(entry("from-b", "192.0.2.3", None, None))
            .expect("b adds");
        let mut one = named(&b, "one");
        one.host = "192.0.2.10".into();
        b.update(one).expect("b edits one");
        let mut two = named(&a, "two");
        two.port = Some(2222);
        a.update(two).expect("a edits two (merging b's changes)");
        b.apply(Op::CreateFolder(path(&["From B"])))
            .expect("b folder");
        let disk = Store::load(a.path()).expect("reload");
        let names: Vec<&str> = disk.entries().iter().map(|e| e.name.as_str()).collect();
        for n in ["one", "two", "from-a", "from-b"] {
            assert!(names.contains(&n), "{n} lost: {names:?}");
        }
        assert_eq!(named(&disk, "one").host, "192.0.2.10");
        assert_eq!(named(&disk, "two").port, Some(2222));
        assert!(disk.folders().contains(&path(&["From B"])));
        // The window that merged shows the other's changes too.
        assert!(b.entries().iter().any(|e| e.name == "from-a"));
        assert_eq!(named(&b, "two").port, Some(2222));
    }

    #[test]
    fn the_same_session_edited_in_two_windows_is_refused_not_overwritten() {
        let mut a = store_with(
            "two-windows-clash",
            &[("one", &[], None), ("two", &[], None)],
        );
        let mut b = Store::load(a.path()).expect("second window");
        let mut x = named(&a, "one");
        x.host = "192.0.2.20".into();
        a.update(x).expect("a edits");
        let mut y = named(&b, "one");
        y.host = "192.0.2.30".into();
        let e = b
            .update(y.clone())
            .expect_err("b's clashing edit is refused");
        assert!(
            matches!(e, Error::Conflict(ref m) if m.contains("one")),
            "{e}"
        );
        assert_eq!(
            named(&Store::load(a.path()).expect("reload"), "one").host,
            "192.0.2.20"
        );
        // B now shows the file as it is (A's version), so making the change again works and is deliberate.
        assert_eq!(named(&b, "one").host, "192.0.2.20");
        b.update(y).expect("again, on top of a's version");
        assert_eq!(
            named(&Store::load(a.path()).expect("reload"), "one").host,
            "192.0.2.30"
        );
        // A deleting a session B just edited is refused as well, and A then shows B's edit.
        let e = a
            .remove(&named(&a, "one").id)
            .expect_err("delete of an edited session");
        assert!(matches!(e, Error::Conflict(_)), "{e}");
        assert_eq!(named(&a, "one").host, "192.0.2.30");
        // A's next unrelated change merges.
        let mut two = named(&a, "two");
        two.notes = Some("from a".into());
        a.update(two).expect("unrelated edit");
        let disk = Store::load(a.path()).expect("reload");
        assert_eq!(named(&disk, "one").host, "192.0.2.30");
        assert_eq!(named(&disk, "two").notes.as_deref(), Some("from a"));
    }

    #[test]
    fn undo_reverts_only_its_own_change() {
        let mut a = store_with("undo-merge", &[("one", &["DC"], None), ("two", &[], None)]);
        let mut b = Store::load(a.path()).expect("second window");
        let id = named(&a, "one").id;
        let undo = a
            .apply(Op::Move {
                ids: vec![id.clone()],
                folder: Vec::new(),
            })
            .expect("move")
            .expect("moved");
        b.add(entry("from-b", "192.0.2.5", None, None))
            .expect("b adds");
        let mut two = named(&a, "two");
        two.notes = Some("edited".into());
        a.update(two).expect("merge b's add");
        a.undo(undo).expect("undo the move");
        assert_eq!(named(&a, "one").folder, path(&["DC"]));
        let disk = Store::load(a.path()).expect("reload");
        assert!(
            disk.entries().iter().any(|e| e.name == "from-b"),
            "undo dropped the other window's session"
        );
        assert_eq!(named(&disk, "two").notes.as_deref(), Some("edited"));
    }

    #[test]
    fn a_file_damaged_by_hand_while_open_is_not_overwritten() {
        let mut a = store_with("damaged-meanwhile", &[("one", &[], None)]);
        write_payload(a.path(), b"invalid JSON");
        let e = a
            .add(entry("x", "192.0.2.9", None, None))
            .expect_err("refused");
        assert!(matches!(e, Error::Conflict(_)), "{e}");
        assert_eq!(payload(a.path()), "invalid JSON");
    }

    #[cfg(unix)]
    #[test]
    fn the_database_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let s = store_with("private", &[("one", &[], None), ("two", &[], None)]);
        let mode = |p: &Path| std::fs::metadata(p).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(s.path()), 0o600);
        assert_eq!(mode(s.path().parent().expect("dir")), 0o700);
    }

    /// Group B R1 M6: what one save costs at 10,000 sessions now that it reads back, locks and syncs twice. Not a
    /// gate (timing on a shared machine); run by hand: `cargo test -p jettyterm-sessions --release -- --ignored
    /// --nocapture save_cost`.
    #[test]
    #[ignore]
    fn save_cost_at_10k_sessions() {
        let p = tmp("save-cost");
        let mut s = Store::load(&p).expect("load");
        let mut many = Vec::new();
        for i in 0..10_000 {
            let mut e = entry(
                &format!("host-{i}"),
                &format!("10.0.{}.{}", i / 250, i % 250),
                Some("ops"),
                None,
            );
            e.id = format!("s-{i}");
            e.folder = vec![format!("Site {}", i % 40), format!("Rack {}", i % 7)];
            many.push(e);
        }
        s.import(many).expect("import");
        let bytes = std::fs::metadata(&p).expect("meta").len();
        let mut times = Vec::new();
        for i in 0..10 {
            let mut e = s.entries()[i].clone();
            e.notes = Some(format!("edit {i}"));
            let t = std::time::Instant::now();
            s.update(e).expect("update");
            times.push(t.elapsed());
        }
        times.sort();
        println!(
            "10k sessions, {bytes} bytes: save median {:?}, max {:?}",
            times[times.len() / 2],
            times[times.len() - 1]
        );
    }
}
