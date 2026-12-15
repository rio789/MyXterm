//! Per-host RDP security history in the profile database (RDP_TLS_GFX_R1 A-1).
//!
//! The X.224 selection is cleartext and forgeable. Under NLA a party holding the accepted certificate but not the
//! password can't finish CredSSP; on the TLS path the password goes into the Client Info PDU, so whoever holds the
//! accepted certificate gets it. The record makes that trade explicit per host:
//!
//! | record          | server selects NLA        | server selects TLS                                  |
//! |-----------------|---------------------------|-----------------------------------------------------|
//! | none            | proceed, record `nla`     | consent card; on accept record `tls`                |
//! | `nla`           | proceed                   | downgrade card (stronger), explicit accept only     |
//! | `tls`           | proceed, record `nla`     | proceed                                             |

use jettyterm_paths::profile_db::{self, RDP_SECURITY_KEY};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

const MAX_HOSTS: usize = 100_000;
const MAX_BYTES: usize = 32 * 1024 * 1024;

/// What a host did before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Seen {
    #[default]
    #[serde(skip)]
    None,
    /// Signed in with NLA at least once.
    Nla,
    /// The user accepted TLS without NLA for this host.
    TlsAccepted,
}

/// What the app does when the helper reports TLS without NLA (`NeedPassword { nla: false }`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsGate {
    /// Accepted before: read the password (typed or saved) and send it.
    Proceed,
    /// First time this host uses TLS without NLA: ask.
    Consent,
    /// This host used NLA before: something may be interfering. Ask with stronger words.
    Downgrade,
}

/// A saved credential also requires the downgrade prompt when no history exists for the host.
pub fn tls_gate(seen: Seen, remembered: bool) -> TlsGate {
    match (seen, remembered) {
        (Seen::TlsAccepted, _) => TlsGate::Proceed,
        (Seen::Nla, _) | (Seen::None, true) => TlsGate::Downgrade,
        (Seen::None, false) => TlsGate::Consent,
    }
}

type History = BTreeMap<String, Seen>;

fn key(host: &str, port: u16) -> Option<String> {
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    Some(format!("{}:{port}", host.to_ascii_lowercase()))
}

fn decode(bytes: Option<&[u8]>) -> io::Result<History> {
    let Some(bytes) = bytes else {
        return Ok(History::new());
    };
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "RDP security record is too large",
        ));
    }
    let history: History = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    if history.len() > MAX_HOSTS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Too many RDP security records",
        ));
    }
    Ok(history)
}

/// Reads the recorded security state for this host and port.
pub fn seen(path: &Path, host: &str, port: u16) -> io::Result<Seen> {
    let bytes = profile_db::read(path, RDP_SECURITY_KEY)?;
    let history = decode(bytes.as_deref())?;
    Ok(key(host, port)
        .and_then(|key| history.get(&key).copied())
        .unwrap_or_default())
}

/// Records a completed NLA sign-in.
pub fn record_nla(path: &Path, host: &str, port: u16) -> io::Result<()> {
    set(path, host, port, Seen::Nla)
}

/// Records the user's approval of TLS without NLA.
pub fn accept_tls(path: &Path, host: &str, port: u16) -> io::Result<()> {
    set(path, host, port, Seen::TlsAccepted)
}

fn set(path: &Path, host: &str, port: u16, state: Seen) -> io::Result<()> {
    let key =
        key(host, port).ok_or_else(|| io::Error::other("a host record needs a plain host name"))?;
    profile_db::update(path, RDP_SECURITY_KEY, |current| {
        let mut history = decode(current)?;
        history.insert(key, state);
        if history.len() > MAX_HOSTS {
            return Err(io::Error::other("Too many RDP security records"));
        }
        let bytes = serde_json::to_vec(&history).map_err(io::Error::other)?;
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::other("RDP security record is too large"));
        }
        Ok(bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_follows_the_table() {
        assert_eq!(tls_gate(Seen::None, false), TlsGate::Consent);
        assert_eq!(tls_gate(Seen::None, true), TlsGate::Downgrade);
        assert_eq!(tls_gate(Seen::Nla, false), TlsGate::Downgrade);
        assert_eq!(tls_gate(Seen::Nla, true), TlsGate::Downgrade);
        assert_eq!(tls_gate(Seen::TlsAccepted, false), TlsGate::Proceed);
        assert_eq!(tls_gate(Seen::TlsAccepted, true), TlsGate::Proceed);
    }

    #[test]
    fn legacy_history_is_ignored_and_new_records_share_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(profile_db::FILE_NAME);
        let old = dir.path().join("rdp_security.txt");
        let old_data = b"srv.example.test:3389 tls\n";
        std::fs::write(&old, old_data).unwrap();
        profile_db::update::<io::Error>(&path, profile_db::SESSIONS_KEY, |_| {
            Ok(b"sessions".to_vec())
        })
        .unwrap();
        assert_eq!(seen(&path, "srv.example.test", 3389).unwrap(), Seen::None);
        accept_tls(&path, "srv.example.test", 3392).unwrap();
        record_nla(&path, "SRV.example.test", 3389).unwrap();
        assert_eq!(seen(&path, "srv.example.test", 3389).unwrap(), Seen::Nla);
        assert_eq!(
            seen(&path, "srv.example.test", 3392).unwrap(),
            Seen::TlsAccepted
        );
        assert_eq!(seen(&path, "srv.example.test", 3390).unwrap(), Seen::None);
        assert_eq!(std::fs::read(old).unwrap(), old_data);
        assert_eq!(
            profile_db::read(&path, profile_db::SESSIONS_KEY)
                .unwrap()
                .unwrap(),
            b"sessions"
        );
    }

    #[test]
    fn concurrent_host_updates_and_later_nla_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(profile_db::FILE_NAME);
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                accept_tls(&path, "other.example.test", 3389).unwrap();
            });
            start.wait();
            accept_tls(&path, "srv.example.test", 3389).unwrap();
        });
        record_nla(&path, "srv.example.test", 3389).unwrap();
        assert_eq!(seen(&path, "srv.example.test", 3389).unwrap(), Seen::Nla);
        assert_eq!(
            seen(&path, "other.example.test", 3389).unwrap(),
            Seen::TlsAccepted
        );
    }

    #[test]
    fn invalid_hosts_and_damaged_history_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(profile_db::FILE_NAME);
        assert!(accept_tls(&path, "bad host", 1).is_err());
        assert!(!path.exists());
        profile_db::update::<io::Error>(&path, RDP_SECURITY_KEY, |_| Ok(b"invalid".to_vec()))
            .unwrap();
        assert!(seen(&path, "srv.example.test", 3389).is_err());
        assert!(record_nla(&path, "srv.example.test", 3389).is_err());
        assert_eq!(
            profile_db::read(&path, RDP_SECURITY_KEY).unwrap().unwrap(),
            b"invalid"
        );
    }
}
