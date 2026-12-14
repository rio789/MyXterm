//! OpenSSH `known_hosts` reading, matching and atomic appending (SSH-008).
//!
//! Supported: plain host patterns with `*` / `?` wildcards and `!` negation, `[host]:port` entries, hashed `|1|salt|hash`
//! entries (HMAC-SHA1, as OpenSSH's `HashKnownHosts`), `#` comments and the `@revoked` / `@cert-authority` markers.
//! Host certificates are not validated yet, so a host that is covered only by an `@cert-authority` line is **refused**
//! rather than offered as "unknown": trust-on-first-use there would silently downgrade the administrator's CA policy.
//!
//! A line whose host field parses but whose key does not (an `ssh-dss` key this build can't read, a truncated blob, a broken
//! `@revoked` line) still pins its host: such a host is never offered as first use, it is refused as
//! [`HostKeyCheck::Unverifiable`] (SSH_ENGINE_R1 B2). Lines whose host field can't be parsed are skipped and reported.
//! A UTF-8 byte-order mark at the start of a file is ignored.

use data_encoding::BASE64;
use hmac::{Hmac, KeyInit, Mac};
use russh::keys::ssh_key::{Algorithm, HashAlg, PublicKey};
use sha1::Sha1;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Serialises every writer of known_hosts files in this process ([`KnownHosts::add`], [`remove_lines`]). Other MyXterm
/// processes are kept out by an exclusive lock on a **sidecar lock file** next to the real known_hosts file
/// ([`WriteLock`]), never on known_hosts itself: Windows byte-range locks are mandatory, so locking known_hosts made the
/// unlocked connect-path read fail with ERROR_LOCK_VIOLATION (BUG-001, REG-063, KNOWN_HOSTS_LOCK_R1).
///
/// The concurrency contract (each point has a test below):
/// - Readers ([`KnownHosts::load`], [`KnownHostsFile::load`]) take no lock and never block a writer. They see either the
///   old or the new complete file after a removal (temp file + atomic rename), never a partial, empty or missing one.
///   An append by [`KnownHosts::add`] is one short write of one line; it can only ever add a pin, never remove one.
/// - Any read error is returned, never treated as "no hosts known": the connect path then refuses the connection
///   (`Error::KnownHosts`). Only a file that does not exist at all counts as empty, as in OpenSSH.
/// - Writers serialise on the sidecar lock, which is never renamed or deleted, so a waiting `add` always opens the file
///   a finished removal left behind (KEY_MANAGER_R1 B1).
/// - OpenSSH takes no locks. A host line `ssh` appends (accept-new, "yes" to the first-use question) while a removal
///   runs is detected by re-reading the file just before the rename (the removal then refuses, nothing changes); a
///   few-microsecond window between that check and the rename remains, the same window `ssh-keygen -R` has against
///   `ssh`. A line written by another tool inside that window is lost: usually a host line (the host is back to first
///   use), but in principle also a just-added `@revoked` line or a just-made removal by another tool. MyXterm itself
///   never loses a line this way: its own writers serialise on the sidecar lock.
static WRITERS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How long a writer waits for another process's sidecar lock before it gives up with a clear error.
const LOCK_WAIT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(1500)
} else {
    std::time::Duration::from_secs(10)
};

/// Hard cap on a known_hosts file we read (bounded everything). 10k hosts with three keys each is about 3 MiB.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// SHA-1 output size, which is also the salt size OpenSSH writes.
const HASH_LEN: usize = 20;

/// A server's public host key.
#[derive(Clone, PartialEq, Eq)]
pub struct HostKey(PublicKey);

impl HostKey {
    pub(crate) fn new(key: PublicKey) -> HostKey {
        // Comments never take part in comparisons or in what we write.
        HostKey(PublicKey::new(key.key_data().clone(), ""))
    }

    pub(crate) fn public(&self) -> &PublicKey {
        &self.0
    }

    /// Parses `"<algorithm> <base64>"` (an optional trailing comment is ignored).
    pub fn from_openssh(text: &str) -> Result<HostKey, String> {
        let mut it = text.split_whitespace();
        let (Some(alg), Some(b64)) = (it.next(), it.next()) else {
            return Err("expected \"<algorithm> <base64>\"".into());
        };
        parse_key(alg, b64).map(HostKey::new)
    }

    /// `SHA256:<base64>`, exactly as OpenSSH prints it.
    pub fn fingerprint(&self) -> String {
        self.0.fingerprint(HashAlg::Sha256).to_string()
    }

    /// Key algorithm name, for example `ssh-ed25519` or `ssh-rsa`.
    pub fn algorithm(&self) -> String {
        self.0.algorithm().as_str().to_string()
    }

    /// `"<algorithm> <base64>"`.
    pub fn to_openssh(&self) -> String {
        self.openssh_text().unwrap_or_default()
    }

    fn openssh_text(&self) -> io::Result<String> {
        self.0
            .to_openssh()
            .map(|s| s.trim().to_string())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }
}

impl fmt::Debug for HostKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HostKey({} {})", self.algorithm(), self.fingerprint())
    }
}

/// Result of looking a presented host key up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyCheck {
    /// A plain entry for this host carries exactly this key.
    Known,
    /// Nothing is recorded for this host. Carries the presented key's SHA256 fingerprint.
    Unknown(String),
    /// The host has recorded keys and none of them is the presented one. Always refused.
    Changed {
        /// Fingerprint of the recorded key (one of the same algorithm when there is one).
        expected: String,
        /// Fingerprint of the key the server presented.
        got: String,
        /// 1-based line of the recorded key.
        line: usize,
    },
    /// The presented key is listed under `@revoked` for this host. Always refused.
    Revoked(String),
    /// The host is only covered by `@cert-authority`, which this engine cannot validate yet. Always refused.
    CertAuthorityUnsupported(String),
    /// A recorded entry for this host (plain or `@revoked`) has a key this build cannot read, so the presented key cannot
    /// be compared with it. Always refused, like Changed: the host is pinned, it is not a first use.
    Unverifiable {
        /// Fingerprint of the presented key.
        got: String,
        /// 1-based line of the unreadable entry.
        line: usize,
        reason: String,
    },
}

/// What [`KnownHosts::add`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddOutcome {
    /// The line was appended.
    Added,
    /// The exact key is already recorded for this host; nothing was written.
    AlreadyKnown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    None,
    CertAuthority,
    Revoked,
}

#[derive(Debug, Clone)]
struct Pattern {
    negated: bool,
    /// Lower-cased.
    text: String,
}

#[derive(Debug, Clone)]
enum Hosts {
    Patterns(Vec<Pattern>),
    Hashed { salt: Vec<u8>, hash: Vec<u8> },
}

#[derive(Debug, Clone)]
struct Entry {
    line: usize,
    marker: Marker,
    hosts: Hosts,
    /// `Err(reason)`: the host field is valid but the key can't be used. The entry still pins its host.
    key: Result<PublicKey, String>,
}

impl Entry {
    fn usable(&self) -> Option<&PublicKey> {
        self.key.as_ref().ok()
    }
}

/// A line that was not used, with the reason (shown in a known-hosts manager; never contains key material).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedLine {
    pub line: usize,
    pub reason: String,
}

/// Parsed known_hosts data (possibly from several files, in order).
#[derive(Debug, Clone, Default)]
pub struct KnownHosts {
    entries: Vec<Entry>,
    skipped: Vec<SkippedLine>,
}

