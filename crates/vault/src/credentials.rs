//! Named, reusable credentials (VAULT-101).
//!
//! Storage is split (DES-005 B1):
//! - **The authenticated record is authoritative.** Its value is a small versioned record: kind, user name, host scope and
//!   the secret ([`Record`] encoding below). Release decisions ([`CredentialStore::allows_host`],
//!   [`CredentialStore::release_for_host`]) read the scope from the decrypted record.
//! - **The SQLite credential index is non-authoritative**: id, label, kind, the presence flag and display hints
//!   (provider, "may be sent unencrypted"), so lists and pickers can be drawn without reading the keychain (no access
//!   prompts on listing). It never holds a secret, and the user name and host scope are never index *fields*; the
//!   label is free display text (a remembered password's default label is `user@host`, VAULT_R1 §5).
//!
//! If the index and the record disagree (kind, provider or the unencrypted flag), nothing is released
//! ([`Error::Inconsistent`]).
//!
//! A credential may instead name an external source ([`ExternalRef`]: 1Password, Bitwarden, KeePassXC, VAULT-102).
//! Its record then holds the reference and the scope but no secret, and the index only the provider name. The secret
//! is fetched by [`CredentialStore::release_for_host`] after the scope check, never cached, and a provider failure
//! is an error (there is no other secret to fall back to).
//!
//! A credential whose secret a server rejected (askpass saw a second password prompt, DES-005 B3) can be marked
//! with [`CredentialStore::mark_rejected`]; it is then not auto-released by any connection until it is rotated or
//! the user confirms it ([`CredentialStore::confirm`]). The mark lives in memory only.

use crate::external::{
    self, BitwardenField, ExecIdentity, ExternalRef, FetchHandle, FetchOptions, FetchQueue,
    Problem, ProviderKind, Providers, TrustProblem,
};
use crate::{Error, Result, Secret, SecretStore, check_id};
use jettyterm_paths::{
    profile_db::{self, CREDENTIALS_KEY},
    store::merge_keyed,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use zeroize::Zeroizing;

mod ssh_keys;
pub use ssh_keys::{SshKeyMaterial, is_ssh_key_id};

/// What the secret is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// An SSH (or other login) password.
    #[default]
    Password,
    /// The passphrase of a private key file.
    KeyPassphrase,
    /// A scoped signing key or pinned SSH agent identity.
    SshPrivateKey,
}

/// The full view of a credential: index fields plus the scope read from the credential record. No secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    /// Stable id, assigned by [`CredentialStore::add`]; also the encrypted record ID.
    pub id: String,
    pub label: String,
    pub username: Option<String>,
    pub kind: Kind,
    /// Host patterns (`*` is the only wildcard, matched ASCII case-insensitively) the secret may be sent to.
    /// Empty = any host (a deliberate, labelled choice in the UI, never the default there).
    pub hosts: Vec<String>,
    /// "Confirm with Touch ID before use": enforced by an app-level LocalAuthentication gate (not implemented yet),
    /// not by a keychain access-control list (that needs a signed build, DES-005 B5).
    pub require_presence: bool,
    /// Where the secret lives when it isn't in the credential record (fetched at release time, never cached).
    pub source: Option<ExternalRef>,
    /// "May be sent unencrypted" (plain FTP, Telnet, serial consoles; VAULT_R1 §5): set only by an explicit user
    /// choice, never by default. Without it the secret is released only over an encrypted, authenticated channel.
    /// Even with it: only to a host named in `hosts` (never an any-host credential) and never to a PROD session.
    pub allow_unencrypted: bool,
}

impl Credential {
    /// A new credential (id assigned by [`CredentialStore::add`]).
    pub fn new(label: &str, kind: Kind) -> Credential {
        Credential {
            id: String::new(),
            label: label.to_string(),
            username: None,
            kind,
            hosts: Vec::new(),
            require_presence: false,
            source: None,
            allow_unencrypted: false,
        }
    }

    /// Whether `host` is inside this credential's scope. An empty `hosts` list allows any host.
    pub fn allows_host(&self, host: &str) -> bool {
        scope_allows(&self.hosts, host)
    }

    fn index_entry(&self) -> IndexEntry {
        IndexEntry {
            id: self.id.clone(),
            label: self.label.clone(),
            kind: self.kind,
            require_presence: self.require_presence,
            provider: self.source.as_ref().map(ExternalRef::kind),
            unencrypted: self.allow_unencrypted,
        }
    }

    fn validate(&self) -> Result<()> {
        self.index_entry().validate()?;
        if self.kind == Kind::SshPrivateKey && (self.source.is_some() || self.allow_unencrypted) {
            return Err(Error::Invalid(
                "SSH keys do not support password sources or plaintext release".into(),
            ));
        }
        if let Some(u) = &self.username
            && !text_ok(u, MAX_USERNAME)
        {
            return Err(Error::Invalid(format!(
                "user name must be 1-{MAX_USERNAME} characters without control characters"
            )));
        }
        if self.hosts.len() > MAX_HOSTS {
            return Err(Error::Invalid(format!("at most {MAX_HOSTS} host patterns")));
        }
        for p in &self.hosts {
            if !valid_pattern(p) {
                return Err(Error::Invalid(format!(
                    "host pattern `{}` must be 1-255 characters of letters, digits, . - _ : [ ] % and *",
                    p.escape_debug()
                )));
            }
        }
        if let Some(src) = &self.source {
            src.validate_syntax()?;
            if self.kind != Kind::Password && self.hosts.is_empty() {
                return Err(Error::Invalid(
                    "a credential from a password manager needs at least one allowed host (\"any host\" is not offered for it)".into(),
                ));
            }
        }
        if self.allow_unencrypted && !self.hosts.iter().any(|h| !h.contains('*')) {
            return Err(Error::Invalid(
                "a credential that may be sent unencrypted needs at least one exact allowed host (no \"any host\", no wildcard-only list)".into(),
            ));
        }
        Ok(())
    }
}

/// What lists and pickers show. Never authoritative for secret release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub require_presence: bool,
    /// Display hint only: the password manager that holds the secret (the reference itself is in the keychain).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    /// Display hint only: "may be sent unencrypted" (the authoritative flag is in the credential record; a mismatch
    /// releases nothing).
    #[serde(default, skip_serializing_if = "is_false")]
    pub unencrypted: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl IndexEntry {
    fn validate(&self) -> Result<()> {
        check_id(&self.id)?;
        if is_ssh_key_id(&self.id) != (self.kind == Kind::SshPrivateKey)
            || self.id.starts_with("ssh.")
        {
            return Err(Error::Invalid("reserved SSH account".into()));
        }
        if !text_ok(&self.label, MAX_LABEL) {
            return Err(Error::Invalid(format!(
                "label must be 1-{MAX_LABEL} characters without control characters"
            )));
        }
        Ok(())
    }
}

/// What [`CredentialStore::release_for_host`] and [`CredentialStore::finish_release`] hand out: the user name from
/// the credential record and the secret.
#[derive(Debug)]
pub struct Release {
    pub username: Option<String>,
    pub secret: Secret,
}

/// Where a released secret goes (VAULT_R1 §5): the host, whether the channel is encrypted and authenticated (SSH,
/// FTPS with a verified certificate, RDP with NLA), whether the session is PROD, and whether the credential must name
/// this host exactly. Every field is explicit on purpose: a new protocol can't inherit "not PROD" by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Destination<'a> {
    pub host: &'a str,
    /// False for plain FTP, Telnet and serial consoles: only a credential with "may be sent unencrypted" that names
    /// the host exactly (no wildcard) is released, and never to PROD.
    pub encrypted: bool,
    /// A PROD session: no any-host credential (an empty list or a pattern of only `*`), no unencrypted channel.
    pub prod: bool,
    /// The credential must list this host exactly, without a wildcard (a jump hop's own credential).
    pub exact_scope: bool,
}

impl<'a> Destination<'a> {
    /// An encrypted, authenticated channel to a non-PROD session (the legacy `release_for_host` destination).
    pub(crate) fn legacy(host: &'a str) -> Destination<'a> {
        Destination {
            host,
            encrypted: true,
            prod: false,
            exact_scope: false,
        }
    }
}

/// `pattern` names `host` exactly: no wildcard, ASCII case-insensitive.
fn exact_pattern(pattern: &str, host: &str) -> bool {
    !pattern.contains('*') && pattern.eq_ignore_ascii_case(host)
}

/// A pattern that is only wildcards (`*`, `**`): as good as "any host".
fn wildcard_only(pattern: &str) -> bool {
    pattern.bytes().all(|b| b == b'*')
}

/// What "Remember this password" stores ([`CredentialStore::remember`]): a label (default `user@host`), the user
/// name, the one host it belongs to and the explicit "may be sent unencrypted" choice.
#[derive(Debug, Clone, Copy)]
pub struct Remember<'a> {
    pub label: &'a str,
    pub username: Option<&'a str>,
    pub host: &'a str,
    pub allow_unencrypted: bool,
}

/// The default label of a remembered password: `user@host`, or `user@host:port` off the protocol's default port.
pub fn default_label(username: Option<&str>, host: &str, port: Option<u16>) -> String {
    let mut s = String::new();
    if let Some(u) = username.filter(|u| !u.trim().is_empty()) {
        s.push_str(u.trim());
        s.push('@');
    }
    s.push_str(host.trim());
    if let Some(p) = port {
        s.push_str(&format!(":{p}"));
    }
    s
}

/// A release that passed the cheap, synchronous checks (rejected mark, record, scope, executable identity) and may
/// now be fetched ([`CredentialStore::fetch`]) and finished ([`CredentialStore::finish_release`]).
///
/// Before an external fetch starts, the sign-in card shows [`PendingRelease::card_text`]: provider, reference, user
/// and target host (VAULT-102-R1 F4). The user-initiated connect is the consent; restore and auto-reconnect
/// wait for a key press.
#[derive(Debug)]
pub struct PendingRelease {
    pub id: String,
    pub label: String,
    /// The host the secret is for (inside the credential's scope).
    pub host: String,
    pub username: Option<String>,
    pub kind: Kind,
    /// Where the secret will be fetched from; `None` = stored in the credential record.
    pub source: Option<ExternalRef>,
    /// The confirmed executable that will be run for an external source.
    pub executable: Option<ExecIdentity>,
    stored: Option<Secret>,
    generation: u64,
}

impl PendingRelease {
    pub fn provider(&self) -> Option<ProviderKind> {
        self.source.as_ref().map(ExternalRef::kind)
    }

    /// What the card says before a fetch: "Fetch op://Network/core-sw/password from 1Password for netops@sw1".
    pub fn card_text(&self) -> String {
        let target = match &self.username {
            Some(u) => format!("{u}@{}", self.host),
            None => self.host.clone(),
        };
        match &self.source {
            Some(src) => format!(
                "Fetch {} from {} for {target}",
                src.summary(),
                src.kind().name()
            ),
            None => format!(
                "Use the stored secret of \u{201c}{}\u{201d} for {target}",
                self.label
            ),
        }
    }
}

