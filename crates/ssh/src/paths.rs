//! Default OpenSSH file locations, per platform. Nothing here reads or writes the files; callers pass paths explicitly.

use std::path::PathBuf;

/// The user's `.ssh` directory: `%USERPROFILE%\.ssh` on Windows (what Windows OpenSSH uses), `$HOME/.ssh` elsewhere.
pub fn default_ssh_dir() -> Option<PathBuf> {
    jettyterm_paths::home_dir().map(|h| h.join(".ssh"))
}

/// `~/.ssh/known_hosts` (the file OpenSSH writes). A portable MyXterm uses its own file instead
/// (`jettyterm_paths::known_hosts_override`); the caller decides.
pub fn default_known_hosts() -> Option<PathBuf> {
    default_ssh_dir().map(|d| d.join("known_hosts"))
}

/// OpenSSH's default identity files, in its order (missing ones are skipped when connecting).
pub fn default_identity_files() -> Vec<PathBuf> {
    default_ssh_dir()
        .map(|d| {
            ["id_ed25519", "id_ecdsa", "id_rsa"]
                .iter()
                .map(|n| d.join(n))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_live_under_dot_ssh() {
        if let Some(kh) = default_known_hosts() {
            assert!(kh.ends_with(".ssh/known_hosts") || kh.ends_with(".ssh\\known_hosts"));
        }
        assert!(
            default_identity_files()
                .iter()
                .all(|p| p.parent() == default_ssh_dir().as_deref())
        );
    }
}