/// The name OpenSSH looks up: `host` on port 22, `[host]:port` otherwise. Host names compare case-insensitively.
pub fn lookup_name(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

fn parse_key(alg: &str, b64: &str) -> Result<PublicKey, String> {
    let key = russh::keys::parse_public_key_base64(b64).map_err(|e| format!("bad key: {e}"))?;
    // The type field must agree with the blob, or a line could claim one algorithm and carry another.
    if key.algorithm().as_str() != alg {
        return Err(format!(
            "key type field `{alg}` does not match the key blob `{}`",
            key.algorithm().as_str()
        ));
    }
    Ok(key)
}

fn parse_hosts(field: &str) -> Result<Hosts, String> {
    if let Some(rest) = field.strip_prefix("|1|") {
        let (salt, hash) = rest.split_once('|').ok_or("hashed entry without hash")?;
        let salt = BASE64
            .decode(salt.as_bytes())
            .map_err(|_| "hashed entry: bad salt")?;
        let hash = BASE64
            .decode(hash.as_bytes())
            .map_err(|_| "hashed entry: bad hash")?;
        if hash.len() != HASH_LEN || salt.is_empty() {
            return Err("hashed entry: wrong length".into());
        }
        return Ok(Hosts::Hashed { salt, hash });
    }
    if field.starts_with('|') {
        return Err("unsupported hash format".into());
    }
    let patterns: Vec<Pattern> = field
        .split(',')
        .filter(|p| !p.is_empty())
        .map(|p| match p.strip_prefix('!') {
            Some(rest) => Pattern {
                negated: true,
                text: rest.to_ascii_lowercase(),
            },
            None => Pattern {
                negated: false,
                text: p.to_ascii_lowercase(),
            },
        })
        .collect();
    if patterns.is_empty() {
        return Err("empty host field".into());
    }
    Ok(Hosts::Patterns(patterns))
}

/// OpenSSH `match_pattern`: `*` matches any run (including empty), `?` exactly one character. Inputs are lower-cased.
fn wildcard_match(name: &[u8], pattern: &[u8]) -> bool {
    let (mut n, mut p) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(&c) if c == b'?' || c == name[n] => {
                n += 1;
                p += 1;
            }
            _ => match star {
                Some((sp, sn)) => {
                    p = sp + 1;
                    n = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

fn hashed_match(name: &str, salt: &[u8], hash: &[u8]) -> bool {
    let Ok(mut mac) = <Hmac<Sha1> as KeyInit>::new_from_slice(salt) else {
        return false;
    };
    mac.update(name.as_bytes());
    // Constant-time comparison.
    mac.verify_slice(hash).is_ok()
}

impl Hosts {
    /// OpenSSH `match_hostname` semantics: a matching negated pattern excludes the line even if another pattern matches.
    fn matches(&self, name: &str) -> bool {
        match self {
            Hosts::Hashed { salt, hash } => hashed_match(name, salt, hash),
            Hosts::Patterns(patterns) => {
                let mut positive = false;
                for p in patterns {
                    if wildcard_match(name.as_bytes(), p.text.as_bytes()) {
                        if p.negated {
                            return false;
                        }
                        positive = true;
                    }
                }
                positive
            }
        }
    }
}

impl KnownHosts {
    /// Parses known_hosts text. Never fails: unusable lines are listed in [`KnownHosts::skipped_lines`].
    pub fn parse(text: &str) -> KnownHosts {
        let mut kh = KnownHosts::default();
        kh.extend_from(text);
        kh
    }

    fn extend_from(&mut self, text: &str) {
        // Notepad writes a BOM; `trim` does not remove U+FEFF, and the first host would then never match.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for (idx, raw) in text.lines().enumerate() {
            let line = idx + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            match Self::parse_line(trimmed, line) {
                Ok(entry) => {
                    if let Err(reason) = &entry.key {
                        self.skipped.push(SkippedLine {
                            line,
                            reason: format!("{reason} (the host stays pinned)"),
                        });
                    }
                    self.entries.push(entry);
                }
                Err(reason) => self.skipped.push(SkippedLine { line, reason }),
            }
        }
    }

    fn parse_line(text: &str, line: usize) -> Result<Entry, String> {
        let mut fields = text.split_whitespace();
        let mut first = fields.next().ok_or("empty line")?;
        let marker = if first.starts_with('@') {
            let m = match first {
                "@cert-authority" => Marker::CertAuthority,
                "@revoked" => Marker::Revoked,
                other => return Err(format!("unknown marker `{other}`")),
            };
            first = fields.next().ok_or("marker without host field")?;
            m
        } else {
            Marker::None
        };
        let hosts = parse_hosts(first)?;
        let key = match (fields.next(), fields.next()) {
            (Some(alg), Some(b64)) => parse_key(alg, b64),
            (Some(_), None) => Err("missing key".to_string()),
            _ => Err("missing key type".to_string()),
        };
        Ok(Entry {
            line,
            marker,
            hosts,
            key,
        })
    }

    /// Loads and concatenates the given files in order. A missing file counts as empty; any other I/O error is returned.
    pub fn load(paths: &[PathBuf]) -> io::Result<KnownHosts> {
        let mut kh = KnownHosts::default();
        for path in paths {
            match read_bounded(path) {
                Ok(text) => kh.extend_from(&text),
                Err(e) if truly_absent(path, &e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(kh)
    }

    /// Lines that were skipped (malformed, unsupported key types, unknown markers).
    pub fn skipped_lines(&self) -> &[SkippedLine] {
        &self.skipped
    }

    /// Number of entries with a usable key.
    pub fn len(&self) -> usize {
        self.entries.iter().filter(|e| e.usable().is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Looks the presented key up for `host:port`.
    pub fn check(&self, host: &str, port: u16, key: &HostKey) -> HostKeyCheck {
        let name = lookup_name(host, port);
        let got = key.fingerprint();
        let presented = key.public().key_data();
        let matching: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| e.hosts.matches(&name))
            .collect();

        let same = |e: &&Entry| e.usable().is_some_and(|k| k.key_data() == presented);
        if matching
            .iter()
            .any(|e| e.marker == Marker::Revoked && same(e))
        {
            return HostKeyCheck::Revoked(got);
        }
        // An unreadable @revoked line might be revoking exactly this key: fail closed.
        if let Some(e) = matching
            .iter()
            .find(|e| e.marker == Marker::Revoked && e.usable().is_none())
        {
            return HostKeyCheck::Unverifiable {
                got,
                line: e.line,
                reason: e.key.clone().err().unwrap_or_default(),
            };
        }
        let plain: Vec<&&Entry> = matching
            .iter()
            .filter(|e| e.marker == Marker::None)
            .collect();
        if plain.iter().any(|e| same(e)) {
            return HostKeyCheck::Known;
        }
        // Any recorded plain key for this host that differs is a change, whatever its algorithm: a MITM must not be able to
        // turn a hard stop into a first-use question by presenting another key type. Callers order host-key algorithms so
        // that a genuine server presents a type we already know (see `known_algorithms`), as OpenSSH does.
        let usable: Vec<(&&&Entry, &PublicKey)> = plain
            .iter()
            .filter_map(|e| e.usable().map(|k| (e, k)))
            .collect();
        let same_alg = usable
            .iter()
            .find(|(_, k)| k.algorithm().as_str() == key.public().algorithm().as_str());
        if let Some((e, k)) = same_alg.or(usable.first()) {
            return HostKeyCheck::Changed {
                expected: HostKey::new((*k).clone()).fingerprint(),
                got,
                line: e.line,
            };
        }
        if let Some(e) = plain.iter().find(|e| e.usable().is_none()) {
            return HostKeyCheck::Unverifiable {
                got,
                line: e.line,
                reason: e.key.clone().err().unwrap_or_default(),
            };
        }
        if matching.iter().any(|e| e.marker == Marker::CertAuthority) {
            return HostKeyCheck::CertAuthorityUnsupported(got);
        }
        HostKeyCheck::Unknown(got)
    }

    /// Algorithms of the plain keys recorded for `host:port`, in file order, without duplicates.
    pub fn known_algorithms(&self, host: &str, port: u16) -> Vec<Algorithm> {
        let name = lookup_name(host, port);
        let mut out: Vec<Algorithm> = Vec::new();
        for e in &self.entries {
            if e.marker == Marker::None
                && let Some(k) = e.usable()
                && e.hosts.matches(&name)
            {
                let alg = k.algorithm();
                if !out.contains(&alg) {
                    out.push(alg);
                }
            }
        }
        out
    }

    /// Records `host:port key` in the known_hosts file at `path`, the way OpenSSH does: one appended line (the file is
    /// opened for append, so a symlinked file is followed and its other lines, owner and ACLs are untouched), then fsync.
    /// With `hashed`, the host is written as `|1|salt|hash`. Creates the file (mode 0600 on Unix) if missing; the parent
    /// directory must exist.
    ///
    /// Refuses unless the host is currently **unknown** for this key, re-checked under the writers' lock: a recorded
    /// different key (Changed), `@revoked`, `@cert-authority` or an unreadable entry for the host is an error, so this can
    /// never turn a hard stop into Known. The exact key already recorded is [`AddOutcome::AlreadyKnown`]. Writers in this
    /// process are serialised, and other MyXterm processes wait on the sidecar lock file (OpenSSH itself does not lock).
    /// known_hosts itself is never locked, so readers are never blocked.
    ///
    /// This is a separate, explicit call on purpose: connecting never writes to known_hosts by itself. Replacing a changed
    /// key is a different operation and is not offered yet.
    pub fn add(
        path: &Path,
        host: &str,
        port: u16,
        key: &HostKey,
        hashed: bool,
    ) -> io::Result<AddOutcome> {
        validate_host_for_entry(host)?;
        let name = lookup_name(host, port);
        let host_field = if hashed {
            let mut salt = [0u8; HASH_LEN];
            getrandom::fill(&mut salt).map_err(|e| io::Error::other(e.to_string()))?;
            let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(&salt)
                .map_err(|e| io::Error::other(e.to_string()))?;
            mac.update(name.as_bytes());
            let hash = mac.finalize().into_bytes();
            format!("|1|{}|{}", BASE64.encode(&salt), BASE64.encode(&hash))
        } else {
            name
        };
        let entry = format!("{host_field} {}\n", key.openssh_text()?);

        let real = resolve_target(path)?;
        let _lock = WriteLock::acquire(&real)?;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts.open(&real)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "known_hosts is not a regular file",
            ));
        }
        let existing = read_text(&mut file)?;
        match KnownHosts::parse(&existing).check(host, port, key) {
            HostKeyCheck::Unknown(_) => {}
            HostKeyCheck::Known => return Ok(AddOutcome::AlreadyKnown),
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("refusing to add: the host is not unknown ({other:?})"),
                ));
            }
        }
        let mut line = String::with_capacity(entry.len() + 1);
        if !existing.is_empty() && !existing.ends_with('\n') {
            line.push('\n');
        }
        line.push_str(&entry);
        // One write of one short line, as OpenSSH does; O_APPEND puts it at the current end even if another writer ran.
        file.write_all(line.as_bytes())?;
        file.sync_all()?;
        Ok(AddOutcome::Added)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Known-hosts manager view and removal (SSH-014)
// ---------------------------------------------------------------------------------------------------------------------

/// The host side of a line, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostsView {
    /// `|1|salt|hash`: the name can't be shown, only tested.
    Hashed,
    /// The patterns as written (lower-cased, display-safe, `!` kept for negations).
    Names(Vec<String>),
}

/// One usable line of a known_hosts file, as the manager lists it. Never contains anything secret.
#[derive(Debug, Clone)]
pub struct KnownHostLine {
    /// 1-based line number in its file.
    pub line: usize,
    /// `None`, `Some("@revoked")` or `Some("@cert-authority")`.
    pub marker: Option<&'static str>,
    pub hosts: HostsView,
    /// Key algorithm and SHA-256 fingerprint, or why the key can't be read (the line still pins its host).
    pub key: Result<(String, String), String>,
    /// `Err(reason)`: the manager offers no removal for this line.
    pub removable: Result<(), &'static str>,
    /// The line's text (trimmed), used to check that it did not change before removal. Not for display.
    text: String,
    matcher: Hosts,
}

impl KnownHostLine {
    /// Whether this line applies to `host` on `port` (hashed lines are tested by hashing the name, as OpenSSH does).
    pub fn matches(&self, host: &str, port: u16) -> bool {
        self.matcher.matches(&lookup_name(host, port))
    }

    /// Whether any written pattern contains `needle` (case-insensitive). Hashed lines never match a substring.
    pub fn contains(&self, needle: &str) -> bool {
        let needle = needle.to_ascii_lowercase();
        match &self.hosts {
            HostsView::Hashed => false,
            HostsView::Names(n) => n.iter().any(|h| h.contains(&needle)),
        }
    }

    /// What [`remove_lines`] needs to remove this line safely.
    pub fn removal(&self) -> LineRef {
        LineRef {
            line: self.line,
            text: self.text.clone(),
        }
    }
}

/// A line to remove, with the text it must still have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineRef {
    pub line: usize,
    text: String,
}

/// One known_hosts file as the manager shows it.
#[derive(Debug, Clone, Default)]
pub struct KnownHostsFile {
    pub path: PathBuf,
    pub lines: Vec<KnownHostLine>,
    /// Lines that could not be used at all (bad host field, unknown marker).
    pub skipped: Vec<SkippedLine>,
}

impl KnownHostsFile {
    /// Reads one file for the manager. A missing file is empty. Slow for large files (32 MiB cap): call it off the UI
    /// thread.
    pub fn load(path: &Path) -> io::Result<KnownHostsFile> {
        let text = match read_bounded(path) {
            Ok(t) => t,
            Err(e) if truly_absent(path, &e) => String::new(),
            Err(e) => return Err(e),
        };
        let kh = KnownHosts::parse(&text);
        let raw: Vec<&str> = text
            .strip_prefix('\u{feff}')
            .unwrap_or(&text)
            .lines()
            .collect();
        let lines = kh
            .entries
            .into_iter()
            .map(|e| {
                let marker = match e.marker {
                    Marker::None => None,
                    Marker::CertAuthority => Some("@cert-authority"),
                    Marker::Revoked => Some("@revoked"),
                };
                let hosts = match &e.hosts {
                    Hosts::Hashed { .. } => HostsView::Hashed,
                    Hosts::Patterns(p) => HostsView::Names(
                        p.iter()
                            .map(|p| {
                                let t = crate::keys::display_safe(&p.text);
                                if p.negated { format!("!{t}") } else { t }
                            })
                            .collect(),
                    ),
                };
                let removable = match e.marker {
                    Marker::None => Ok(()),
                    Marker::Revoked => Err("@revoked lines are edited by hand only"),
                    Marker::CertAuthority => Err("@cert-authority lines are edited by hand only"),
                };
                KnownHostLine {
                    line: e.line,
                    marker,
                    hosts,
                    key: e
                        .key
                        .as_ref()
                        .map(|k| {
                            (
                                k.algorithm().as_str().to_string(),
                                k.fingerprint(HashAlg::Sha256).to_string(),
                            )
                        })
                        .map_err(|r| crate::keys::display_safe(r)),
                    removable,
                    text: raw
                        .get(e.line - 1)
                        .map(|l| l.trim().to_string())
                        .unwrap_or_default(),
                    matcher: e.hosts,
                }
            })
            .collect();
        Ok(KnownHostsFile {
            path: path.to_path_buf(),
            lines,
            skipped: kh.skipped,
        })
    }

    /// The removable lines for `host:port`, as `ssh-keygen -R` would remove them (every plain line that applies).
    pub fn lines_for_host(&self, host: &str, port: u16) -> Vec<&KnownHostLine> {
        self.lines
            .iter()
            .filter(|l| l.removable.is_ok() && l.matches(host, port))
            .collect()
    }
}

/// Removes the given lines from a known_hosts file.
///
/// Safety rules (KEY_MANAGER_R1 B1/B2): only plain lines (never `@revoked` or `@cert-authority`); every target line must
/// still have the text the caller saw (else nothing is changed: the file changed meanwhile); all other bytes are kept
/// exactly (BOM, CRLF, comments, a missing final newline). The previous content is saved as `<name>.old` first (the undo,
/// as OpenSSH does).
///
/// The new content goes to a fresh temporary file beside the real file, is flushed, and is renamed over it, under the
/// writers' sidecar lock (BUG-001): a reader opens either the old or the new complete file, never a partial, empty or
/// missing one, and known_hosts itself is never locked, so readers on Windows are never refused. A symlinked known_hosts
/// is resolved and its **target** is replaced (the link stays a link). The new file gets the old one's permission bits,
/// owner and group on Unix (if the owner can't be kept, nothing is changed); on Windows it gets the folder's inherited
/// ACL, as with `ssh-keygen -R`. Other hard links to the old file keep the old content. A read-only file is refused.
pub fn remove_lines(path: &Path, targets: &[LineRef]) -> io::Result<usize> {
    if targets.is_empty() {
        return Ok(0);
    }
    let real = std::fs::canonicalize(path)?;
    let _lock = WriteLock::acquire(&real)?;
    // Opened for writing too, though it is never written through: a read-only known_hosts stays untouched, as before.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&real)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "known_hosts is not a regular file",
        ));
    }
    let text = read_text(&mut file)?;
    drop(file);
    let (bom, body) = match text.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", text.as_str()),
    };
    let segments: Vec<&str> = body.split_inclusive('\n').collect();
    for t in targets {
        let Some(seg) = t.line.checked_sub(1).and_then(|i| segments.get(i)) else {
            return Err(changed_error());
        };
        let seg = seg.trim();
        if seg != t.text || seg.is_empty() {
            return Err(changed_error());
        }
        if seg.starts_with('@') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "marker lines (@revoked, @cert-authority) are not removed here",
            ));
        }
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(bom);
    let mut removed = 0;
    for (i, seg) in segments.iter().enumerate() {
        if targets.iter().any(|t| t.line == i + 1) {
            removed += 1;
        } else {
            out.push_str(seg);
        }
    }
    write_backup(&real, &text)?;
    replace_file(&real, &meta, text.as_bytes(), out.as_bytes())?;
    Ok(removed)
}