const MAX_LABEL: usize = 128;
const MAX_USERNAME: usize = 256;
const MAX_HOSTS: usize = 64;
const MAX_PATTERN: usize = 255;
/// Largest secret a credential may hold (passwords and passphrases are far smaller; OpenSSH's askpass reader keeps
/// at most 1023 bytes anyway).
pub const MAX_SECRET: usize = 1024;
/// Largest encoded record (secret + scope). Windows Credential Manager blobs are limited to 2560 bytes
/// (`CRED_MAX_CREDENTIAL_BLOB_SIZE`); the same limit applies on every OS so behaviour doesn't differ.
pub const MAX_RECORD: usize = 2560;

fn text_ok(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= max && !s.chars().any(char::is_control)
}

fn valid_pattern(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= MAX_PATTERN
        && p.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'.' | b'-' | b'_' | b':' | b'[' | b']' | b'%' | b'*')
        })
}

fn scope_allows(hosts: &[String], host: &str) -> bool {
    hosts.is_empty() || hosts.iter().any(|p| host_matches(p, host))
}

fn check_credential_secret(secret: &Secret) -> Result<()> {
    if secret.is_empty() {
        Err(Error::Invalid("the secret is empty".into()))
    } else if secret.len() > MAX_SECRET {
        Err(Error::Invalid(format!(
            "the secret is longer than {MAX_SECRET} bytes"
        )))
    } else {
        Ok(())
    }
}

/// Glob match with `*` (any run of characters, including none and dots) as the only wildcard; ASCII
/// case-insensitive. `*.example.com` matches `a.example.com` and `a.b.example.com` but not `example.com`.
pub fn host_matches(pattern: &str, host: &str) -> bool {
    let p = pattern.as_bytes();
    let h = host.as_bytes();
    // Iterative glob with a single backtrack point: O(len(p) * len(h)) worst case, no recursion.
    let (mut pi, mut hi) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while hi < h.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, hi));
            pi += 1;
        } else if pi < p.len() && p[pi].eq_ignore_ascii_case(&h[hi]) {
            pi += 1;
            hi += 1;
        } else if let Some((sp, sh)) = star {
            pi = sp + 1;
            hi = sh + 1;
            star = Some((sp, sh + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&b| b == b'*')
}

/// The secret record value: `"MXK" 0x01 | kind u8 | has_user u8 [| u16 len | user] | u16 n | (u16 len | host)* |
/// u32 len | secret`, all integers big-endian, nothing after the secret. Built and parsed in zeroizing buffers.
///
/// Version 2 (`"MXK" 0x02`, only written for credentials with an external source) inserts the source after the hosts:
/// `source u8` (0 none, 1 1Password, 2 Bitwarden, 3 KeePassXC) followed by its fields: 1Password `u16 len | ref`;
/// Bitwarden `u16 len | id | field u8` (0 = password); KeePassXC `u16 len | database path | u16 len | entry path`.
/// With a source, the secret length is 0.
///
/// Version 3 (`"MXK" 0x03`, only written for credentials with a flag set) is version 2 plus `flags u8` right after
/// the source byte(s): bit 0 = "may be sent unencrypted". Version 4 also sets bit 1 for required presence. Older versions read as flags 0.
struct Record {
    require_presence: bool,
    kind: Kind,
    username: Option<String>,
    hosts: Vec<String>,
    source: Option<ExternalRef>,
    allow_unencrypted: bool,
    secret: Secret,
}

const RECORD_MAGIC: &[u8; 4] = b"MXK\x01";
const RECORD_MAGIC_V2: &[u8; 4] = b"MXK\x02";
const RECORD_MAGIC_V3: &[u8; 4] = b"MXK\x03";
const RECORD_MAGIC_V4: &[u8; 4] = b"MXK\x04";
const FLAG_UNENCRYPTED: u8 = 0x01;

fn push_text(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

impl Record {
    fn encode(&self) -> Secret {
        let mut out = Zeroizing::new(Vec::with_capacity(
            64 + self.secret.len() + self.hosts.iter().map(|h| h.len() + 2).sum::<usize>(),
        ));
        let flags = (if self.allow_unencrypted {
            FLAG_UNENCRYPTED
        } else {
            0
        }) | (u8::from(self.require_presence) << 1);
        let v2_layout = flags != 0 || self.source.is_some();
        out.extend_from_slice(if self.require_presence {
            RECORD_MAGIC_V4
        } else if flags != 0 {
            RECORD_MAGIC_V3
        } else if self.source.is_some() {
            RECORD_MAGIC_V2
        } else {
            RECORD_MAGIC
        });
        out.push(match self.kind {
            Kind::Password => 0,
            Kind::KeyPassphrase => 1,
            Kind::SshPrivateKey => 2,
        });
        match &self.username {
            Some(u) => {
                out.push(1);
                out.extend_from_slice(&(u.len() as u16).to_be_bytes());
                out.extend_from_slice(u.as_bytes());
            }
            None => out.push(0),
        }
        out.extend_from_slice(&(self.hosts.len() as u16).to_be_bytes());
        for h in &self.hosts {
            out.extend_from_slice(&(h.len() as u16).to_be_bytes());
            out.extend_from_slice(h.as_bytes());
        }
        if v2_layout && self.source.is_none() {
            out.push(0);
        }
        if let Some(src) = &self.source {
            out.push(src.kind().tag());
            match src {
                ExternalRef::OnePassword { item_ref } => push_text(&mut out, item_ref),
                ExternalRef::Bitwarden { item_id, field } => {
                    push_text(&mut out, item_id);
                    out.push(match field {
                        BitwardenField::Password => 0,
                    });
                }
                ExternalRef::KeePassXc {
                    database_path,
                    entry_path,
                } => {
                    // Validated as UTF-8 before a record is ever built.
                    push_text(&mut out, database_path.to_str().unwrap_or_default());
                    push_text(&mut out, entry_path);
                }
            }
        }
        if flags != 0 {
            out.push(flags);
        }
        out.extend_from_slice(&(self.secret.len() as u32).to_be_bytes());
        out.extend_from_slice(self.secret.expose());
        Secret::from_slice(&out)
    }

    /// [`Record::encode`], refusing records over [`MAX_RECORD`].
    fn encode_checked(&self) -> Result<Secret> {
        let blob = self.encode();
        if blob.len() > MAX_RECORD {
            return Err(Error::Invalid(format!(
                "secret plus host scope is {} bytes; at most {MAX_RECORD} fit in one OS credential",
                blob.len()
            )));
        }
        Ok(blob)
    }

    fn decode(id: &str, blob: &Secret) -> Result<Record> {
        let bad = |what: &str| {
            Error::Backend(format!(
                "credential record for `{id}` is malformed ({what})"
            ))
        };
        let mut r = Reader(blob.expose());
        let magic = r.take(4).ok_or_else(|| bad("short"))?;
        let (v2, v3) = match magic {
            m if m == RECORD_MAGIC => (false, false),
            m if m == RECORD_MAGIC_V2 => (true, false),
            m if m == RECORD_MAGIC_V3 || m == RECORD_MAGIC_V4 => (true, true),
            _ => return Err(bad("unknown format or version")),
        };
        let kind = match r.u8().ok_or_else(|| bad("short"))? {
            0 => Kind::Password,
            1 => Kind::KeyPassphrase,
            2 => Kind::SshPrivateKey,
            _ => return Err(bad("kind")),
        };
        let text = |r: &mut Reader<'_>| -> Result<String> {
            let n = r.u16().ok_or_else(|| bad("short"))? as usize;
            let b = r.take(n).ok_or_else(|| bad("short"))?;
            String::from_utf8(b.to_vec()).map_err(|_| bad("utf-8"))
        };
        let username = match r.u8().ok_or_else(|| bad("short"))? {
            0 => None,
            1 => Some(text(&mut r)?),
            _ => return Err(bad("user flag")),
        };
        let n = r.u16().ok_or_else(|| bad("short"))? as usize;
        if n > MAX_HOSTS {
            return Err(bad("too many hosts"));
        }
        let mut hosts = Vec::with_capacity(n);
        for _ in 0..n {
            hosts.push(text(&mut r)?);
        }
        let source = if v2 {
            match r.u8().ok_or_else(|| bad("short"))? {
                0 => None,
                1 => Some(ExternalRef::OnePassword {
                    item_ref: text(&mut r)?,
                }),
                2 => {
                    let item_id = text(&mut r)?;
                    let field = match r.u8().ok_or_else(|| bad("short"))? {
                        0 => BitwardenField::Password,
                        _ => return Err(bad("bitwarden field")),
                    };
                    Some(ExternalRef::Bitwarden { item_id, field })
                }
                3 => {
                    let database_path = PathBuf::from(text(&mut r)?);
                    let entry_path = text(&mut r)?;
                    Some(ExternalRef::KeePassXc {
                        database_path,
                        entry_path,
                    })
                }
                _ => return Err(bad("source")),
            }
        } else {
            None
        };
        let flags = if v3 {
            match r.u8().ok_or_else(|| bad("short"))? {
                1 if magic == RECORD_MAGIC_V3 => 1,
                flags @ 2..=3 if magic == RECORD_MAGIC_V4 => flags,
                _ => return Err(bad("flags")),
            }
        } else {
            0
        };
        let allow_unencrypted = flags & FLAG_UNENCRYPTED != 0;
        let len = r.u32().ok_or_else(|| bad("short"))? as usize;
        let len_ok = if source.is_some() {
            len == 0
        } else {
            len > 0 && len <= MAX_SECRET
        };
        if !len_ok {
            return Err(bad("secret length"));
        }
        let secret = Secret::from_slice(r.take(len).ok_or_else(|| bad("short"))?);
        if !r.0.is_empty() {
            return Err(bad("trailing data"));
        }
        let rec = Record {
            require_presence: flags & 2 != 0,
            kind,
            username,
            hosts,
            source,
            allow_unencrypted,
            secret,
        };
        // The record is authoritative, so it gets the same validation as user input (source: syntax only).
        let mut probe = Credential::new("x", rec.kind);
        probe.id = id.to_string();
        probe.username = rec.username.clone();
        probe.hosts = rec.hosts.clone();
        probe.source = rec.source.clone();
        probe.allow_unencrypted = rec.allow_unencrypted;
        probe.validate().map_err(|_| bad("invalid scope"))?;
        Ok(rec)
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    credentials: Vec<IndexEntry>,
}

const INDEX_VERSION: u32 = 1;
/// Hard caps (bounded everything): the index is small, so these are generous.
const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;
const MAX_CREDENTIALS: usize = 10_000;

/// Named credentials: index in the profile database, records (scope + secret) in `S`.
pub struct CredentialStore<S: SecretStore> {
    path: PathBuf,
    index_key: &'static str,
    index: Vec<IndexEntry>,
    secrets: S,
    rejected: HashSet<String>,
    providers: Arc<Providers>,
    queue: OnceLock<Arc<FetchQueue>>,
    /// Which providers' confirmed executables were read from the keychain already.
    trust_loaded: Mutex<[bool; 3]>,
    /// Bumped by every change; a release whose credential changed during the fetch is re-checked.
    generation: u64,
    /// Index as last read or written here, used for a three-way merge (F-SEC-1).
    base: Vec<IndexEntry>,
    /// After a refused save: the persisted index, adopted once the refused change is rolled back.
    on_disk: Option<Vec<IndexEntry>>,
}

impl<S: SecretStore> std::fmt::Debug for CredentialStore<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialStore")
            .field("path", &self.path)
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

fn new_id() -> Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| Error::Backend(format!("random id: {e}")))?;
    let mut id = String::from("c-");
    for b in bytes {
        id.push_str(&format!("{b:02x}"));
    }
    Ok(id)
}

