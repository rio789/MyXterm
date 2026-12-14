//! MyXterm FTP / FTPS client protocol core (PROTO-006, FTP_COMMANDER_R1 step 3, first slice).
//!
//! Protocol only: no UI, no vault, no integrity layer (temp names, verification and commit policy live above this
//! crate, R1 Q1). Decision for an own client instead of `suppaftp`: ADR-0007.
//!
//! What this crate guarantees:
//! - **No command injection** (B1, B2): every control line is built by one function that refuses CR, LF and NUL
//!   and doubles 0xFF on non-UTF-8 connections; `LIST` never carries an argument (MLSD with an absolute path, or
//!   `CWD` + bare `LIST`). See [`command`].
//! - **The server does not choose where the client connects** (B3): EPSV first; PASV uses the control peer's IP
//!   unless [`Config::use_pasv_address`] is set. IPv6: EPSV only. No active mode.
//! - **No opportunistic TLS** (B4): with [`Security::ExplicitTls`] a refused `AUTH TLS`, `PBSZ` or `PROT P` fails
//!   the connection; `CCC` is never sent; data connections reuse the control connection's TLS session store and
//!   must present the same certificate. Plain FTP exists only as the explicit [`Security::Unencrypted`] value.
//! - **Secrets stay secret** (m1, m2): `PASS`/`ACCT` arguments never appear in Debug output or errors; anonymous
//!   login sends the fixed `anonymous@`.
//! - **Bounded** (m4, Q6.1): reply lines 4 KiB, replies 512 lines, listings 100k entries, read timeouts
//!   everywhere, transfers streamed in 256 KiB chunks.
//! - **Idle costs nothing** (M12): no NOOP timer and no background task; the control socket has OS TCP keepalive.
//!
//! Every operation takes `&mut Session`, so commands on one connection never interleave (the `CWD` + `LIST` pair
//! included). If an operation's future is dropped half-way, the session is marked broken and refuses further
//! commands ([`Error::Poisoned`]): reconnect.

#![forbid(unsafe_code)]

pub mod command;
mod control;
pub mod error;
pub mod feat;
pub mod listing;
pub mod passive;
pub mod reply;
mod session;
pub mod tls;

pub use command::{Encoding, check_argument};
pub use error::Error;
pub use feat::{Caps, Features, HashCap, NoclobberCommit};
pub use listing::{
    ApproxTime, Entry, EntryKind, ListSource, Listing, Modified, RemoteName, Timestamp,
    format_time14,
};
pub use session::{Session, Transfer, join};
pub use tls::{CertInfo, CertPin, Trust, fingerprint_hex, sha256_fingerprint};

use std::fmt;
use std::time::Duration;
use zeroize::Zeroizing;

pub const DEFAULT_PORT: u16 = 21;

/// What the session editor and the identity strip say for plain FTP (R1 Q3).
pub const UNENCRYPTED_WARNING: &str =
    "Unencrypted: your password and files cross the network in clear text.";

/// How the control and data connections are protected. There is deliberately no "TLS if available".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Security {
    /// Explicit FTPS (RFC 4217): `AUTH TLS`, then `PBSZ 0` + `PROT P`. Any refusal fails the connection.
    #[default]
    ExplicitTls,
    /// Plain FTP. Only ever an explicit, stored choice (never a fallback); see [`UNENCRYPTED_WARNING`].
    Unencrypted,
}

impl Security {
    pub fn is_encrypted(self) -> bool {
        self == Security::ExplicitTls
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Host name or IP literal. Also the name the TLS certificate is checked against.
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub trust: Trust,
    /// A certificate the user trusted for exactly `host:port` (never applied to another host).
    pub pinned_cert: Option<CertPin>,
    /// TCP connect and TLS handshake, per address.
    pub connect_timeout: Duration,
    /// Waiting for one reply on the control connection.
    pub reply_timeout: Duration,
    /// Idle time on a data connection (no byte in either direction) before the transfer fails.
    pub data_timeout: Duration,
    /// Opt-in (default off): connect data connections to the address in the PASV reply instead of the control
    /// peer. The UI must show that address before first use (R1 B3).
    pub use_pasv_address: bool,
    /// Idle time before the OS sends TCP keepalive probes on the control socket.
    pub tcp_keepalive: Duration,
}

impl Config {
    pub fn new(host: impl Into<String>, security: Security) -> Config {
        Config {
            host: host.into(),
            port: DEFAULT_PORT,
            security,
            trust: Trust::Platform,
            pinned_cert: None,
            connect_timeout: Duration::from_secs(15),
            reply_timeout: Duration::from_secs(30),
            data_timeout: Duration::from_secs(60),
            use_pasv_address: false,
            tcp_keepalive: Duration::from_secs(60),
        }
    }
}

/// A password or account string. Zeroed on drop; Debug never shows it.
pub struct Password(Zeroizing<Vec<u8>>);

impl Password {
    /// Takes ownership without copying (from `jettyterm_vault::Secret` bytes, for example).
    pub fn new(bytes: Vec<u8>) -> Password {
        Password(Zeroizing::new(bytes))
    }

    pub fn from_slice(bytes: &[u8]) -> Password {
        Password::new(bytes.to_vec())
    }

    pub(crate) fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(<redacted>)")
    }
}

#[derive(Debug)]
pub enum Credentials {
    /// `USER anonymous` / `PASS anonymous@`: never the user's e-mail or host name (m2).
    Anonymous,
    User {
        user: String,
        password: Password,
        account: Option<Password>,
    },
}

/// The fixed anonymous password.
pub const ANONYMOUS_PASSWORD: &str = "anonymous@";