fn changed_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "known_hosts changed since it was listed; nothing was removed (reload and try again)",
    )
}

/// The file a writer works on: `path` with every symlink resolved, so a symlinked known_hosts and its target share one
/// lock and the target is what gets written. A path that does not exist yet (the first `add`) resolves through its
/// folder; a dangling symlink is refused rather than guessed at.
fn resolve_target(path: &Path) -> io::Result<PathBuf> {
    match std::fs::canonicalize(path) {
        Ok(p) => Ok(p),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(path).is_ok() {
                // Either a dangling link, or the file appeared since (another writer's first add): resolve again.
                return match std::fs::canonicalize(path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "known_hosts is a link to a file that does not exist",
                    )),
                    other => other,
                };
            }
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
            let dir = match path.parent() {
                Some(d) if !d.as_os_str().is_empty() => d,
                _ => Path::new("."),
            };
            Ok(std::fs::canonicalize(dir)?.join(name))
        }
        Err(e) => Err(e),
    }
}

/// `<dir>/<name>` with `suffix` appended to the name.
fn sibling(real: &Path, prefix: &str, suffix: &str) -> io::Result<PathBuf> {
    let name = real
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut s = std::ffi::OsString::from(prefix);
    s.push(name);
    s.push(suffix);
    Ok(real.parent().unwrap_or(Path::new(".")).join(s))
}

