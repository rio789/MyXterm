//! Built-in SSH connection configuration. The caller supplies connection settings and the known_hosts files to consult.

use crate::proxy::Proxy;
use std::path::PathBuf;
use std::time::Duration;

/// Which authentication methods may be tried on a hop. Order is fixed: agent, key files, password, keyboard-interactive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthMethods {
    pub agent: bool,
    pub key_files: bool,
    pub password: bool,
    pub keyboard_interactive: bool,
}

impl Default for AuthMethods {
    fn default() -> Self {
        AuthMethods {
            agent: true,
            key_files: true,
            password: true,
            keyboard_interactive: true,
        }
    }
}

/// Per-hop legacy switches (SSH-015 design, SSH_ENGINE_R1 §5). All off by default; each is separate and never enabled
/// automatically after a failure. What was used is reported in [`crate::HopInfo::legacy_used`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LegacyAlgorithms {
    /// Allow SHA-1 `ssh-rsa` user-authentication signatures for servers that accept nothing else.
    pub rsa_sha1_user_sig: bool,
}

/// One SSH server in the chain (a jump host or the target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HopConfig {
    /// Host name or address as the user wrote it. It is also the known_hosts lookup name.
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Private key files the user configured, tried in order after the agent. OpenSSH, PEM and PuTTY formats;
    /// `<path>-cert.pub` next to a key is used as its certificate. One that is missing or unreadable is reported
    /// ([`crate::Notice::KeyFileUnavailable`] and the attempted-methods list) and skipped.
    pub identity_files: Vec<PathBuf>,
    /// OpenSSH's default identities ([`crate::default_identity_files`]), tried after `identity_files` (a path already
    /// there is not offered twice). Missing or unreadable ones are skipped silently, as OpenSSH does.
    pub default_identity_files: Vec<PathBuf>,
    /// If not empty, only agent identities with these SHA256 fingerprints (`SHA256:...`) are offered, in this order
    /// (OpenSSH's `IdentitiesOnly` idea). Key files are always offered.
    pub identity_fingerprints: Vec<String>,
    pub methods: AuthMethods,
    pub legacy: LegacyAlgorithms,
}

impl HopConfig {
    pub fn new(host: impl Into<String>, port: u16, user: impl Into<String>) -> HopConfig {
        HopConfig {
            host: host.into(),
            port,
            user: user.into(),
            identity_files: Vec::new(),
            default_identity_files: Vec::new(),
            identity_fingerprints: Vec::new(),
            methods: AuthMethods::default(),
            legacy: LegacyAlgorithms::default(),
        }
    }

    pub fn with_identity_file(mut self, path: impl Into<PathBuf>) -> HopConfig {
        self.identity_files.push(path.into());
        self
    }

    pub fn with_methods(mut self, methods: AuthMethods) -> HopConfig {
        self.methods = methods;
        self
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let bad_host = self.host.is_empty()
            || self.host.len() > 255
            || self.host.starts_with('-')
            || self.host.chars().any(|c| {
                c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | ',' | '@')
            });
        if bad_host {
            return Err(format!("invalid host name {:?}", self.host));
        }
        if self.port == 0 {
            return Err("port 0".into());
        }
        // Printable, no whitespace (SSH_ENGINE_R1 F16: a user like "x target" must not make a jump prompt read like the
        // target). `@` stays allowed for PAM-gateway composite user names.
        if self.user.is_empty()
            || self.user.len() > 255
            || self
                .user
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'))
        {
            return Err("invalid user name".into());
        }
        Ok(())
    }
}

/// Where the SSH agent is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSource {
    /// `SSH_AUTH_SOCK` on Unix; the OpenSSH agent pipe, then Pageant, on Windows.
    Env,
    /// An explicit Unix socket path (or Windows named pipe).
    Path(PathBuf),
    /// Never contact an agent (REG-030: a disabled agent receives zero connections).
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keepalive {
    /// Send a keepalive after this long without traffic from the server.
    pub interval: Duration,
    /// Close the connection after this many unanswered keepalives. Must be at least 1 (0 would mean "never give up").
    pub max_missed: usize,
}

impl Default for Keepalive {
    fn default() -> Self {
        Keepalive {
            interval: Duration::from_secs(30),
            max_missed: 3,
        }
    }
}