impl<S: SecretStore> CredentialStore<S> {
    /// Loads the credential index from the profile database without accessing the keychain.
    /// A missing index is empty. A damaged index is reported and never overwritten.
    pub fn load(path: impl Into<PathBuf>, secrets: S) -> Result<CredentialStore<S>> {
        Self::load_index(path.into(), secrets, CREDENTIALS_KEY)
    }

    pub(crate) fn load_index(path: PathBuf, secrets: S, index_key: &'static str) -> Result<Self> {
        let bytes = profile_db::read(&path, index_key).map_err(|e| Error::Io(path.clone(), e))?;
        let index = match &bytes {
            Some(b) => parse_index(&path, b)?,
            None => Vec::new(),
        };
        Ok(CredentialStore {
            path,
            index_key,
            index: index.clone(),
            secrets,
            rejected: HashSet::new(),
            providers: Arc::new(Providers::system()),
            queue: OnceLock::new(),
            trust_loaded: Mutex::new([false; 3]),
            generation: 0,
            base: index,
            on_disk: None,
        })
    }

    /// Replaces the external providers (tests, or a policy that pins executables). Default: [`Providers::system`].
    pub fn with_providers(mut self, providers: Arc<Providers>) -> CredentialStore<S> {
        self.providers = providers;
        self.queue = OnceLock::new();
        self.trust_loaded = Mutex::new([false; 3]);
        self
    }

    /// The external providers.
    pub fn providers(&self) -> &Arc<Providers> {
        &self.providers
    }

    /// The per-provider worker queue (started on first use). Clone it into async code; never fetch on the UI thread.
    pub fn fetch_queue(&self) -> Arc<FetchQueue> {
        self.queue
            .get_or_init(|| Arc::new(FetchQueue::new(self.providers.clone())))
            .clone()
    }

    fn trust_lock(&self) -> std::sync::MutexGuard<'_, [bool; 3]> {
        self.trust_loaded.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Loads the confirmed executable identity of `kind` from the keychain (once per store).
    fn sync_trust(&self, kind: ProviderKind) -> Result<()> {
        let i = ProviderKind::ALL
            .iter()
            .position(|k| *k == kind)
            .unwrap_or_default();
        let mut loaded = self.trust_lock();
        if loaded[i] {
            return Ok(());
        }
        let confirmed = match self.secrets.get(kind.trust_item())? {
            Some(blob) => Some(ExecIdentity::decode(blob.expose())?),
            None => None,
        };
        self.providers.get(kind).set_confirmed(confirmed);
        loaded[i] = true;
        Ok(())
    }

    /// The executable `kind` would run, checked against the confirmation in the keychain. `Err(Untrusted)` carries
    /// what to show for (re)confirmation. Runs nothing.
    pub fn provider_status(&self, kind: ProviderKind) -> Result<ExecIdentity> {
        self.sync_trust(kind)?;
        self.providers.get(kind).verify()
    }

    /// The user confirmed `identity` after seeing its path and owner. Stored in the OS keychain (item
    /// `trust.<provider>`; not a secret, but integrity-relevant). Refused if the file changed meanwhile.
    pub fn confirm_provider(&self, identity: &ExecIdentity) -> Result<()> {
        let kind = identity.provider;
        let p = self.providers.get(kind);
        let now = p.identity()?;
        if !now.same_file(identity) {
            return Err(Error::Untrusted(Box::new(external::Untrusted {
                provider: kind,
                problem: TrustProblem::Changed,
                found: Some(now),
                confirmed: Some(identity.clone()),
            })));
        }
        self.secrets
            .set(kind.trust_item(), &Secret::new(now.encode()?))?;
        p.set_confirmed(Some(now));
        let i = ProviderKind::ALL
            .iter()
            .position(|k| *k == kind)
            .unwrap_or_default();
        self.trust_lock()[i] = true;
        Ok(())
    }

    /// Removes the confirmation of `kind` (keychain and memory).
    pub fn forget_provider(&self, kind: ProviderKind) -> Result<()> {
        self.secrets.delete(kind.trust_item())?;
        self.providers.get(kind).set_confirmed(None);
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The index, for lists and pickers. Never touches the keychain.
    pub fn list(&self) -> &[IndexEntry] {
        &self.index
    }

    /// One index row. Never touches the keychain.
    pub fn get(&self, id: &str) -> Option<&IndexEntry> {
        self.index.iter().find(|c| c.id == id)
    }

    pub fn secrets(&self) -> &S {
        &self.secrets
    }

    fn record(&self, id: &str) -> Result<(IndexEntry, Record)> {
        let entry = self
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        let blob = self
            .secrets
            .get(id)?
            .ok_or_else(|| Error::MissingSecret(id.to_string()))?;
        let rec = Record::decode(id, &blob)?;
        let provider = if rec.kind == Kind::SshPrivateKey {
            let manifest = ssh_keys::metadata(&rec)?;
            if manifest.require_presence != entry.require_presence {
                return Err(Error::Inconsistent(id.to_string()));
            }
            manifest.provider
        } else {
            rec.source.as_ref().map(ExternalRef::kind)
        };
        if rec.require_presence != entry.require_presence
            || rec.kind != entry.kind
            || provider != entry.provider
            || rec.allow_unencrypted != entry.unencrypted
        {
            return Err(Error::Inconsistent(id.to_string()));
        }
        Ok((entry, rec))
    }

    /// The full credential (index fields plus the scope from the credential record). Reads the keychain; the secret
    /// is decoded and wiped, never returned.
    pub fn details(&self, id: &str) -> Result<Credential> {
        let (e, rec) = self.record(id)?;
        Ok(Credential {
            id: e.id,
            label: e.label,
            username: rec.username,
            kind: rec.kind,
            hosts: rec.hosts,
            require_presence: e.require_presence,
            source: rec.source,
            allow_unencrypted: rec.allow_unencrypted,
        })
    }

    /// Whether credential `id` may be sent to `host`, judged by the scope in the credential record (never by a file).
    /// Unknown ids are `Ok(false)`.
    pub fn allows_host(&self, id: &str, host: &str) -> Result<bool> {
        if self.get(id).is_none() {
            return Ok(false);
        }
        let (_, rec) = self.record(id)?;
        Ok(scope_allows(&rec.hosts, host))
    }

    /// A stored key passphrase, without a host check (it never leaves the machine). Refused for login passwords,
    /// which are released only for a host ([`CredentialStore::release_for_host`]), and for external sources, which
    /// are never fetched without a scope check (VAULT-102-R1 F19).
    pub fn secret(&self, id: &str) -> Result<Secret> {
        let (_, rec) = self.record(id)?;
        if rec.kind != Kind::KeyPassphrase {
            return Err(Error::Invalid(
                "a login password is released only for a host inside its scope (release_for_host)"
                    .into(),
            ));
        }
        if let Some(src) = &rec.source {
            return Err(Error::Invalid(format!(
                "this passphrase lives in {}; it is fetched only through prepare_release",
                src.kind()
            )));
        }
        Ok(rec.secret)
    }

    /// Reads a system-stored login password for explicit local display.
    /// This path never resolves external references or authorizes a network release.
    pub fn password_for_display(&self, id: &str) -> Result<Secret> {
        let (_, rec) = self.record(id)?;
        if rec.kind != Kind::Password || rec.source.is_some() {
            return Err(Error::Invalid(
                "only system-stored login passwords can be displayed".into(),
            ));
        }
        Ok(rec.secret)
    }

    /// The user name and stored secret for an automatic release to `host`. Refused when the host is outside the
    /// credential record's scope, when the credential is marked rejected, or when index and record disagree. An
    /// external source is refused here: it must go through [`CredentialStore::prepare_release`],
    /// [`CredentialStore::fetch`] and [`CredentialStore::finish_release`], so the fetch never runs on the caller's
    /// thread. The caller still enforces `require_presence` (app-level gate) and the askpass prompt checks.
    pub fn release_for_host(&self, id: &str, host: &str) -> Result<Release> {
        let p = self.prepare_release(id, host)?;
        match p.stored {
            Some(secret) if p.source.is_none() => Ok(Release {
                username: p.username,
                secret,
            }),
            _ => Err(Error::Invalid(format!(
                "this secret lives in {}; use prepare_release, fetch and finish_release",
                p.provider()
                    .map_or("a password manager", ProviderKind::name)
            ))),
        }
    }

    /// [`CredentialStore::release_for_host`] for an explicit [`Destination`] (new code always uses this): also refuses an unencrypted channel
    /// unless the record carries "may be sent unencrypted" and names the host, any unencrypted channel to a PROD
    /// session, and an any-host credential to a PROD session (VAULT_R1 §5).
    pub fn release_to(&self, id: &str, to: &Destination<'_>) -> Result<Release> {
        let p = self.prepare_release_to(id, to)?;
        match p.stored {
            Some(secret) if p.source.is_none() => Ok(Release {
                username: p.username,
                secret,
            }),
            _ => Err(Error::Invalid(format!(
                "this secret lives in {}; use prepare_release, fetch and finish_release",
                p.provider()
                    .map_or("a password manager", ProviderKind::name)
            ))),
        }
    }

    fn check_destination(id: &str, rec: &Record, to: &Destination<'_>) -> Result<()> {
        let host = to.host;
        if !scope_allows(&rec.hosts, host) {
            return Err(Error::HostNotAllowed {
                id: id.to_string(),
                host: host.to_string(),
            });
        }
        let exact = rec.hosts.iter().any(|p| exact_pattern(p, host));
        if to.prod
            && !rec
                .hosts
                .iter()
                .any(|p| !wildcard_only(p) && host_matches(p, host))
        {
            return Err(Error::AnyHostToProd(id.to_string()));
        }
        if !to.encrypted && (to.prod || !rec.allow_unencrypted || !exact) {
            return Err(Error::Unencrypted {
                id: id.to_string(),
                prod: to.prod,
            });
        }
        if to.exact_scope && !exact {
            return Err(Error::ScopeNotExact {
                id: id.to_string(),
                host: host.to_string(),
            });
        }
        Ok(())
    }

    /// Step 1 of a release, synchronous and cheap: rejected mark, credential record, scope, and for an external source
    /// the confirmed executable (nothing is run). The result says what the consent card shows. The destination is an
    /// encrypted channel to a non-PROD session; see [`CredentialStore::prepare_release_to`] for the others.
    pub fn prepare_release(&self, id: &str, host: &str) -> Result<PendingRelease> {
        self.prepare_release_to(id, &Destination::legacy(host))
    }

    /// [`CredentialStore::prepare_release`] for an explicit [`Destination`] (channel encryption, PROD).
    pub fn prepare_release_to(&self, id: &str, to: &Destination<'_>) -> Result<PendingRelease> {
        let host = to.host;
        if self.rejected.contains(id) {
            return Err(Error::Rejected(id.to_string()));
        }
        let (entry, rec) = self.record(id)?;
        rec.kind.reject_ssh()?;
        Self::check_destination(id, &rec, to)?;
        let executable = match &rec.source {
            Some(src) => {
                if !external::SUPPORTED {
                    return Err(Error::Provider {
                        provider: src.kind(),
                        problem: Problem::UnsupportedOs,
                        cli_text: external::CliText::None,
                    });
                }
                Some(self.provider_status(src.kind())?)
            }
            None => None,
        };
        Ok(PendingRelease {
            id: id.to_string(),
            label: entry.label,
            host: host.to_string(),
            username: rec.username,
            kind: rec.kind,
            stored: rec.source.is_none().then_some(rec.secret),
            source: rec.source,
            executable,
            generation: self.generation,
        })
    }

    /// Step 2: the secret. A stored one is ready at once; an external one is queued on its provider's worker thread
    /// (never the caller's thread). Await the handle, or `wait` on a non-UI thread; dropping it cancels.
    pub fn fetch(&self, pending: &PendingRelease, opts: FetchOptions) -> FetchHandle {
        match (&pending.source, &pending.stored) {
            (Some(src), _) => self.fetch_queue().fetch(src.clone(), opts),
            (None, Some(s)) => FetchHandle::done(
                ProviderKind::OnePassword,
                Ok(Secret::from_slice(s.expose())),
            ),
            (None, None) => FetchHandle::done(
                ProviderKind::OnePassword,
                Err(Error::MissingSecret(pending.id.clone())),
            ),
        }
    }

    /// Step 3: checks the fetched value like a stored secret and, if the store changed during the fetch, that the
    /// credential still has the same scope, source and user name. Only then is the secret handed out.
    pub fn finish_release(&self, pending: PendingRelease, secret: Secret) -> Result<Release> {
        pending.kind.reject_ssh()?;
        if pending.generation != self.generation {
            let again = self.prepare_release(&pending.id, &pending.host)?;
            if again.source != pending.source || again.username != pending.username {
                return Err(Error::Inconsistent(pending.id));
            }
        }
        if let Some(src) = &pending.source {
            check_credential_secret(&secret).map_err(|_| Error::Provider {
                provider: src.kind(),
                problem: if secret.is_empty() {
                    Problem::Empty
                } else {
                    Problem::TooLong
                },
                cli_text: external::CliText::None,
            })?;
        }
        Ok(Release {
            username: pending.username,
            secret,
        })
    }

    /// Marks the stored secret as rejected by a server (askpass `Event::Rejected`): no automatic release until
    /// [`CredentialStore::rotate`] or [`CredentialStore::confirm`]. In memory only.
    pub fn mark_rejected(&mut self, id: &str) {
        self.generation += 1;
        if self.get(id).is_some() {
            self.rejected.insert(id.to_string());
        }
    }

    pub fn is_rejected(&self, id: &str) -> bool {
        self.rejected.contains(id)
    }

    /// The user confirmed a rejected credential again (a deliberate act in the UI).
    pub fn confirm(&mut self, id: &str) {
        self.generation += 1;
        self.rejected.remove(id);
    }

    /// "Remember this password" (VAULT_R1 §5): a new named credential scoped to exactly `r.host`, holding `secret`.
    /// Call it only after the protocol reported a successful sign-in with this secret. Refuses a host that is not
    /// one exact name (a `*` would widen the scope) and never creates an any-host credential. Returns the new id.
    pub fn remember(&mut self, r: &Remember<'_>, secret: &Secret) -> Result<String> {
        let host = r.host.trim();
        if host.is_empty() || host.contains('*') || !valid_pattern(host) {
            return Err(Error::Invalid(format!(
                "`{}` isn't one exact host name, so it can't be the scope of a remembered password",
                host.escape_debug()
            )));
        }
        let label: String = r
            .label
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_LABEL)
            .collect();
        let mut c = Credential::new(label.trim(), Kind::Password);
        c.username = r
            .username
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(str::to_string);
        c.hosts = vec![host.to_string()];
        c.allow_unencrypted = r.allow_unencrypted;
        self.add(c, secret)
    }