/// The writers' lock for one known_hosts file: the in-process [`WRITERS`] mutex plus an exclusive OS lock on
/// `.<name>.jettyterm-lock` beside the real file. The lock file is created once (0600 on Unix) and never renamed or
/// deleted (deleting it would let two writers lock two different files). It holds no data. Released on drop.
struct WriteLock {
    _file: std::fs::File,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl WriteLock {
    fn acquire(real: &Path) -> io::Result<WriteLock> {
        let guard = WRITERS.lock().unwrap_or_else(|p| p.into_inner());
        let lock_path = sibling(real, ".", ".jettyterm-lock")?;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = opts.open(&lock_path).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "can't open the known_hosts lock file {}: {e}",
                    lock_path.display()
                ),
            )
        })?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the known_hosts lock file is not a regular file",
            ));
        }
        // Bounded wait (R1 K2): a stuck peer process must not freeze every save and removal in this process, which
        // waits here holding WRITERS.
        let deadline = std::time::Instant::now() + LOCK_WAIT;
        let mut delay = std::time::Duration::from_millis(5);
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(std::time::Duration::from_millis(100));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "another MyXterm window is still writing known_hosts; nothing was changed (try again)",
                    ));
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
        Ok(WriteLock {
            _file: file,
            _guard: guard,
        })
    }
}

/// A fresh, uniquely named temporary file beside `real` (`create_new`, 0600 on Unix: never follows a planted link).
fn create_temp(real: &Path) -> io::Result<(PathBuf, std::fs::File)> {
    let mut salt = [0u8; 8];
    getrandom::fill(&mut salt).map_err(|e| io::Error::other(e.to_string()))?;
    let tmp = sibling(
        real,
        "",
        &format!(".tmp-{}", data_encoding::HEXLOWER.encode(&salt)),
    )?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let f = opts.open(&tmp)?;
    Ok((tmp, f))
}

/// Replaces `real` (whose metadata is `meta` and whose content was `old`) with `new`: temp file, fsync, the old file's
/// mode/owner/group on Unix, a last check that `real` still holds `old` (OpenSSH may have appended a line meanwhile:
/// then nothing is changed), atomic rename, fsync of the folder. On any failure the temp file is removed and `real` is
/// untouched.
fn replace_file(real: &Path, meta: &std::fs::Metadata, old: &[u8], new: &[u8]) -> io::Result<()> {
    let (tmp, mut f) = create_temp(real)?;
    let res = (|| {
        f.write_all(new)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let mine = f.metadata()?;
            // The owner must be kept. The group only matters when the mode gives it access (R1 S6): a 0600 file
            // whose group can't be kept (e.g. a setgid folder) is still rewritten.
            let group_matters = meta.mode() & 0o070 != 0;
            if mine.uid() != meta.uid() || (group_matters && mine.gid() != meta.gid()) {
                std::os::unix::fs::fchown(&f, Some(meta.uid()), Some(meta.gid())).map_err(|e| {
                    io::Error::new(
                        e.kind(),
                        format!("known_hosts belongs to another user or group and can't be rewritten keeping it ({e}); nothing was removed"),
                    )
                })?;
            } else if mine.gid() != meta.gid() {
                let _ = std::os::unix::fs::fchown(&f, None, Some(meta.gid()));
            }
            // Plain permission bits only: never carry setuid/setgid/sticky onto the new file.
            f.set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o777))?;
        }
        #[cfg(not(unix))]
        let _ = meta;
        f.sync_all()?;
        drop(f);
        // Last check before the swap: a line OpenSSH appended since we read would be lost by the rename.
        let mut now = open_for_reading(real)?;
        let mut current = Vec::with_capacity(old.len());
        (&mut now)
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut current)?;
        drop(now);
        if current != old {
            return Err(changed_error());
        }
        rename_replacing(&tmp, real)
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // The rename has happened, so this is a success whatever the folder fsync says (R1 K3): a failed folder sync can
    // only mean a crash right now might bring the previous file back, never a torn one.
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(real.parent().unwrap_or(Path::new("."))) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Atomic rename over an existing file. On Windows `std::fs::rename` replaces the target in one step (POSIX semantics
/// where the file system offers them, else `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`), and a reader that holds the target
/// open without delete sharing (OpenSSH's `fopen`) makes it fail with a sharing or access error: retried for up to about
/// two seconds, then reported. The target keeps its name throughout, so no reader ever finds it missing.
#[cfg(windows)]
fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let mut delay = std::time::Duration::from_millis(5);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION)
                ) && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(delay);
                delay = (delay * 2).min(std::time::Duration::from_millis(100));
            }
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("can't replace known_hosts (another program may have it open): {e}"),
                ));
            }
        }
    }
}

#[cfg(not(windows))]
fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// `<file>.old` with the given content: written to a fresh temporary file next to it (0600), flushed, renamed over.
/// `real` is the resolved file, so a symlinked known_hosts keeps its backup beside its target.
fn write_backup(real: &Path, text: &str) -> io::Result<()> {
    let old = sibling(real, "", ".old")?;
    let (tmp, mut f) = create_temp(real)?;
    let res = f
        .write_all(text.as_bytes())
        .and_then(|()| f.sync_all())
        .and_then(|()| {
            drop(f);
            rename_replacing(&tmp, &old)
        });
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return res;
    }
    // The backup must be durable before the live file is replaced.
    // The rename has happened, so this is a success whatever the folder fsync says (R1 K3): a failed folder sync can
    // only mean a crash right now might bring the previous file back, never a torn one.
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(real.parent().unwrap_or(Path::new("."))) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// A host written into a known_hosts entry must be a single literal name: no pattern characters (a `*` would trust the key
/// for every host), no separators, no markers, no whitespace or control characters.
fn validate_host_for_entry(host: &str) -> io::Result<()> {
    let bad = host.is_empty()
        || host.len() > 255
        || host.starts_with(['@', '|', '#', '!'])
        || host.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '*' | '?' | ',' | '[' | ']')
        });
    if bad {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "host name is not a literal host for a known_hosts entry",
        ));
    }
    Ok(())
}