/// Everything [`crate::connect`] needs.
#[derive(Debug, Clone)]
pub struct ConnectConfig {
    pub target: HopConfig,
    /// ProxyJump chain, nearest first (`-J a,b` is `[a, b]`). Each hop is reached through the previous one with
    /// `direct-tcpip`, verified against known_hosts and authenticated on its own.
    pub jumps: Vec<HopConfig>,
    /// known_hosts files consulted for every hop, in order. Nothing is written to them by connecting.
    pub known_hosts: Vec<PathBuf>,
    pub agent: AgentSource,
    /// Applies to TCP connect, to each jump channel open, and to key exchange + authentication of each hop. Time spent
    /// waiting for the broker (the user typing) does not count.
    pub timeout: Duration,
    pub keepalive: Option<Keepalive>,
    /// Messages russh buffers per channel. Our per-channel pump drains this queue continuously, so it never fills.
    pub channel_buffer: usize,
    /// Memory backstop per channel (queued payload plus bookkeeping). A consumer that stops reading pauses its
    /// channel's sender through the SSH window ([`crate::channel::WINDOW`]) long before this; only an internal fault
    /// reaches it, and then that **channel** is closed with [`crate::ChannelCloseReason::Overflow`] (ADR-0004 point 5).
    /// Must be at least two windows.
    pub channel_byte_cap: usize,
    /// One budget per hop for all public-key offers (agent identities, key files, certificates). Servers count each
    /// refused offer against `MaxAuthTries` (OpenSSH default 6), so the default leaves room for a password or MFA prompt.
    pub max_key_offers: usize,
    /// How long to wait for the agent to answer (connect, list identities). A signature may wait for the user (touch,
    /// confirm) up to `agent_sign_timeout`; neither counts against `timeout`.
    pub agent_timeout: Duration,
    pub agent_sign_timeout: Duration,
    /// How the first hop (the nearest jump host, or the target without jumps) is reached: a SOCKS5/HTTP proxy or a
    /// ProxyCommand child. `None` = direct TCP. Later hops always go through the previous hop.
    pub proxy: Option<Proxy>,
    /// Test only: the window the engine's violation check assumes the peer was given, smaller than the one russh really
    /// grants, so an honest test server trips the check (FLOW_CONTROL_R1 Q6.10). Also lifts the two-window minimum of
    /// `channel_byte_cap`.
    #[cfg(feature = "test-fixture")]
    #[doc(hidden)]
    pub test_assumed_window: Option<u32>,
    /// Benchmark only: russh's upstream receipt-driven window (re-opened on arrival), for before/after numbers. Turns
    /// the violation check off (the peer then legitimately has more than we credited).
    #[cfg(feature = "test-fixture")]
    #[doc(hidden)]
    pub test_receipt_window: bool,
}

impl ConnectConfig {
    pub fn new(target: HopConfig, known_hosts: Vec<PathBuf>) -> ConnectConfig {
        ConnectConfig {
            target,
            jumps: Vec::new(),
            known_hosts,
            agent: AgentSource::Env,
            timeout: Duration::from_secs(15),
            keepalive: Some(Keepalive::default()),
            channel_buffer: 64,
            channel_byte_cap: 16 * 1024 * 1024,
            max_key_offers: 5,
            agent_timeout: Duration::from_secs(5),
            agent_sign_timeout: Duration::from_secs(120),
            proxy: None,
            #[cfg(feature = "test-fixture")]
            test_assumed_window: None,
            #[cfg(feature = "test-fixture")]
            test_receipt_window: false,
        }
    }

    pub fn with_jump(mut self, hop: HopConfig) -> ConnectConfig {
        self.jumps.push(hop);
        self
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        for h in self.hops() {
            h.validate()?;
        }
        if self.known_hosts.is_empty() {
            return Err("no known_hosts file given; host keys can't be verified".into());
        }
        if self.keepalive.is_some_and(|k| k.max_missed == 0) {
            return Err("keepalive.max_missed must be at least 1".into());
        }
        if let Some(p) = &self.proxy {
            p.validate()?;
        }
        #[cfg(feature = "test-fixture")]
        let fixture = self.test_assumed_window.is_some() || self.test_receipt_window;
        #[cfg(not(feature = "test-fixture"))]
        let fixture = false;
        // Below two windows an honest peer could reach the memory cap again (FLOW_CONTROL_R1 M3.4).
        let min = 2 * crate::channel::WINDOW as usize;
        if self.channel_byte_cap < min && !fixture {
            return Err(format!(
                "channel_byte_cap must be at least {} MiB (two SSH windows)",
                min / (1024 * 1024)
            ));
        }
        Ok(())
    }

    /// Hops in connection order: jumps first, target last.
    pub(crate) fn hops(&self) -> impl Iterator<Item = &HopConfig> {
        self.jumps.iter().chain(std::iter::once(&self.target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_validation() {
        assert!(HopConfig::new("example.org", 22, "u").validate().is_ok());
        assert!(HopConfig::new("2001:db8::1", 22, "u").validate().is_ok());
        for bad in ["", "-oProxyCommand=x", "a b", "a\nb", "u@h", "a,b"] {
            assert!(HopConfig::new(bad, 22, "u").validate().is_err(), "{bad:?}");
        }
        assert!(HopConfig::new("h", 0, "u").validate().is_err());
        assert!(HopConfig::new("h", 22, "").validate().is_err());
        assert!(HopConfig::new("h", 22, "a\u{7}").validate().is_err());
        assert!(HopConfig::new("h", 22, "x target").validate().is_err());
        assert!(HopConfig::new("h", 22, "a\u{202E}b").validate().is_err());
        assert!(
            HopConfig::new("h", 22, "user@target@psm")
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn connect_config_validation() {
        let mut c = ConnectConfig::new(HopConfig::new("h", 22, "u"), vec!["kh".into()]);
        assert!(c.validate().is_ok());
        c.keepalive = Some(Keepalive {
            max_missed: 0,
            ..Keepalive::default()
        });
        assert!(c.validate().is_err());
        c.keepalive = None;
        c.channel_byte_cap = 2 * crate::channel::WINDOW as usize - 1;
        assert!(c.validate().is_err());
        c.channel_byte_cap = 2 * crate::channel::WINDOW as usize;
        assert!(c.validate().is_ok());
        c.known_hosts.clear();
        assert!(c.validate().is_err());
    }
}