    /// Adds a credential (a fresh id is assigned). The credential record is written first; if that fails, nothing is
    /// saved. If saving the index then fails, the secret record is deleted again.
    pub fn add(&mut self, credential: Credential, secret: &Secret) -> Result<String> {
        if credential.source.is_some() {
            return Err(Error::Invalid(
                "this credential's secret lives in a password manager; use add_external".into(),
            ));
        }
        check_credential_secret(secret)?;
        self.insert(credential, Secret::from_slice(secret.expose()))
    }

    /// Adds a credential whose secret lives in an external password manager (`credential.source` must be set and
    /// valid; a KeePassXC database must exist). Nothing is fetched: use the provider's Test first.
    pub fn add_external(&mut self, credential: Credential) -> Result<String> {
        let Some(src) = &credential.source else {
            return Err(Error::Invalid("no external source given".into()));
        };
        if !external::SUPPORTED {
            return Err(Error::Provider {
                provider: src.kind(),
                problem: Problem::UnsupportedOs,
                cli_text: external::CliText::None,
            });
        }
        src.validate()?;
        self.insert(credential, Secret::new(Vec::new()))
    }

    fn insert(&mut self, mut credential: Credential, secret: Secret) -> Result<String> {
        credential.kind.reject_ssh()?;
        self.generation += 1;
        if self.index.len() >= MAX_CREDENTIALS {
            return Err(Error::Invalid(format!(
                "at most {MAX_CREDENTIALS} credentials"
            )));
        }
        let mut id = new_id()?;
        while self.get(&id).is_some() {
            id = new_id()?;
        }
        credential.id = id.clone();
        credential.validate()?;
        let rec = Record {
            require_presence: credential.require_presence,
            kind: credential.kind,
            username: credential.username.clone(),
            hosts: credential.hosts.clone(),
            source: credential.source.clone(),
            allow_unencrypted: credential.allow_unencrypted,
            secret,
        };
        self.secrets.set(&id, &rec.encode_checked()?)?;
        self.index.push(credential.index_entry());
        if let Err(e) = self.save() {
            self.index.pop();
            let _ = self.secrets.delete(&id);
            self.adopt_disk();
            return Err(e);
        }
        Ok(id)
    }

    /// Replaces the secret of credential `id`, keeping its scope (every session referencing it uses the new one on
    /// next connect). Clears a rejected mark.
    pub fn rotate(&mut self, id: &str, secret: &Secret) -> Result<()> {
        self.generation += 1;
        check_credential_secret(secret)?;
        let (_, mut rec) = self.record(id)?;
        rec.kind.reject_ssh()?;
        if let Some(src) = &rec.source {
            return Err(Error::Invalid(format!(
                "this secret lives in {}; change it there",
                src.kind()
            )));
        }
        rec.secret = Secret::from_slice(secret.expose());
        self.secrets.set(id, &rec.encode_checked()?)?;
        self.rejected.remove(id);
        Ok(())
    }

    /// Renames (index only; the keychain is not touched).
    pub fn rename(&mut self, id: &str, label: &str) -> Result<()> {
        self.generation += 1;
        let pos = self
            .index
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        let mut entry = self.index[pos].clone();
        entry.label = label.to_string();
        entry.validate()?;
        let old = std::mem::replace(&mut self.index[pos], entry);
        if let Err(e) = self.save() {
            self.index[pos] = old;
            self.adopt_disk();
            return Err(e);
        }
        Ok(())
    }

    /// Replaces the metadata of credential `id` (the id itself and the secret are kept): label, kind and presence go
    /// to the index, user name and hosts (and kind) to the credential record. If saving the index fails, the previous
    /// credential record is restored (best effort).
    pub fn update(&mut self, id: &str, credential: Credential) -> Result<()> {
        self.update_with_secret(id, credential, None)
    }

    /// Saves metadata and an optional replacement local secret together, keeping the credential id.
    pub fn update_with_secret(
        &mut self,
        id: &str,
        mut credential: Credential,
        replacement: Option<&Secret>,
    ) -> Result<()> {
        self.generation += 1;
        let pos = self
            .index
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        credential.id = id.to_string();
        credential.validate()?;
        let (_, old_rec) = self.record(id)?;
        old_rec.kind.reject_ssh()?;
        credential.kind.reject_ssh()?;
        if let Some(secret) = replacement {
            check_credential_secret(secret)?;
            if old_rec.source.is_some() || credential.source.is_some() {
                return Err(Error::Invalid(
                    "change a password manager’s secret in that password manager".into(),
                ));
            }
        }
        let secret = match (&old_rec.source, &credential.source) {
            (_, Some(src)) => {
                src.validate()?;
                Secret::new(Vec::new())
            }
            (None, None) => Secret::from_slice(replacement.unwrap_or(&old_rec.secret).expose()),
            (Some(_), None) => {
                return Err(Error::Invalid(
                    "this credential has no stored secret; create a new credential to keep the secret in the keychain".into(),
                ));
            }
        };
        let new_rec = Record {
            require_presence: credential.require_presence,
            kind: credential.kind,
            username: credential.username.clone(),
            hosts: credential.hosts.clone(),
            source: credential.source.clone(),
            allow_unencrypted: credential.allow_unencrypted,
            secret,
        };
        self.secrets.set(id, &new_rec.encode_checked()?)?;
        let old = std::mem::replace(&mut self.index[pos], credential.index_entry());
        if let Err(e) = self.save() {
            self.index[pos] = old;
            let _ = self.secrets.set(id, &old_rec.encode());
            self.adopt_disk();
            return Err(e);
        }
        if replacement.is_some() {
            self.rejected.remove(id);
        }
        Ok(())
    }

    /// Deletes the credential and its secret record. The item goes first: if the keychain refuses, nothing changes.
    /// Returns `false` for an unknown id.
    pub fn delete(&mut self, id: &str) -> Result<bool> {
        self.generation += 1;
        let Some(pos) = self.index.iter().position(|c| c.id == id) else {
            return Ok(false);
        };
        // The index first (Group B R1 H3): a save refused because another window changed this credential must not
        // have destroyed its secret already.
        let old = self.index.remove(pos);
        if let Err(e) = self.save() {
            self.index.insert(pos.min(self.index.len()), old);
            self.adopt_disk();
            return Err(e);
        }
        if let Err(e) = self.delete_items(&old) {
            // The keychain refused: the row comes back, so nothing changed (best effort if this save fails too).
            let at = pos.min(self.index.len());
            self.index.insert(at, old);
            let _ = self.save();
            return Err(e);
        }
        self.rejected.remove(id);
        Ok(true)
    }

    /// Merges independent edits by credential id and commits the index in one SQLite transaction.
    /// Conflicting edits to the same credential are refused.
    pub fn save(&mut self) -> Result<()> {
        let path = self.path.clone();
        let mut merged = None;
        let mut clash = None;
        let result = profile_db::update(&path, self.index_key, |current| {
            let theirs = match current {
                Some(bytes) => parse_index(&path, bytes)?,
                None => Vec::new(),
            };
            let index = merge_keyed(&self.base, &self.index, &theirs, |c| c.id.as_str())
                .map_err(|_| {
                    clash = Some(theirs);
                    Error::Invalid(
                        "this credential was also changed in another MyXterm window at the same time; that version was kept and nothing was saved here"
                            .into(),
                    )
                })?;
            let bytes = encode_index(&path, &index)?;
            merged = Some(index);
            Ok(bytes)
        });
        if let Err(e) = result {
            self.on_disk = clash;
            return Err(match e {
                Error::Io(_, source) => Error::Io(path, source),
                e => e,
            });
        }
        let index = merged.expect("a committed write has a merged credential index");
        self.index = index.clone();
        self.base = index;
        Ok(())
    }
}