/// "This file does not exist" in the narrow sense (ENOENT; on Windows only ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND,
/// not an offline share or a missing drive that std may also map to `NotFound`).
fn is_plain_not_found(e: &io::Error) -> bool {
    let os_ok = if cfg!(windows) {
        matches!(e.raw_os_error(), Some(2 | 3))
    } else {
        true
    };
    e.kind() == io::ErrorKind::NotFound && os_ok
}

/// Whether the read error `e` on `path` means the file really is absent, so it may count as empty (as in OpenSSH).
/// Anything else fails closed (KNOWN_HOSTS_LOCK_R1 K1): a dangling link anywhere on the path (a known_hosts or `.ssh`
/// linked to an unmounted volume) is "can't read", not "no hosts known". The walk stops at the first existing
/// ancestor, which must resolve to a folder; a user with no `.ssh` folder at all still connects (first use).
fn truly_absent(path: &Path, e: &io::Error) -> bool {
    if !is_plain_not_found(e) {
        return false;
    }
    let mut p = path;
    loop {
        match std::fs::symlink_metadata(p) {
            Ok(_) if p == path => return false,
            Ok(_) => return std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false),
            Err(e) if is_plain_not_found(&e) => {}
            Err(_) => return false,
        }
        match p.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => p = parent,
            _ => return true,
        }
    }
}

/// Opens known_hosts for reading. On Windows a rename by a writer (ours or `ssh-keygen -R`) can make an open fail for
/// a moment with a sharing or access error (seen on Windows CI as ERROR_ACCESS_DENIED mid-rename); that is retried for
/// up to about 250 ms before it is reported (R1 S2). A file that really is unreadable is refused 250 ms later.
fn open_for_reading(path: &Path) -> io::Result<std::fs::File> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    // Plain code on every OS (only the error numbers are Windows'), so the macOS build checks what Windows runs.
    let transient = |e: &io::Error| {
        cfg!(windows) && matches!(e.raw_os_error(), Some(ACCESS_DENIED | SHARING_VIOLATION))
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
    loop {
        match std::fs::File::open(path) {
            Err(e) if transient(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            other => return other,
        }
    }
}

fn read_bounded(path: &Path) -> io::Result<String> {
    let mut file = open_for_reading(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "known_hosts is not a regular file",
        ));
    }
    read_text(&mut file)
}

