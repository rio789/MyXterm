//! Where a built-in-engine tab connects: an explicit, validated description built by the app from a saved session.

use jettyterm_ssh::{
    AgentSource, AuthMethods, ConnectConfig, HopConfig, Keepalive, Proxy, X11Mode,
};
use std::path::PathBuf;
use std::time::Duration;

/// One SSH server (a jump host or the target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Key files the session configured, tried after the agent; one that is missing or unreadable is reported.
    pub identity_files: Vec<PathBuf>,
    /// OpenSSH's default identities, tried after `identity_files`; missing ones are skipped silently.
    pub default_identity_files: Vec<PathBuf>,
}

impl Hop {
    pub fn new(host: impl Into<String>, port: u16, user: impl Into<String>) -> Hop {
        Hop {
            host: host.into(),
            port,
            user: user.into(),
            identity_files: Vec::new(),
            default_identity_files: Vec::new(),
        }
    }

    fn config(&self) -> HopConfig {
        let mut h = HopConfig::new(self.host.clone(), self.port, self.user.clone());
        h.identity_files = self.identity_files.clone();
        h.default_identity_files = self.default_identity_files.clone();
        h
    }

    /// `user@host[:port]`.
    pub fn label(&self) -> String {
        if self.port == 22 {
            format!("{}@{}", self.user, self.host)
        } else {
            format!("{}@{}:{}", self.user, self.host, self.port)
        }
    }
}

/// A built-in-engine connection: target, jump chain (nearest first) and the engine options a session can set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub hop: Hop,
    /// Authentication methods allowed for the target hop.
    pub auth_methods: AuthMethods,
    pub jumps: Vec<Hop>,
    /// known_hosts files consulted for every hop; the first one is where "Trust and save" appends.
    pub known_hosts: Vec<PathBuf>,
    pub agent: AgentSource,
    /// Keepalive interval; `None` = the engine default (30 s, 3 missed).
    pub keepalive: Option<Duration>,
    /// TCP connect / key exchange / authentication timeout; `None` = the engine default (15 s).
    pub timeout: Option<Duration>,
    /// `TERM` sent with the PTY request.
    pub term: String,
    /// SOCKS5 / HTTP proxy or ProxyCommand in front of the first hop (SSH-010).
    pub proxy: Option<Proxy>,
    /// X11 forwarding for the shell (SSH-018); `None` = off.
    pub x11: Option<X11Mode>,
}

impl Target {
    pub fn new(hop: Hop, known_hosts: Vec<PathBuf>) -> Target {
        Target {
            hop,
            auth_methods: AuthMethods::default(),
            jumps: Vec::new(),
            known_hosts,
            agent: AgentSource::Env,
            keepalive: None,
            timeout: None,
            term: "xterm-256color".into(),
            proxy: None,
            x11: None,
        }
    }

    /// `user@host[:port]` plus ` via a,b` for a jump chain.
    pub fn label(&self) -> String {
        let mut s = self.hop.label();
        if !self.jumps.is_empty() {
            let via: Vec<String> = self.jumps.iter().map(Hop::label).collect();
            s.push_str(" via ");
            s.push_str(&via.join(", "));
        }
        match &self.proxy {
            Some(Proxy::Server(p)) => {
                s.push_str(&format!(" through {} {}:{}", p.kind.name(), p.host, p.port))
            }
            Some(Proxy::Command(argv)) => {
                s.push_str(" through ");
                s.push_str(argv.first().map(String::as_str).unwrap_or("proxy command"));
            }
            None => {}
        }
        s
    }

    /// The engine configuration. Validation of hosts and users happens in `jettyterm_ssh::connect`.
    pub fn connect_config(&self) -> ConnectConfig {
        let mut c = ConnectConfig::new(self.hop.config(), self.known_hosts.clone());
        c.target.methods = self.auth_methods;
        c.jumps = self.jumps.iter().map(Hop::config).collect();
        c.agent = self.agent.clone();
        c.proxy = self.proxy.clone();
        if let Some(t) = self.timeout {
            c.timeout = t;
        }
        if let Some(i) = self.keepalive {
            c.keepalive = Some(Keepalive {
                interval: i,
                ..Keepalive::default()
            });
        }
        c
    }

    /// Where "Trust and save" writes: the first known_hosts file.
    pub fn save_file(&self) -> Option<&PathBuf> {
        self.known_hosts.first()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_carries_chain_and_options() {
        let mut t = Target::new(Hop::new("db.example", 2222, "root"), vec!["/tmp/kh".into()]);
        t.hop.identity_files.push("/k/id".into());
        t.hop
            .default_identity_files
            .push("/home/me/.ssh/id_ed25519".into());
        t.jumps.push(Hop::new("bastion", 22, "ops"));
        t.keepalive = Some(Duration::from_secs(10));
        t.timeout = Some(Duration::from_secs(7));
        assert_eq!(t.label(), "root@db.example:2222 via ops@bastion");
        let c = t.connect_config();
        assert_eq!(c.target.host, "db.example");
        assert_eq!(c.target.port, 2222);
        assert_eq!(c.target.identity_files, vec![PathBuf::from("/k/id")]);
        assert_eq!(
            c.target.default_identity_files,
            vec![PathBuf::from("/home/me/.ssh/id_ed25519")],
            "default identities stay apart from the configured key (BUG-056)"
        );
        assert_eq!(c.jumps.len(), 1);
        assert_eq!(c.jumps[0].user, "ops");
        assert!(c.jumps[0].identity_files.is_empty());
        assert_eq!(c.timeout, Duration::from_secs(7));
        assert_eq!(c.keepalive.unwrap().interval, Duration::from_secs(10));
        assert_eq!(c.known_hosts, vec![PathBuf::from("/tmp/kh")]);
        assert_eq!(t.save_file(), Some(&PathBuf::from("/tmp/kh")));
        assert!(c.proxy.is_none());
    }

    #[test]
    fn target_auth_methods_reach_connection_config() {
        let mut target = Target::new(Hop::new("db.example", 22, "root"), vec!["/tmp/kh".into()]);
        target.auth_methods = AuthMethods {
            agent: false,
            key_files: false,
            password: true,
            keyboard_interactive: false,
        };
        assert_eq!(target.connect_config().target.methods, target.auth_methods);
    }

    #[test]
    fn proxy_is_passed_on_and_shown_in_the_label() {
        let mut t = Target::new(Hop::new("db", 22, "root"), vec!["/tmp/kh".into()]);
        t.proxy = Some(Proxy::Server(jettyterm_ssh::ProxyServer {
            kind: jettyterm_ssh::ProxyKind::Socks5,
            host: "proxy.corp".into(),
            port: 1080,
            auth: None,
        }));
        assert_eq!(t.label(), "root@db through socks5 proxy.corp:1080");
        assert_eq!(t.connect_config().proxy, t.proxy);
        t.proxy = Some(Proxy::Command(vec!["aws".into(), "ssm".into()]));
        assert_eq!(t.label(), "root@db through aws");
    }
}