impl<S: SecretStore> CredentialStore<S> {
    /// After a refused save and its rollback: adopts the current persisted index.
    fn adopt_disk(&mut self) {
        if let Some(index) = self.on_disk.take() {
            self.base = index.clone();
            self.index = index;
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(PathBuf::new(), e)
    }
}

fn encode_index(path: &Path, credentials: &[IndexEntry]) -> Result<Vec<u8>> {
    if credentials.len() > MAX_CREDENTIALS {
        return Err(Error::Invalid(format!(
            "at most {MAX_CREDENTIALS} credentials"
        )));
    }
    let bytes = serde_json::to_vec(&Index {
        version: INDEX_VERSION,
        credentials: credentials.to_vec(),
    })
    .map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
    if bytes.len() > MAX_INDEX_BYTES {
        return Err(Error::Invalid(format!(
            "credential index exceeds {MAX_INDEX_BYTES} bytes"
        )));
    }
    Ok(bytes)
}

/// Checks the index size, version, credential count, field values and unique ids.
fn parse_index(path: &Path, bytes: &[u8]) -> Result<Vec<IndexEntry>> {
    if bytes.len() > MAX_INDEX_BYTES {
        return Err(Error::Parse(
            path.to_path_buf(),
            format!("credential index exceeds {MAX_INDEX_BYTES} bytes"),
        ));
    }
    let index: Index = serde_json::from_slice(bytes)
        .map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
    if index.version > INDEX_VERSION {
        return Err(Error::Parse(
            path.to_path_buf(),
            format!(
                "credential index version {} is newer than this MyXterm supports ({INDEX_VERSION})",
                index.version
            ),
        ));
    }
    if index.credentials.len() > MAX_CREDENTIALS {
        return Err(Error::Parse(
            path.to_path_buf(),
            format!("more than {MAX_CREDENTIALS} credentials"),
        ));
    }
    let mut seen = HashSet::new();
    for c in &index.credentials {
        c.validate()
            .map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
        if !seen.insert(c.id.as_str()) {
            return Err(Error::Parse(
                path.to_path_buf(),
                format!("duplicate credential id `{}`", c.id),
            ));
        }
    }
    Ok(index.credentials)
}

#[cfg(test)]
mod tests {
    // The password-manager tests run on Unix only (sources are refused on Windows), so some of their helpers are
    // unused in a Windows build.
    #![cfg_attr(windows, allow(unused_imports, dead_code))]
    use super::*;
    use crate::MemoryStore;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jettyterm-vault-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(profile_db::FILE_NAME)
    }

    #[test]
    fn only_local_login_passwords_can_be_displayed() {
        let mut store =
            CredentialStore::load(tmp("display-password"), MemoryStore::default()).unwrap();
        let password = Secret::new(b"synthetic password".to_vec());
        let id = store.add(sample(), &password).unwrap();
        assert_eq!(
            store.password_for_display(&id).unwrap().expose(),
            password.expose()
        );
        let passphrase = store
            .add(
                Credential::new("Key passphrase", Kind::KeyPassphrase),
                &password,
            )
            .unwrap();
        assert!(store.password_for_display(&passphrase).is_err());
        assert!(store.password_for_display("missing").is_err());
        #[cfg(unix)]
        {
            let external = store.add_external(op_credential()).unwrap();
            assert!(store.password_for_display(&external).is_err());
        }
    }

    fn stored_index(path: &Path) -> Vec<u8> {
        profile_db::read(path, CREDENTIALS_KEY).unwrap().unwrap()
    }

    fn write_index(path: &Path, bytes: &[u8]) {
        profile_db::update::<std::io::Error>(path, CREDENTIALS_KEY, |_| Ok(bytes.to_vec()))
            .unwrap();
    }

    fn sample() -> Credential {
        let mut c = Credential::new("Lab admin", Kind::Password);
        c.username = Some("labadmin".into());
        c.hosts = vec!["*.lab.example".into(), "10.0.0.*".into()];
        c.require_presence = true;
        c
    }

    #[test]
    fn legacy_index_and_lock_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(profile_db::FILE_NAME);
        let legacy = dir.path().join("credentials.toml");
        let lock = dir.path().join(".credentials.toml.lock");
        let old = b"[[credential]]\nid = \"c-old\"\nlabel = \"Old login\"\n";
        std::fs::write(&legacy, old).unwrap();
        std::fs::write(&lock, b"legacy lock").unwrap();
        profile_db::update::<std::io::Error>(&db, "settings", |_| Ok(b"settings".to_vec()))
            .unwrap();