/// Reads at most [`MAX_FILE_BYTES`] through the open handle (no second open, no size race).
fn read_text(file: &mut std::fs::File) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "known_hosts file is larger than 32 MiB",
        ));
    }
    String::from_utf8(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "known_hosts is not UTF-8 (a UTF-16 file, e.g. from PowerShell redirection, must be re-saved as UTF-8)",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Throwaway public keys generated for these tests only.
    const ED_A: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF";
    const ED_B: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPOIg36O6MaZxjR3Cg5nLT8tYqCOGpDJB9EDUZIMaiIo";

    const RSA: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQCiquW1kVP+2c5r3qPwHEnMZoSOemKj80hWf7dIfm2ktPge3Tw0lHMS7ESoWwsdClZpOAhux7mPpGiK9T/dV+e5SSqcM13otNSiV2PX+XGsi64eGzFMh1nUGCDpBl/myLyxGE1jDbL28GOqoYQ/LjonCvCgCYFlvomStFPi5kf4k4QGbqXbg+U4iLQNovtK2/H1Pgo9Ihh0Y6SCt4C7S8KSLfVKBihHZepb9VfmzbPZvdNDnvl/iRUkKi1Gz2TkMLNS2YZaQfCEVFeVxR9Lsm5kWz/6vuGpSnx3zXCuViltlWrs1oOQAp0btS6QId0HuYxYOYqx0MizcweBjjFkOsWp";

    fn key(s: &str) -> HostKey {
        HostKey::from_openssh(s).expect("test key parses")
    }

    /// File names in `dir`, sorted, without the writers' lock file (which is created once and kept on purpose).
    fn dir_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| !n.ends_with(".jettyterm-lock"))
            .collect();
        names.sort();
        names
    }

    fn hashed_field(name: &str, salt: &[u8]) -> String {
        let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(salt).unwrap();
        mac.update(name.as_bytes());
        format!(
            "|1|{}|{}",
            BASE64.encode(salt),
            BASE64.encode(&mac.finalize().into_bytes())
        )
    }

    #[test]
    fn wildcard_semantics() {
        assert!(wildcard_match(b"host.example.com", b"*.example.com"));
        assert!(wildcard_match(b"a", b"?"));
        assert!(!wildcard_match(b"ab", b"?"));
        assert!(wildcard_match(b"", b"*"));
        assert!(wildcard_match(b"[10.0.0.1]:2222", b"[10.0.0.?]:2222"));
        assert!(!wildcard_match(b"example.com", b"*.example.com"));
        assert!(wildcard_match(b"aXbXc", b"a*b*c"));
        assert!(!wildcard_match(b"aXbXd", b"a*b*c"));
    }

    #[test]
    fn plain_entry_known_unknown_changed() {
        let kh = KnownHosts::parse(&format!("server1,192.0.2.10 {ED_A} comment here\n"));
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("SERVER1", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("192.0.2.10", 22, &key(ED_A)), HostKeyCheck::Known);
        match kh.check("server1", 22, &key(ED_B)) {
            HostKeyCheck::Changed {
                expected,
                got,
                line,
            } => {
                assert_eq!(expected, key(ED_A).fingerprint());
                assert_eq!(got, key(ED_B).fingerprint());
                assert_eq!(line, 1);
            }
            other => panic!("expected Changed, got {other:?}"),
        }
        assert_eq!(
            kh.check("server2", 22, &key(ED_A)),
            HostKeyCheck::Unknown(key(ED_A).fingerprint())
        );
    }

    #[test]
    fn ports_use_bracket_form() {
        let kh = KnownHosts::parse(&format!("[server1]:2222 {ED_A}\nserver1 {ED_B}\n"));
        assert_eq!(kh.check("server1", 2222, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("server1", 22, &key(ED_B)), HostKeyCheck::Known);
        // The port-22 entry does not cover port 2222 and vice versa.
        assert!(matches!(
            kh.check("server1", 2222, &key(ED_B)),
            HostKeyCheck::Changed { .. }
        ));
        assert!(matches!(
            kh.check("server2", 2222, &key(ED_A)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn hashed_entries_plain_and_port() {
        let salt = [7u8; 20];
        let text = format!(
            "{} {ED_A}\n{} {ED_B}\n",
            hashed_field("server1", &salt),
            hashed_field("[server1]:2201", &salt)
        );
        let kh = KnownHosts::parse(&text);
        assert!(kh.skipped_lines().is_empty(), "{:?}", kh.skipped_lines());
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("Server1", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("server1", 2201, &key(ED_B)), HostKeyCheck::Known);
        assert!(matches!(
            kh.check("server1", 22, &key(ED_B)),
            HostKeyCheck::Changed { .. }
        ));
        assert!(matches!(
            kh.check("server9", 22, &key(ED_A)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn wildcards_and_negation() {
        let kh = KnownHosts::parse(&format!("*.lab.example,!bad.lab.example {ED_A}\n"));
        assert_eq!(
            kh.check("db1.lab.example", 22, &key(ED_A)),
            HostKeyCheck::Known
        );
        // Negated: the line does not apply at all.
        assert!(matches!(
            kh.check("bad.lab.example", 22, &key(ED_A)),
            HostKeyCheck::Unknown(_)
        ));
        assert!(matches!(
            kh.check("db1.lab.example", 22, &key(ED_B)),
            HostKeyCheck::Changed { .. }
        ));
    }

    #[test]
    fn revoked_wins_over_known() {
        let kh = KnownHosts::parse(&format!("server1 {ED_A}\n@revoked * {ED_A}\n"));
        assert_eq!(
            kh.check("server1", 22, &key(ED_A)),
            HostKeyCheck::Revoked(key(ED_A).fingerprint())
        );
        // A different key for another host is unaffected.
        assert!(matches!(
            kh.check("other", 22, &key(ED_B)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn cert_authority_is_refused_not_tofu() {
        let kh = KnownHosts::parse(&format!("@cert-authority *.corp.example {ED_A}\n"));
        assert_eq!(
            kh.check("web.corp.example", 22, &key(ED_B)),
            HostKeyCheck::CertAuthorityUnsupported(key(ED_B).fingerprint())
        );
        // The CA key itself is not a host key for the host either.
        assert!(matches!(
            kh.check("web.corp.example", 22, &key(ED_A)),
            HostKeyCheck::CertAuthorityUnsupported(_)
        ));
        assert!(matches!(
            kh.check("elsewhere", 22, &key(ED_B)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn changed_regardless_of_algorithm() {
        // Only an RSA key is recorded; an ed25519 key from the same host is a change, not a first use.
        let kh = KnownHosts::parse(&format!("server1 {RSA}\n"));
        assert!(kh.skipped_lines().is_empty(), "{:?}", kh.skipped_lines());
        assert!(matches!(
            kh.check("server1", 22, &key(ED_A)),
            HostKeyCheck::Changed { .. }
        ));
        assert_eq!(kh.check("server1", 22, &key(RSA)), HostKeyCheck::Known);
        assert_eq!(kh.known_algorithms("server1", 22).len(), 1);
    }

    #[test]
    fn malformed_lines_are_skipped_not_fatal() {
        let text = format!(
            "# comment\n\n@bogus host {ED_A}\nhost-only\nhost ssh-ed25519 !!!notbase64\nhost ssh-rsa {}\n|1|onlysalt {ED_A}\n|2|x|y {ED_A}\n  server1 {ED_A}\n",
            ED_A.split_whitespace().nth(1).unwrap()
        );
        let kh = KnownHosts::parse(&text);
        assert_eq!(kh.len(), 1);
        let lines: Vec<usize> = kh.skipped_lines().iter().map(|s| s.line).collect();
        assert_eq!(lines, vec![3, 4, 5, 6, 7, 8]);
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
    }

    #[test]
    fn known_algorithms_listed() {
        let kh = KnownHosts::parse(&format!("server1 {ED_A}\nserver1 {ED_B}\n"));
        assert_eq!(kh.known_algorithms("server1", 22), vec![Algorithm::Ed25519]);
        assert!(kh.known_algorithms("server2", 22).is_empty());
    }

    #[test]
    fn add_plain_and_hashed_round_trip_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("existing {ED_B}")).unwrap(); // no trailing newline
        KnownHosts::add(&path, "Server1", 2201, &key(ED_A), false).unwrap();
        KnownHosts::add(&path, "server2", 22, &key(ED_A), true).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], format!("existing {ED_B}"));
        assert_eq!(lines[1], format!("[server1]:2201 {ED_A}"));
        assert!(lines[2].starts_with("|1|"));
        let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
        assert_eq!(kh.check("server1", 2201, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("server2", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("existing", 22, &key(ED_B)), HostKeyCheck::Known);
        // No temporary files left behind (the writers' lock file stays, by design).
        assert_eq!(dir_names(dir.path()), ["known_hosts"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p2 = dir.path().join("fresh");
            KnownHosts::add(&p2, "h", 22, &key(ED_A), false).unwrap();
            let mode = std::fs::metadata(&p2).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn add_refuses_patterns_and_injection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        for bad in [
            "*",
            "a*",
            "h?",
            "a,b",
            "a b",
            "a\nb",
            "@cert-authority",
            "|1|x",
            "!h",
            "",
            "[h]:22",
        ] {
            assert!(
                KnownHosts::add(&path, bad, 22, &key(ED_A), false).is_err(),
                "{bad:?}"
            );
        }
        assert!(!path.exists());
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let kh = KnownHosts::load(&[dir.path().join("nope")]).unwrap();
        assert!(kh.is_empty());
    }

    #[test]
    fn host_key_text_round_trip() {
        let k = key(&format!("{ED_A} some comment"));
        assert_eq!(k.to_openssh(), ED_A);
        assert_eq!(k.algorithm(), "ssh-ed25519");
        assert!(k.fingerprint().starts_with("SHA256:"));
        assert!(
            HostKey::from_openssh(
                "ssh-rsa AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF"
            )
            .is_err()
        );
    }

    // A syntactically valid DSA public key blob (p, q, g, y as small mpints): this build has no DSA support, so it parses as
    // "unsupported", which is what an old network device's `ssh-dss` entry looks like to us.
    fn dss_line(host: &str) -> String {
        let mut blob = Vec::new();
        for part in [&b"ssh-dss"[..], &[0x01], &[0x01], &[0x01], &[0x01]] {
            blob.extend_from_slice(&(part.len() as u32).to_be_bytes());
            blob.extend_from_slice(part);
        }
        format!("{host} ssh-dss {}", BASE64.encode(&blob))
    }

    #[test]
    fn unreadable_key_still_pins_its_host() {
        // `ssh-dss` (old network gear): the key blob is readable even without DSA support, so the host is pinned and a
        // different key is a hard stop. It must never be a first use.
        let kh = KnownHosts::parse(&format!("{}\n", dss_line("oldswitch")));
        assert!(
            matches!(
                kh.check("oldswitch", 22, &key(ED_A)),
                HostKeyCheck::Changed { .. } | HostKeyCheck::Unverifiable { .. }
            ),
            "{:?}",
            kh.check("oldswitch", 22, &key(ED_A))
        );
        // An unknown key type and a corrupt blob can't be read at all: still pinned, as Unverifiable.
        let kh = KnownHosts::parse("oldswitch ssh-future-alg AAAAD3NzaC1mdXR1cmUtYWxn\n");
        assert_eq!(kh.len(), 0);
        assert_eq!(kh.skipped_lines().len(), 1);
        match kh.check("oldswitch", 22, &key(ED_A)) {
            HostKeyCheck::Unverifiable { line, got, .. } => {
                assert_eq!(line, 1);
                assert_eq!(got, key(ED_A).fingerprint());
            }
            other => panic!("a pinned host must not be first use: {other:?}"),
        }
        // Truncated blob and missing key type pin too.
        let kh = KnownHosts::parse("h1 ssh-ed25519 AAAA\nh2\n");
        assert!(matches!(
            kh.check("h1", 22, &key(ED_A)),
            HostKeyCheck::Unverifiable { .. }
        ));
        assert!(matches!(
            kh.check("h2", 22, &key(ED_A)),
            HostKeyCheck::Unverifiable { .. }
        ));
        // A usable matching key still wins; other hosts are unaffected.
        let kh = KnownHosts::parse(&format!("{}\noldswitch {ED_A}\n", dss_line("oldswitch")));
        assert_eq!(kh.check("oldswitch", 22, &key(ED_A)), HostKeyCheck::Known);
        assert!(matches!(
            kh.check("other", 22, &key(ED_A)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn broken_revoked_line_fails_closed() {
        let kh = KnownHosts::parse(&format!(
            "server1 {ED_A}\n@revoked server1 ssh-ed25519 AAAA\n"
        ));
        assert!(matches!(
            kh.check("server1", 22, &key(ED_A)),
            HostKeyCheck::Unverifiable { line: 2, .. }
        ));
    }

    #[test]
    fn bom_is_ignored() {
        let kh = KnownHosts::parse(&format!("\u{feff}server1 {ED_A}\n"));
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("\u{feff}server1 {ED_A}\r\n")).unwrap();
        let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
    }

    #[test]
    fn add_refuses_anything_but_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        assert_eq!(
            KnownHosts::add(&path, "server1", 22, &key(ED_A), false).unwrap(),
            AddOutcome::Added
        );
        // Same key again: no-op, no duplicate line.
        assert_eq!(
            KnownHosts::add(&path, "server1", 22, &key(ED_A), true).unwrap(),
            AddOutcome::AlreadyKnown
        );
        // A different key for a recorded host would turn Changed into Known: refused.
        assert!(KnownHosts::add(&path, "server1", 22, &key(ED_B), false).is_err());
        std::fs::write(
            &path,
            format!("{}\n@revoked * {ED_B}\n", dss_line("pinned")),
        )
        .unwrap();
        assert!(KnownHosts::add(&path, "pinned", 22, &key(ED_A), false).is_err());
        assert!(
            KnownHosts::add(&path, "fresh", 22, &key(ED_B), false).is_err(),
            "revoked key"
        );
        assert_eq!(
            KnownHosts::add(&path, "fresh", 22, &key(ED_A), false).unwrap(),
            AddOutcome::Added
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn add_appends_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles_known_hosts");
        std::fs::write(&real, format!("existing {ED_B}\n")).unwrap();
        let link = dir.path().join("known_hosts");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        KnownHosts::add(&link, "server1", 22, &key(ED_A), false).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let text = std::fs::read_to_string(&real).unwrap();
        assert_eq!(text, format!("existing {ED_B}\nserver1 {ED_A}\n"));
    }

    #[test]
    fn concurrent_adds_lose_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let threads: Vec<_> = (0..16)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    KnownHosts::add(&path, &format!("host{i}"), 22, &key(ED_A), i % 2 == 0).unwrap()
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), AddOutcome::Added);
        }
        let kh = KnownHosts::load(&[path]).unwrap();
        assert_eq!(kh.len(), 16);
        for i in 0..16 {
            assert_eq!(
                kh.check(&format!("host{i}"), 22, &key(ED_A)),
                HostKeyCheck::Known
            );
        }
    }

    #[test]
    fn non_utf8_file_is_an_error_with_advice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, [0xFFu8, 0xFE, b'h', 0]).unwrap();
        let e = KnownHosts::load(&[path]).unwrap_err();
        assert!(e.to_string().contains("UTF-16"));
    }

    #[test]
    fn manager_lists_lines_and_removes_byte_exact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let salt = [7u8; 20];
        let text = format!(
            "\u{feff}# comment\r\nalpha.example,10.0.0.1 {ED_A}\r\n{} {ED_B}\r\n@revoked beta {ED_B}\r\n\r\n*.lab {RSA}\r\ngamma {ED_A}",
            hashed_field("hidden.example", &salt)
        );
        std::fs::write(&path, &text).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        assert_eq!(f.lines.len(), 5);
        assert_eq!(
            f.lines[0].hosts,
            HostsView::Names(vec!["alpha.example".into(), "10.0.0.1".into()])
        );
        assert_eq!(f.lines[1].hosts, HostsView::Hashed);
        assert!(f.lines[1].matches("hidden.example", 22));
        assert!(!f.lines[1].matches("hidden.example", 2222));
        assert!(!f.lines[1].contains("hidden"));
        assert_eq!(f.lines[2].marker, Some("@revoked"));
        assert!(f.lines[2].removable.is_err());
        assert!(f.lines[3].matches("x.lab", 22));
        // ssh-keygen -R semantics: every plain line that applies, never the @revoked one.
        let hits: Vec<usize> = f
            .lines_for_host("hidden.example", 22)
            .iter()
            .map(|l| l.line)
            .collect();
        assert_eq!(hits, vec![3]);

        let n = remove_lines(&path, &[f.lines[1].removal(), f.lines[4].removal()]).unwrap();
        assert_eq!(n, 2);
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after,
            format!(
                "\u{feff}# comment\r\nalpha.example,10.0.0.1 {ED_A}\r\n@revoked beta {ED_B}\r\n\r\n*.lab {RSA}\r\n"
            )
        );
        // The previous content is the undo.
        assert_eq!(
            std::fs::read_to_string(dir.path().join("known_hosts.old")).unwrap(),
            text
        );
        // The removed host is a first use again.
        let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
        assert!(matches!(
            kh.check("hidden.example", 22, &key(ED_B)),
            HostKeyCheck::Unknown(_)
        ));
        // No temporary files left behind.
        assert_eq!(dir_names(dir.path()), ["known_hosts", "known_hosts.old"]);
    }

    #[test]
    fn removal_refuses_a_changed_file_and_markers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("a {ED_A}\n@revoked b {ED_B}\n")).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        // The file changes after listing: line 1 is now a different key.
        std::fs::write(&path, format!("a {ED_B}\n@revoked b {ED_B}\n")).unwrap();
        assert!(remove_lines(&path, &[f.lines[0].removal()]).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("a {ED_B}\n@revoked b {ED_B}\n")
        );
        let f = KnownHostsFile::load(&path).unwrap();
        assert!(remove_lines(&path, &[f.lines[1].removal()]).is_err());
        assert!(!dir.path().join("known_hosts.old").exists());
    }

    #[cfg(unix)]
    #[test]
    fn removal_writes_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real_kh");
        std::fs::write(&real, format!("a {ED_A}\nb {ED_B}\n")).unwrap();
        let link = dir.path().join("known_hosts");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let f = KnownHostsFile::load(&link).unwrap();
        remove_lines(&link, &[f.lines[0].removal()]).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(&real).unwrap(),
            format!("b {ED_B}\n")
        );
        assert!(dir.path().join("real_kh.old").exists());
    }

    #[test]
    fn concurrent_add_and_remove_lose_no_added_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let filler: String = (0..60).map(|i| format!("filler{i} {ED_A}\n")).collect();
        std::fs::write(&path, format!("pinned {ED_A}\n{filler}")).unwrap();
        // An unlocked reader (like the connect path) must never fail and never see the pinned host unpinned. Writers
        // never lock known_hosts itself (BUG-001: on Windows the read failed with ERROR_LOCK_VIOLATION).
        let reader = {
            let path = path.clone();
            BackgroundReader::start(move || {
                let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
                assert!(
                    !matches!(kh.check("pinned", 22, &key(ED_B)), HostKeyCheck::Unknown(_)),
                    "pinned host seen as first use"
                );
            })
        };
        let remover = {
            let path = path.clone();
            std::thread::spawn(move || {
                for _ in 0..50 {
                    let f = KnownHostsFile::load(&path).unwrap();
                    if let Some(l) = f.lines.iter().find(|l| l.contains("filler")) {
                        // A concurrent add may change the file between load and remove: that is a refusal, not a
                        // loss. Any other error fails the test (R1 S7).
                        match remove_lines(&path, &[l.removal()]) {
                            Ok(_) => {}
                            Err(e) => assert!(e.to_string().contains("changed"), "{e}"),
                        }
                    }
                }
            })
        };
        for i in 0..50 {
            KnownHosts::add(&path, &format!("added{i}"), 22, &key(ED_B), false).unwrap();
        }
        remover.join().unwrap();
        reader.finish();
        // With the writers quiet, a removal must go through.
        let f = KnownHostsFile::load(&path).unwrap();
        let l = f.lines.iter().find(|l| l.contains("filler")).unwrap();
        assert_eq!(remove_lines(&path, &[l.removal()]).unwrap(), 1);
        let kh = KnownHosts::load(&[path]).unwrap();
        for i in 0..50 {
            assert_eq!(
                kh.check(&format!("added{i}"), 22, &key(ED_B)),
                HostKeyCheck::Known,
                "added{i}"
            );
        }
    }

    /// Runs `body` in a loop on its own thread until [`BackgroundReader::finish`] (which re-raises its panic) or drop
    /// (which stops and joins it first, so a failing test never lets the reader run on into a deleted temp folder and
    /// report a misleading second failure, as the original BUG-001 run did).
    struct BackgroundReader {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        handle: Option<std::thread::JoinHandle<u64>>,
    }

    impl BackgroundReader {
        fn start(body: impl Fn() + Send + 'static) -> BackgroundReader {
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let s = stop.clone();
            let handle = std::thread::spawn(move || {
                let mut rounds = 0u64;
                while !s.load(std::sync::atomic::Ordering::Relaxed) {
                    body();
                    rounds += 1;
                }
                rounds
            });
            BackgroundReader {
                stop,
                handle: Some(handle),
            }
        }

        /// Stops the reader and returns how many rounds it ran; panics if the reader panicked.
        fn finish(mut self) -> u64 {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            match self.handle.take().unwrap().join() {
                Ok(n) => n,
                Err(p) => std::panic::resume_unwind(p),
            }
        }
    }

    impl Drop for BackgroundReader {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    /// REG-063: a reader racing removals sees exactly the old or the new complete file at every instant: never a
    /// partial, empty or missing one (temp file + atomic rename).
    #[test]
    fn reader_racing_rewrites_sees_only_complete_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let lines: Vec<String> = std::iter::once(format!("pinned {ED_A}\n"))
            .chain((0..40).map(|i| format!("filler{i} {RSA}\n")))
            .collect();
        // Fillers are removed in order, so the only valid states are "pinned + filler k.." for k in 0..=40.
        let states: std::collections::HashSet<String> = (0..=40)
            .map(|k| {
                let mut s = lines[0].clone();
                s.extend(lines[1 + k..].iter().cloned());
                s
            })
            .collect();
        std::fs::write(&path, lines.concat()).unwrap();
        let readers: Vec<BackgroundReader> = (0..3)
            .map(|_| {
                let (path, states) = (path.clone(), states.clone());
                BackgroundReader::start(move || {
                    // The connect path's own read (on Windows it rides out the moment a rename refuses opens).
                    let text = read_bounded(&path).expect("a read never fails");
                    assert!(
                        states.contains(&text),
                        "partial known_hosts seen: {} bytes",
                        text.len()
                    );
                })
            })
            .collect();
        for i in 0..40 {
            let f = KnownHostsFile::load(&path).unwrap();
            let l = f
                .lines
                .iter()
                .find(|l| l.contains(&format!("filler{i}")))
                .unwrap();
            assert_eq!(remove_lines(&path, &[l.removal()]).unwrap(), 1);
        }
        let rounds: u64 = readers.into_iter().map(BackgroundReader::finish).sum();
        assert!(rounds > 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), lines[0]);
        assert_eq!(dir_names(dir.path()), ["known_hosts", "known_hosts.old"]);
    }

    /// REG-063: a known_hosts that exists but can't be read is an error, never "no hosts known" (which would turn a
    /// changed key into a first-use question). Only a file that does not exist counts as empty.
    #[test]
    fn a_read_failure_is_an_error_not_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        // A folder where the file should be.
        let folder = dir.path().join("known_hosts_dir");
        std::fs::create_dir(&folder).unwrap();
        assert!(KnownHosts::load(std::slice::from_ref(&folder)).is_err());
        // Undecodable bytes, after a perfectly good file: the whole load fails, it does not drop the bad file.
        let good = dir.path().join("good");
        std::fs::write(&good, format!("other {ED_A}\n")).unwrap();
        let bad = dir.path().join("bad");
        std::fs::write(&bad, b"pinned \xff\xfe\n").unwrap();
        assert!(KnownHosts::load(&[good.clone(), bad]).is_err());
        // Larger than the cap.
        let big = dir.path().join("big");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert!(KnownHosts::load(&[big]).is_err());
        // The manager reports the same errors instead of showing an empty list.
        assert!(KnownHostsFile::load(&folder).is_err());
        // Missing is empty (OpenSSH's behaviour too).
        assert!(
            KnownHosts::load(&[dir.path().join("missing"), good])
                .unwrap()
                .len()
                == 1
        );
    }

    /// BUG-001: while a writer holds the writers' lock (another MyXterm window saving a host, the key manager removing
    /// one), readers still read: known_hosts itself is never locked.
    #[test]
    fn readers_are_never_blocked_by_the_writers_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("pinned {ED_A}\n")).unwrap();
        let real = std::fs::canonicalize(&path).unwrap();
        let held = WriteLock::acquire(&real).unwrap();
        let reader = {
            let path = path.clone();
            std::thread::spawn(move || {
                let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
                kh.check("pinned", 22, &key(ED_A))
            })
        };
        assert_eq!(reader.join().unwrap(), HostKeyCheck::Known);
        drop(held);
        // The lock file sits beside the real file and holds nothing.
        let lock = dir.path().join(".known_hosts.jettyterm-lock");
        assert_eq!(std::fs::metadata(&lock).unwrap().len(), 0);
    }

    /// A line OpenSSH appended after the removal read the file (ssh takes no lock) is not overwritten: the replace
    /// refuses and leaves the file as it is, with no temp file behind.
    #[test]
    fn replace_refuses_when_the_file_changed_after_reading() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let before = format!("a {ED_A}\nb {ED_B}\n");
        std::fs::write(&path, &before).unwrap();
        let real = std::fs::canonicalize(&path).unwrap();
        let meta = std::fs::metadata(&real).unwrap();
        // ssh appends meanwhile.
        let appended = format!("{before}c {ED_A}\n");
        std::fs::write(&path, &appended).unwrap();
        let e = replace_file(
            &real,
            &meta,
            before.as_bytes(),
            format!("a {ED_A}\n").as_bytes(),
        )
        .unwrap_err();
        assert!(e.to_string().contains("changed"), "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), appended);
        assert_eq!(dir_names(dir.path()), ["known_hosts"]);
    }

    #[cfg(unix)]
    #[test]
    fn removal_keeps_the_permission_bits() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("a {ED_A}\nb {ED_B}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        remove_lines(&path, &[f.lines[0].removal()]).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o644);
        // A read-only known_hosts is left alone, as before (the folder is writable, so a rename alone would succeed).
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        assert!(remove_lines(&path, &[f.lines[0].removal()]).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("b {ED_B}\n")
        );
    }

    #[cfg(unix)]
    #[test]
    fn add_refuses_a_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("known_hosts");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &link).unwrap();
        assert!(KnownHosts::add(&link, "h", 22, &key(ED_A), false).is_err());
        assert!(!dir.path().join("nowhere").exists());
    }

    /// R1 K1: only a file that really does not exist reads as empty. A known_hosts (or `.ssh` folder) linked to
    /// something that is not there (an unmounted volume) is a read error, so the connect path refuses instead of
    /// treating every pinned host as first use.
    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_a_read_error_not_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("known_hosts");
        std::os::unix::fs::symlink(dir.path().join("unmounted/known_hosts"), &link).unwrap();
        assert!(KnownHosts::load(std::slice::from_ref(&link)).is_err());
        assert!(KnownHostsFile::load(&link).is_err());
        let ssh_dir = dir.path().join("dot_ssh");
        std::os::unix::fs::symlink(dir.path().join("unmounted"), &ssh_dir).unwrap();
        assert!(KnownHosts::load(&[ssh_dir.join("known_hosts")]).is_err());
    }

    /// No `.ssh` folder at all (a new user) is still "no hosts known": first use, not a refusal.
    #[test]
    fn a_missing_folder_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dot_ssh").join("known_hosts");
        assert!(
            KnownHosts::load(std::slice::from_ref(&path))
                .unwrap()
                .is_empty()
        );
        assert!(KnownHostsFile::load(&path).unwrap().lines.is_empty());
    }

    /// R1 K2: the sidecar lock is a real OS lock (held here through a second handle, as another MyXterm process would
    /// hold it), writers wait for it, and a lock that is never released fails with a clear error instead of hanging.
    #[test]
    fn writers_wait_a_bounded_time_for_another_process_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("a {ED_A}\nb {ED_B}\n")).unwrap();
        let real = std::fs::canonicalize(&path).unwrap();
        let lock_path = sibling(&real, ".", ".jettyterm-lock").unwrap();
        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .unwrap();
        other.lock().unwrap();
        let started = std::time::Instant::now();
        let e = KnownHosts::add(&path, "c", 22, &key(ED_A), false).unwrap_err();
        assert!(e.to_string().contains("still writing"), "{e}");
        assert!(started.elapsed() >= LOCK_WAIT);
        let f = KnownHostsFile::load(&path).unwrap();
        assert!(remove_lines(&path, &[f.lines[0].removal()]).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("a {ED_A}\nb {ED_B}\n")
        );
        // Released while a writer waits: the writer goes ahead.
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(other);
        });
        KnownHosts::add(&path, "c", 22, &key(ED_A), false).unwrap();
        release.join().unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("\nc "));
    }

    /// OpenSSH for Windows opens known_hosts without delete sharing while it reads it; the rename then fails with a
    /// sharing error until ssh closes the file. The removal waits briefly instead of failing at once.
    #[cfg(windows)]
    #[test]
    fn removal_waits_for_a_reader_without_delete_sharing() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_WRITE: u32 = 2;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("a {ED_A}\nb {ED_B}\n")).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });
        assert_eq!(remove_lines(&path, &[f.lines[0].removal()]).unwrap(), 1);
        release.join().unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("b {ED_B}\n")
        );
        assert_eq!(dir_names(dir.path()), ["known_hosts", "known_hosts.old"]);
    }
}