        let mut store = CredentialStore::load(&db, MemoryStore::new()).unwrap();
        assert!(store.list().is_empty());
        store
            .add(sample(), &Secret::from_slice(b"new password"))
            .unwrap();
        assert_eq!(
            CredentialStore::load(&db, MemoryStore::new())
                .unwrap()
                .list()
                .len(),
            1
        );
        assert_eq!(std::fs::read(legacy).unwrap(), old);
        assert_eq!(std::fs::read(lock).unwrap(), b"legacy lock");
        assert!(!dir.path().join("credentials.toml.bak").exists());
        assert_eq!(
            profile_db::read(&db, "settings").unwrap().unwrap(),
            b"settings"
        );
    }

    /// A store that counts reads and can fail writes (keychain locked / access denied).
    #[derive(Default)]
    struct TestStore {
        fail_set: AtomicBool,
        gets: AtomicUsize,
        inner: MemoryStore,
    }

    impl SecretStore for TestStore {
        fn get(&self, id: &str) -> Result<Option<Secret>> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            self.inner.get(id)
        }
        fn set(&self, id: &str, secret: &Secret) -> Result<()> {
            if self.fail_set.load(Ordering::SeqCst) {
                Err(Error::Backend("keychain locked".into()))
            } else {
                self.inner.set(id, secret)
            }
        }
        fn delete(&self, id: &str) -> Result<bool> {
            self.inner.delete(id)
        }
    }

    #[test]
    fn round_trip_index_in_file_scope_in_keychain() {
        let p = tmp("roundtrip");
        let store = TestStore::default();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        assert!(s.list().is_empty());
        let id = s
            .add(sample(), &Secret::from_slice(b"s3cr3t-value-123"))
            .expect("add");
        let id2 = s
            .add(
                Credential::new("Deploy key", Kind::KeyPassphrase),
                &Secret::from_slice(b"passphrase-xyz"),
            )
            .expect("add 2");

        // Reload + list never touches the keychain.
        store.gets.store(0, Ordering::SeqCst);
        let s2 = CredentialStore::load(&p, &store).expect("reload");
        assert_eq!(s2.list().len(), 2);
        let e = s2.get(&id).expect("present");
        assert_eq!(e.label, "Lab admin");
        assert_eq!(e.kind, Kind::Password);
        assert!(e.require_presence);
        assert_eq!(s2.get(&id2).expect("present").kind, Kind::KeyPassphrase);
        assert_eq!(
            store.gets.load(Ordering::SeqCst),
            0,
            "listing read the keychain"
        );

        let c = s2.details(&id).expect("details");
        assert_eq!(c.username.as_deref(), Some("labadmin"));
        assert_eq!(c.hosts, vec!["*.lab.example", "10.0.0.*"]);
        assert!(c.require_presence);
        assert_eq!(
            s2.release_for_host(&id, "x.lab.example")
                .expect("secret")
                .secret
                .expose(),
            b"s3cr3t-value-123"
        );

        // The file holds the index only: no secret, user name or host.
        let text = String::from_utf8(stored_index(&p)).expect("JSON");
        for needle in [
            "s3cr3t-value-123",
            "passphrase-xyz",
            "labadmin",
            "lab.example",
            "10.0.0",
        ] {
            assert!(!text.contains(needle), "{needle} leaked into the index");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn scope_fields_in_the_file_are_rejected_not_trusted() {
        let p = tmp("forged");
        for extra in [
            r#""hosts":["*"]"#,
            r#""username":"root""#,
            r#""password":"oops""#,
        ] {
            let forged = format!(r#"{{"credentials":[{{"id":"c-1","label":"x",{extra}}}]}}"#);
            write_index(&p, forged.as_bytes());
            assert!(matches!(
                CredentialStore::load(&p, MemoryStore::new()),
                Err(Error::Parse(..))
            ));
            assert_eq!(String::from_utf8(stored_index(&p)).expect("JSON"), forged);
        }
    }

    #[test]
    fn damaged_and_duplicate_files_are_errors() {
        let p = tmp("damaged");
        write_index(&p, b"not JSON");
        assert!(matches!(
            CredentialStore::load(&p, MemoryStore::new()),
            Err(Error::Parse(..))
        ));
        let dup = br#"{"credentials":[{"id":"c-1","label":"a"},{"id":"c-1","label":"b"}]}"#;
        write_index(&p, dup);
        assert!(matches!(
            CredentialStore::load(&p, MemoryStore::new()),
            Err(Error::Parse(..))
        ));
    }

    #[test]
    fn index_and_record_disagreeing_releases_nothing() {
        let p = tmp("inconsistent");
        let store = MemoryStore::new();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let id = s.add(sample(), &Secret::from_slice(b"pw")).expect("add");
        // Someone edits the index's kind.
        let mut index = parse_index(&p, &stored_index(&p)).unwrap();
        index[0].kind = Kind::KeyPassphrase;
        write_index(&p, &encode_index(&p, &index).unwrap());
        let s2 = CredentialStore::load(&p, &store).expect("reload");
        assert!(matches!(
            s2.release_for_host(&id, "fw1.lab.example"),
            Err(Error::Inconsistent(_))
        ));
        // A garbage keychain value is an error, never a release.
        store
            .set(&id, &Secret::from_slice(b"garbage"))
            .expect("set");
        assert!(matches!(
            s.release_for_host(&id, "fw1.lab.example"),
            Err(Error::Backend(_))
        ));
    }

    #[test]
    fn failed_secret_write_leaves_no_metadata() {
        let p = tmp("rollback");
        let store = TestStore::default();
        store.fail_set.store(true, Ordering::SeqCst);
        let mut s = CredentialStore::load(&p, &store).expect("load");
        assert!(matches!(
            s.add(sample(), &Secret::from_slice(b"pw")),
            Err(Error::Backend(_))
        ));
        assert!(s.list().is_empty());
        assert!(!p.exists(), "no index file may be written");

        // A failing rotate keeps the old secret.
        store.fail_set.store(false, Ordering::SeqCst);
        let id = s.add(sample(), &Secret::from_slice(b"old")).expect("add");
        store.fail_set.store(true, Ordering::SeqCst);
        assert!(s.rotate(&id, &Secret::from_slice(b"new")).is_err());
        assert_eq!(
            s.release_for_host(&id, "x.lab.example")
                .expect("secret")
                .secret
                .expose(),
            b"old"
        );
    }

    #[test]
    fn failed_index_save_removes_the_secret_again() {
        let p = tmp("savefail");
        // Make the parent "directory" a file so save fails.
        let parent = p.parent().expect("parent").to_path_buf();
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        std::fs::create_dir_all(parent.parent().expect("grandparent")).expect("mkdir");
        std::fs::write(&parent, "not a dir").expect("write");
        assert!(matches!(
            s.add(sample(), &Secret::from_slice(b"pw")),
            Err(Error::Io(..))
        ));
        assert!(s.list().is_empty());
        assert!(
            s.secrets().is_empty(),
            "the secret record must be rolled back"
        );
        let _ = std::fs::remove_file(&parent);
    }

    /// F-SEC-1: two MyXterm windows on one index: the other window's credential survives a save here, and renaming
    /// the same credential in both is refused, not overwritten.
    #[test]
    fn two_windows_merge_the_index_and_a_clash_is_refused() {
        let p = tmp("two-windows");
        // One keychain, as for two processes of one user.
        let keychain = Arc::new(MemoryStore::new());
        let mut a = CredentialStore::load(&p, keychain.clone()).expect("load");
        let id = a.add(sample(), &Secret::from_slice(b"one")).expect("add");
        let mut b = CredentialStore::load(&p, keychain.clone()).expect("second window");
        let other = a
            .add(sample(), &Secret::from_slice(b"two"))
            .expect("a adds");
        b.rename(&id, "Renamed in B")
            .expect("b renames, merging a's row");
        assert!(b.get(&other).is_some());
        let disk = CredentialStore::load(&p, MemoryStore::new()).expect("reload");
        assert_eq!(disk.list().len(), 2);
        assert_eq!(disk.get(&id).unwrap().label, "Renamed in B");
        a.rename(&other, "Renamed in A").expect("a, unrelated row");
        b.rename(&other, "Clash in B")
            .expect_err("same row in both");
        let disk = CredentialStore::load(&p, MemoryStore::new()).expect("reload");
        assert_eq!(disk.get(&other).unwrap().label, "Renamed in A");
        assert_eq!(disk.get(&id).unwrap().label, "Renamed in B");
        // B now shows A's label. A renames `id` again; B deleting it is refused and its secret is still there.
        assert_eq!(b.get(&other).unwrap().label, "Renamed in A");
        a.rename(&id, "Renamed in A too").expect("a");
        b.delete(&id)
            .expect_err("delete of a row changed in the other window");
        assert!(
            b.secrets.get(&id).expect("keychain").is_some(),
            "the secret survived the refused delete"
        );
        assert_eq!(b.get(&id).unwrap().label, "Renamed in A too");
    }

    #[test]
    fn edit_preserves_the_reference_and_only_replaces_a_supplied_password() {
        let path = tmp("edit");
        let backend = MemoryStore::new();
        let mut store = CredentialStore::load(&path, &backend).unwrap();
        let original = sample();
        let id = store
            .add(original.clone(), &Secret::from_slice(b"old"))
            .unwrap();

        let mut edited = store.details(&id).unwrap();
        edited.label = "New name".into();
        edited.username = Some("ops".into());
        store.update_with_secret(&id, edited.clone(), None).unwrap();

        let read = CredentialStore::load(&path, &backend).unwrap();
        let saved = read.details(&id).unwrap();
        assert_eq!(saved.label, "New name");
        assert_eq!(saved.username.as_deref(), Some("ops"));
        assert_eq!(saved.hosts, original.hosts);
        assert_eq!(saved.require_presence, original.require_presence);
        assert_eq!(read.password_for_display(&id).unwrap().expose(), b"old");

        edited.label = "Another name".into();
        edited.username = Some("admin".into());
        assert!(
            store
                .update_with_secret(&id, edited.clone(), Some(&Secret::new(Vec::new())))
                .is_err()
        );
        assert_eq!(store.details(&id).unwrap().label, "New name");
        assert_eq!(store.password_for_display(&id).unwrap().expose(), b"old");

        store.mark_rejected(&id);
        store
            .update_with_secret(&id, edited, Some(&Secret::from_slice(b"new")))
            .unwrap();
        assert!(!store.is_rejected(&id));
        let read = CredentialStore::load(&path, &backend).unwrap();
        assert_eq!(read.details(&id).unwrap().label, "Another name");
        assert_eq!(
            read.details(&id).unwrap().username.as_deref(),
            Some("admin")
        );
        assert_eq!(read.password_for_display(&id).unwrap().expose(), b"new");
    }

    #[test]
    fn conflicting_edit_rolls_back_the_replacement_password() {
        let path = tmp("edit-conflict");
        let backend = MemoryStore::new();
        let mut first = CredentialStore::load(&path, &backend).unwrap();
        let id = first.add(sample(), &Secret::from_slice(b"old")).unwrap();
        let mut other = CredentialStore::load(&path, &backend).unwrap();
        let mut edit = other.details(&id).unwrap();
        first.rename(&id, "Saved elsewhere").unwrap();
        edit.label = "Conflicting name".into();
        edit.username = Some("other-user".into());
        assert!(
            other
                .update_with_secret(&id, edit, Some(&Secret::from_slice(b"new")))
                .is_err()
        );

        let saved = other.details(&id).unwrap();
        assert_eq!(saved.label, "Saved elsewhere");
        assert_eq!(saved.username, sample().username);
        assert_eq!(other.password_for_display(&id).unwrap().expose(), b"old");
    }

    #[test]
    fn rotate_rename_update_delete() {
        let p = tmp("crud");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = s.add(sample(), &Secret::from_slice(b"one")).expect("add");
        s.rotate(&id, &Secret::from_slice(b"two")).expect("rotate");
        assert_eq!(
            s.release_for_host(&id, "x.lab.example")
                .expect("secret")
                .secret
                .expose(),
            b"two"
        );
        assert_eq!(
            s.details(&id).expect("details").hosts.len(),
            2,
            "rotate keeps the scope"
        );

        s.rename(&id, "Lab admin (new)").expect("rename");
        let mut c = s.details(&id).expect("details");
        c.hosts = vec!["core-*.dc1".into()];
        c.username = Some("ops".into());
        c.id = "ignored".into();
        s.update(&id, c).expect("update");
        let c = s.details(&id).expect("same id kept");
        assert_eq!(c.label, "Lab admin (new)");
        assert_eq!(c.hosts, vec!["core-*.dc1"]);
        assert_eq!(c.username.as_deref(), Some("ops"));
        assert_eq!(
            s.release_for_host(&id, "core-1.dc1")
                .expect("secret")
                .secret
                .expose(),
            b"two",
            "update keeps the secret"
        );
        assert_eq!(
            CredentialStore::load(&p, MemoryStore::new())
                .expect("reload")
                .get(&id)
                .expect("row")
                .label,
            "Lab admin (new)"
        );

        assert!(matches!(s.rename(&id, "  "), Err(Error::Invalid(_))));
        assert!(matches!(s.rename(&id, "a\nb"), Err(Error::Invalid(_))));
        assert!(matches!(
            s.rotate("c-missing", &Secret::from_slice(b"x")),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            s.rotate(&id, &Secret::new(Vec::new())),
            Err(Error::Invalid(_))
        ));

        assert!(s.delete(&id).expect("delete"));
        assert!(s.get(&id).is_none());
        assert!(
            s.secrets().is_empty(),
            "delete removes the secret record too"
        );
        assert!(!s.delete(&id).expect("delete again"));
        assert!(
            CredentialStore::load(&p, MemoryStore::new())
                .expect("reload")
                .list()
                .is_empty()
        );
    }

    #[test]
    fn invalid_input_is_rejected() {
        let p = tmp("patterns");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        for bad in ["", "host name", "a/b", "?x", "x\n"] {
            let mut c = sample();
            c.hosts = vec![bad.into()];
            assert!(
                matches!(s.add(c, &Secret::from_slice(b"x")), Err(Error::Invalid(_))),
                "{bad:?}"
            );
        }
        let mut c = sample();
        c.username = Some("a\u{7}".into());
        assert!(matches!(
            s.add(c, &Secret::from_slice(b"x")),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            s.add(sample(), &Secret::new(vec![b'x'; MAX_SECRET + 1])),
            Err(Error::Invalid(_))
        ));
        // 64 long patterns exceed the portable 2560-byte record limit.
        let mut big = sample();
        big.hosts = (0..64)
            .map(|i| format!("{i:02}{}", "h".repeat(60)))
            .collect();
        assert!(matches!(
            s.add(big, &Secret::from_slice(b"x")),
            Err(Error::Invalid(_))
        ));
        assert!(s.secrets().is_empty());
    }

    #[test]
    fn allows_host_and_release_use_the_keychain_scope() {
        let p = tmp("hosts");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = s.add(sample(), &Secret::from_slice(b"pw")).expect("add");
        let allows = |h: &str| s.allows_host(&id, h).expect("allows_host");
        assert!(allows("fw1.lab.example"));
        assert!(allows("FW1.LAB.EXAMPLE"));
        assert!(allows("a.b.lab.example"));
        assert!(allows("10.0.0.7"));
        assert!(!allows("lab.example"));
        assert!(!allows("fw1.lab.example.evil.com"));
        assert!(!allows("10.0.1.7"));
        assert!(
            !s.allows_host("c-unknown", "fw1.lab.example")
                .expect("unknown")
        );
        assert!(matches!(
            s.release_for_host(&id, "evil.com"),
            Err(Error::HostNotAllowed { .. })
        ));
        let r = s.release_for_host(&id, "fw1.lab.example").expect("allowed");
        assert_eq!(r.secret.expose(), b"pw");
        assert_eq!(r.username.as_deref(), Some("labadmin"));
        assert_eq!(
            format!("{r:?}"),
            "Release { username: Some(\"labadmin\"), secret: Secret(***) }"
        );

        let any = s
            .add(
                Credential::new("Any", Kind::Password),
                &Secret::from_slice(b"x"),
            )
            .expect("add");
        assert!(s.allows_host(&any, "anything.at.all").expect("any"));

        // A secret record missing behind an index row is reported, never silently replaced.
        s.secrets().delete(&any).expect("delete");
        assert!(matches!(s.secret(&any), Err(Error::MissingSecret(_))));
        assert!(matches!(
            s.allows_host(&any, "x"),
            Err(Error::MissingSecret(_))
        ));
    }

    #[test]
    fn rejected_credentials_are_not_released_until_rotated_or_confirmed() {
        let p = tmp("rejected");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = s.add(sample(), &Secret::from_slice(b"stale")).expect("add");
        s.mark_rejected(&id);
        assert!(s.is_rejected(&id));
        assert!(matches!(
            s.release_for_host(&id, "fw1.lab.example"),
            Err(Error::Rejected(_))
        ));
        s.confirm(&id);
        assert!(s.release_for_host(&id, "fw1.lab.example").is_ok());
        s.mark_rejected(&id);
        s.rotate(&id, &Secret::from_slice(b"fresh"))
            .expect("rotate");
        assert!(!s.is_rejected(&id));
        assert_eq!(
            s.release_for_host(&id, "fw1.lab.example")
                .expect("release")
                .secret
                .expose(),
            b"fresh"
        );
        s.mark_rejected("c-unknown");
        assert!(!s.is_rejected("c-unknown"));
    }

    // ---------- External sources (VAULT-102) ----------

    use crate::external::{
        BitwardenField, CliText, ExecIdentity, ExternalRef, FetchContext, FetchOptions, Problem,
        Provider, ProviderKind, Providers, TrustProblem, Version,
    };

    const CANARY: &str = "CANARY-EXT-5eb63bbbe0";

    fn fake_identity(kind: ProviderKind) -> ExecIdentity {
        ExecIdentity {
            provider: kind,
            found_at: PathBuf::from("/fake/bin/cli"),
            canonical: PathBuf::from("/fake/bin/cli"),
            executed: PathBuf::from("/fake/bin/cli"),
            standard_dir: true,
            owner_uid: Some(0),
            owner_name: Some("root".into()),
            dev: 1,
            ino: 2,
            size: 3,
            mtime_secs: 4,
            mtime_nanos: 5,
        }
    }

    /// An in-process provider that counts fetches and returns a fixed answer. Its executable identity is fixed;
    /// `changed` makes it report a different file.
    struct FakeProvider {
        kind: ProviderKind,
        calls: Arc<AtomicUsize>,
        answer: fn() -> Result<Secret>,
        confirmed: Mutex<Option<ExecIdentity>>,
        changed: Arc<AtomicBool>,
    }

    impl Provider for FakeProvider {
        fn kind(&self) -> ProviderKind {
            self.kind
        }
        fn identity(&self) -> Result<ExecIdentity> {
            let mut id = fake_identity(self.kind);
            if self.changed.load(Ordering::SeqCst) {
                id.size += 1;
            }
            Ok(id)
        }
        fn confirmed(&self) -> Option<ExecIdentity> {
            self.confirmed.lock().expect("lock").clone()
        }
        fn set_confirmed(&self, identity: Option<ExecIdentity>) {
            *self.confirmed.lock().expect("lock") = identity;
        }
        fn available(&self) -> Result<Version> {
            Ok(Version {
                identity: self.verify()?,
                version: "fake".into(),
            })
        }
        fn fetch(&self, r: &ExternalRef, _ctx: &FetchContext<'_>) -> Result<Secret> {
            assert_eq!(r.kind(), self.kind);
            self.verify()?;
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.answer)()
        }
    }

    struct Fakes {
        providers: Arc<Providers>,
        calls: Arc<AtomicUsize>,
        changed: Arc<AtomicBool>,
    }

    fn fake_providers(answer: fn() -> Result<Secret>) -> Fakes {
        let calls = Arc::new(AtomicUsize::new(0));
        let changed = Arc::new(AtomicBool::new(false));
        let mk = |kind| -> Box<dyn Provider> {
            Box::new(FakeProvider {
                kind,
                calls: calls.clone(),
                answer,
                confirmed: Mutex::new(None),
                changed: changed.clone(),
            })
        };
        Fakes {
            providers: Arc::new(Providers::new(
                mk(ProviderKind::OnePassword),
                mk(ProviderKind::Bitwarden),
                mk(ProviderKind::KeePassXc),
            )),
            calls,
            changed,
        }
    }

    /// A store over `secrets` with fake providers, each executable already confirmed (kept in `secrets`).
    fn confirmed_store<S: SecretStore>(p: &Path, secrets: S, f: &Fakes) -> CredentialStore<S> {
        let s = CredentialStore::load(p, secrets)
            .expect("load")
            .with_providers(f.providers.clone());
        for k in ProviderKind::ALL {
            s.confirm_provider(&fake_identity(k)).expect("confirm");
        }
        s
    }

    fn op_credential() -> Credential {
        let mut c = Credential::new("Core switches (1Password)", Kind::Password);
        c.username = Some("netops".into());
        c.hosts = vec!["*.core.example".into()];
        c.source = Some(ExternalRef::OnePassword {
            item_ref: "op://Network/core-sw/password".into(),
        });
        c
    }

    /// prepare → fetch (worker thread) → finish.
    fn release<S: SecretStore>(s: &CredentialStore<S>, id: &str, host: &str) -> Result<Release> {
        let p = s.prepare_release(id, host)?;
        let secret = s.fetch(&p, FetchOptions::default()).wait_result()?;
        s.finish_release(p, secret)
    }

    /// Windows can't yet stop a password-manager CLI and its helpers, so external sources are refused there, before
    /// anything is stored (the Unix-only tests above cover the feature itself).
    #[test]
    fn windows_refuses_password_manager_sources() {
        let p = tmp("ext-windows");
        let store = TestStore::default();
        let f = fake_providers(|| Ok(Secret::from_slice(CANARY.as_bytes())));
        let mut s = confirmed_store(&p, &store, &f);
        let r = s.add_external(op_credential());
        if cfg!(windows) {
            assert!(
                matches!(
                    r,
                    Err(Error::Provider {
                        problem: Problem::UnsupportedOs,
                        ..
                    })
                ),
                "{r:?}"
            );
            assert!(s.list().is_empty(), "nothing is stored");
        } else {
            assert!(r.is_ok(), "{r:?}");
        }
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn external_source_lives_in_the_keychain_record_and_the_index_only_names_the_provider() {
        let p = tmp("ext-roundtrip");
        let store = TestStore::default();
        let f = fake_providers(|| Ok(Secret::from_slice(CANARY.as_bytes())));
        let mut s = confirmed_store(&p, &store, &f);
        let id = s.add_external(op_credential()).expect("add");
        let mut bw = Credential::new("Bitwarden one", Kind::Password);
        bw.hosts = vec!["fw1.example".into()];
        bw.source = Some(ExternalRef::Bitwarden {
            item_id: "0b2c5f3e-1a2b-4c3d-9e8f-0123456789ab".into(),
            field: BitwardenField::Password,
        });
        let id_bw = s.add_external(bw).expect("add bw");

        let text = String::from_utf8(stored_index(&p)).expect("JSON");
        assert!(text.contains(r#""provider":"onepassword""#), "{text}");
        assert!(text.contains(r#""provider":"bitwarden""#), "{text}");
        for needle in [
            "op://", "core-sw", "Network", "0b2c5f3e", "netops", CANARY, "/fake",
        ] {
            assert!(!text.contains(needle), "{needle} leaked into the index");
        }

        store.gets.store(0, Ordering::SeqCst);
        let s2 = CredentialStore::load(&p, &store)
            .expect("reload")
            .with_providers(f.providers.clone());
        assert_eq!(
            s2.get(&id).expect("row").provider,
            Some(ProviderKind::OnePassword)
        );
        assert_eq!(
            store.gets.load(Ordering::SeqCst),
            0,
            "listing read the keychain"
        );
        assert_eq!(
            s2.details(&id).expect("details").source,
            op_credential().source
        );
        assert_eq!(
            s2.details(&id_bw)
                .expect("details")
                .source
                .map(|r| r.kind()),
            Some(ProviderKind::Bitwarden)
        );
        let plain = s
            .add(sample(), &Secret::from_slice(b"pw"))
            .expect("add plain");
        assert_eq!(
            &store.get(&plain).expect("get").expect("some").expose()[..4],
            RECORD_MAGIC_V4
        );
        assert_eq!(
            &store.get(&id).expect("get").expect("some").expose()[..4],
            b"MXK\x02"
        );
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn external_login_passwords_can_be_saved_without_a_host_scope() {
        let p = tmp("ext-no-scope");
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut store = confirmed_store(&p, MemoryStore::new(), &f);
        let database_path = p.with_file_name("test.kdbx");
        std::fs::create_dir_all(database_path.parent().unwrap()).unwrap();
        std::fs::write(&database_path, []).unwrap();
        let providers = [
            op_credential().source.unwrap(),
            ExternalRef::Bitwarden {
                item_id: "0b2c5f3e-1a2b-4c3d-9e8f-0123456789ab".into(),
                field: BitwardenField::Password,
            },
            ExternalRef::KeePassXc {
                database_path,
                entry_path: "Network/core-switch".into(),
            },
        ];
        for source in providers {
            let mut credential = Credential::new(source.kind().name(), Kind::Password);
            credential.source = Some(source.clone());
            let id = store.add_external(credential).expect("save without hosts");
            let saved = store.details(&id).expect("read saved reference");
            assert!(saved.hosts.is_empty());
            assert_eq!(saved.source, Some(source));
            let mut destination = Destination::legacy("target.example");
            assert!(store.prepare_release_to(&id, &destination).is_ok());
            destination.exact_scope = true;
            assert!(matches!(
                store.prepare_release_to(&id, &destination),
                Err(Error::ScopeNotExact { .. })
            ));
            destination.exact_scope = false;
            destination.prod = true;
            assert!(matches!(
                store.prepare_release_to(&id, &destination),
                Err(Error::AnyHostToProd(_))
            ));
            destination.prod = false;
            destination.encrypted = false;
            assert!(matches!(
                store.prepare_release_to(&id, &destination),
                Err(Error::Unencrypted { .. })
            ));
        }
        let mut passphrase = op_credential();
        passphrase.kind = Kind::KeyPassphrase;
        passphrase.hosts.clear();
        assert!(matches!(
            store.add_external(passphrase),
            Err(Error::Invalid(_))
        ));
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn prepare_checks_scope_and_rejected_before_any_fetch_and_describes_the_card() {
        let p = tmp("ext-scope");
        let f = fake_providers(|| Ok(Secret::from_slice(CANARY.as_bytes())));
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");

        let e = s
            .prepare_release(&id, "evil.example")
            .expect_err("out of scope");
        assert!(matches!(e, Error::HostNotAllowed { .. }));
        s.mark_rejected(&id);
        assert!(matches!(
            s.prepare_release(&id, "sw1.core.example"),
            Err(Error::Rejected(_))
        ));
        s.confirm(&id);
        assert_eq!(
            f.calls.load(Ordering::SeqCst),
            0,
            "provider asked before the checks passed"
        );

        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        assert_eq!(pending.provider(), Some(ProviderKind::OnePassword));
        assert_eq!(
            pending.card_text(),
            "Fetch op://Network/core-sw/password from 1Password for netops@sw1.core.example"
        );
        assert_eq!(
            pending.executable.as_ref().map(|i| i.canonical.clone()),
            Some(PathBuf::from("/fake/bin/cli"))
        );
        assert_eq!(f.calls.load(Ordering::SeqCst), 0, "prepare must not fetch");
        assert!(!format!("{pending:?}").contains(CANARY));

        let r = s.finish_release(
            pending,
            s.fetch(
                &s.prepare_release(&id, "sw1.core.example").expect("p"),
                FetchOptions::default(),
            )
            .wait_result()
            .expect("fetch"),
        );
        let r = r.expect("release");
        assert_eq!(r.secret.expose(), CANARY.as_bytes());
        assert_eq!(r.username.as_deref(), Some("netops"));
        assert!(!format!("{r:?}").contains(CANARY));
        // Never cached: every release asks again.
        release(&s, &id, "sw1.core.example").expect("again");
        assert_eq!(f.calls.load(Ordering::SeqCst), 2);
        // The synchronous API refuses external sources instead of blocking the caller.
        let e = s
            .release_for_host(&id, "sw1.core.example")
            .expect_err("sync");
        assert!(e.to_string().contains("prepare_release"), "{e}");
        assert_eq!(f.calls.load(Ordering::SeqCst), 2);
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn fetch_runs_on_a_worker_thread_not_the_callers() {
        let p = tmp("ext-thread");
        static CALLER: OnceLock<std::thread::ThreadId> = OnceLock::new();
        static WORKER: OnceLock<std::thread::ThreadId> = OnceLock::new();
        let f = fake_providers(|| {
            let _ = WORKER.set(std::thread::current().id());
            Ok(Secret::from_slice(b"x"))
        });
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        let _ = CALLER.set(std::thread::current().id());
        release(&s, &id, "sw1.core.example").expect("release");
        assert_ne!(CALLER.get(), WORKER.get());
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn an_unconfirmed_or_changed_executable_blocks_the_release() {
        let p = tmp("ext-trust");
        let store = MemoryStore::new();
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = CredentialStore::load(&p, &store)
            .expect("load")
            .with_providers(f.providers.clone());
        let id = s.add_external(op_credential()).expect("add");
        let e = s
            .prepare_release(&id, "sw1.core.example")
            .expect_err("unconfirmed");
        let Error::Untrusted(u) = &e else {
            panic!("{e:?}")
        };
        assert_eq!(u.problem, TrustProblem::NotConfirmed);
        assert_eq!(u.found, Some(fake_identity(ProviderKind::OnePassword)));

        // Confirmed: kept in the keychain (not the index), survives a reload.
        s.confirm_provider(&fake_identity(ProviderKind::OnePassword))
            .expect("confirm");
        assert!(store.get("trust.onepassword").expect("get").is_some());
        assert!(
            !String::from_utf8(stored_index(&p))
                .expect("JSON")
                .contains("trust")
        );
        let f2 = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let s2 = CredentialStore::load(&p, &store)
            .expect("reload")
            .with_providers(f2.providers.clone());
        release(&s2, &id, "sw1.core.example").expect("confirmed after reload");

        // The file changes: blocked before the card, and a stale confirmation can't be replayed.
        f2.changed.store(true, Ordering::SeqCst);
        let e = s2
            .prepare_release(&id, "sw1.core.example")
            .expect_err("changed");
        assert!(
            matches!(&e, Error::Untrusted(u) if u.problem == TrustProblem::Changed),
            "{e:?}"
        );
        assert!(matches!(
            s2.confirm_provider(&fake_identity(ProviderKind::OnePassword)),
            Err(Error::Untrusted(_))
        ));
        assert_eq!(f2.calls.load(Ordering::SeqCst), 1);
        s2.forget_provider(ProviderKind::OnePassword)
            .expect("forget");
        assert!(store.get("trust.onepassword").expect("get").is_none());
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn a_credential_changed_during_the_fetch_is_not_released() {
        let p = tmp("ext-generation");
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        let secret = s
            .fetch(&pending, FetchOptions::default())
            .wait_result()
            .expect("fetch");
        let mut moved = op_credential();
        moved.source = Some(ExternalRef::OnePassword {
            item_ref: "op://Network/other/password".into(),
        });
        s.update(&id, moved).expect("update");
        assert!(matches!(
            s.finish_release(pending, secret),
            Err(Error::Inconsistent(_))
        ));
        // An unrelated change is fine.
        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        let secret = s
            .fetch(&pending, FetchOptions::default())
            .wait_result()
            .expect("fetch");
        s.add(sample(), &Secret::from_slice(b"pw"))
            .expect("unrelated");
        s.finish_release(pending, secret).expect("still fine");
        // Deleted meanwhile: refused.
        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        let secret = s
            .fetch(&pending, FetchOptions::default())
            .wait_result()
            .expect("fetch");
        s.delete(&id).expect("delete");
        assert!(s.finish_release(pending, secret).is_err());
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn provider_failure_is_an_error_never_a_fallback() {
        let p = tmp("ext-fail");
        let f = fake_providers(|| {
            Err(Error::Locked {
                provider: ProviderKind::OnePassword,
                cli_text: CliText::None,
            })
        });
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        assert!(matches!(
            release(&s, &id, "sw1.core.example"),
            Err(Error::Locked { .. })
        ));
        assert_eq!(f.calls.load(Ordering::SeqCst), 1);

        // Oversized or empty answers are refused like a stored secret would be, without echoing the value.
        let f = fake_providers(|| {
            Ok(Secret::new(
                CANARY.repeat(MAX_SECRET / CANARY.len() + 1).into_bytes(),
            ))
        });
        let mut s = confirmed_store(&tmp("ext-big"), MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        let e = release(&s, &id, "sw1.core.example").expect_err("too big");
        assert!(
            matches!(
                &e,
                Error::Provider {
                    problem: Problem::TooLong,
                    ..
                }
            ),
            "{e:?}"
        );
        assert!(!e.to_string().contains(CANARY));
        assert!(!format!("{e:?}").contains(CANARY));

        let f = fake_providers(|| Ok(Secret::new(Vec::new())));
        let mut s = confirmed_store(&tmp("ext-empty"), MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        assert!(matches!(
            release(&s, &id, "sw1.core.example"),
            Err(Error::Provider {
                problem: Problem::Empty,
                ..
            })
        ));
    }

    /// F19: no unscoped route to a password or a provider.
    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn secret_is_only_for_stored_key_passphrases() {
        let p = tmp("ext-secret");
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let pw = s.add(sample(), &Secret::from_slice(b"pw")).expect("add");
        assert!(matches!(s.secret(&pw), Err(Error::Invalid(_))));
        let key = s
            .add(
                Credential::new("Deploy key", Kind::KeyPassphrase),
                &Secret::from_slice(b"pp"),
            )
            .expect("add key");
        assert_eq!(s.secret(&key).expect("passphrase").expose(), b"pp");
        let mut ext_key = op_credential();
        ext_key.kind = Kind::KeyPassphrase;
        let ext = s.add_external(ext_key).expect("add ext key");
        assert!(matches!(s.secret(&ext), Err(Error::Invalid(_))));
        let ext_pw = s.add_external(op_credential()).expect("add ext");
        assert!(matches!(s.secret(&ext_pw), Err(Error::Invalid(_))));
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn external_credentials_reject_stored_secret_operations() {
        let p = tmp("ext-ops");
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        assert!(matches!(
            s.add(op_credential(), &Secret::from_slice(b"pw")),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(s.add_external(sample()), Err(Error::Invalid(_))));
        let mut bad = op_credential();
        bad.source = Some(ExternalRef::OnePassword {
            item_ref: "op://only/two".into(),
        });
        assert!(matches!(s.add_external(bad), Err(Error::Invalid(_))));
        let mut missing_db = op_credential();
        missing_db.source = Some(ExternalRef::KeePassXc {
            database_path: std::env::temp_dir().join("jettyterm-no-such-db.kdbx"),
            entry_path: "e".into(),
        });
        assert!(matches!(s.add_external(missing_db), Err(Error::Invalid(_))));
        assert!(s.list().is_empty(), "nothing saved after refused adds");

        let id = s.add_external(op_credential()).expect("add");
        let e = s
            .rotate(&id, &Secret::from_slice(b"new"))
            .expect_err("rotate external");
        assert!(e.to_string().contains("1Password"), "{e}");
        let mut plain = op_credential();
        plain.source = None;
        assert!(matches!(s.update(&id, plain), Err(Error::Invalid(_))));
        let mut moved = op_credential();
        moved.source = Some(ExternalRef::OnePassword {
            item_ref: "op://Network/core-sw-2/password".into(),
        });
        s.update(&id, moved.clone()).expect("update ref");
        assert_eq!(s.details(&id).expect("details").source, moved.source);

        let plain_id = s
            .add(sample(), &Secret::from_slice(b"old-stored-secret"))
            .expect("add plain");
        let mut to_ext = sample();
        to_ext.source = op_credential().source;
        s.update(&plain_id, to_ext).expect("to external");
        assert_eq!(
            s.get(&plain_id).expect("row").provider,
            Some(ProviderKind::OnePassword)
        );
        assert_eq!(
            release(&s, &plain_id, "fw1.lab.example")
                .expect("release")
                .secret
                .expose(),
            b"x"
        );
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn index_provider_hint_disagreeing_with_the_record_releases_nothing() {
        let p = tmp("ext-inconsistent");
        let store = MemoryStore::new();
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, &store, &f);
        let id = s.add_external(op_credential()).expect("add");
        let plain = s.add(sample(), &Secret::from_slice(b"pw")).expect("add");
        let mut index = parse_index(&p, &stored_index(&p)).unwrap();
        index.iter_mut().find(|row| row.id == id).unwrap().provider = None;
        index
            .iter_mut()
            .find(|row| row.id == plain)
            .unwrap()
            .provider = Some(ProviderKind::Bitwarden);
        write_index(&p, &encode_index(&p, &index).unwrap());
        let s2 = CredentialStore::load(&p, &store)
            .expect("reload")
            .with_providers(f.providers.clone());
        for (cid, host) in [(&id, "sw1.core.example"), (&plain, "fw1.lab.example")] {
            assert!(
                matches!(s2.prepare_release(cid, host), Err(Error::Inconsistent(_))),
                "{cid}"
            );
        }
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn malformed_v2_records_are_errors() {
        let p = tmp("ext-malformed");
        let store = MemoryStore::new();
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, &store, &f);
        let id = s.add_external(op_credential()).expect("add");
        let good = Secret::from_slice(store.get(&id).expect("get").expect("some").expose());
        let tamper = |fx: &dyn Fn(&mut Vec<u8>)| {
            let mut b = good.expose().to_vec();
            fx(&mut b);
            store.set(&id, &Secret::new(b)).expect("set");
            s.prepare_release(&id, "sw1.core.example")
        };
        assert!(matches!(
            tamper(&|b| {
                let n = b.len();
                b[n - 1] = 1;
                b.push(b'z');
            }),
            Err(Error::Backend(_))
        ));
        let tag_at = good.expose().len() - 4 - 2 - "op://Network/core-sw/password".len() - 1;
        assert!(matches!(tamper(&|b| b[tag_at] = 9), Err(Error::Backend(_))));
        assert!(matches!(
            tamper(&|b| {
                let start = tag_at + 3;
                b[start..start + 5].copy_from_slice(b"xx://");
            }),
            Err(Error::Backend(_))
        ));
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn glob_matching() {
        assert!(host_matches("*", ""));
        assert!(host_matches("*", "x"));
        assert!(host_matches("a*b*c", "aXXbYYc"));
        assert!(host_matches("a*b*c", "abc"));
        assert!(!host_matches("a*b*c", "abcd"));
        assert!(host_matches("**", "zz"));
        assert!(!host_matches("host", "host2"));
        assert!(host_matches("Host", "hOST"));
        assert!(host_matches("*-sw-*.dc1", "core-sw-02.dc1"));
        // Pathological pattern stays fast (no exponential backtracking).
        let long = "a".repeat(255);
        assert!(!host_matches(&"*a".repeat(100), &format!("{long}b")));
    }
}
