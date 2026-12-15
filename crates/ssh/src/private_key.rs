//! In-memory credential import. Never propagate parser diagnostics containing input.
use russh::keys::ssh_key::{HashAlg, Kdf, PrivateKey};

#[derive(Debug, thiserror::Error)]
pub(crate) enum KeyError {
    #[error("Private key requires a passphrase")]
    Locked,
    #[error("{0}")]
    Invalid(&'static str),
}

use KeyError::{Invalid, Locked};

/// Public metadata only. An encrypted OpenSSH envelope can be inspected before decryption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    pub algorithm: String,
    pub fingerprint: String,
    pub encrypted: bool,
}

/// Inspect an SSH private key, checking the passphrase if supplied. Run off the UI thread.
pub fn inspect_private_key(bytes: &[u8], passphrase: Option<&[u8]>) -> Result<KeyInfo, String> {
    let (key, encrypted) = parse(bytes, passphrase).map_err(|e| e.to_string())?;
    Ok(KeyInfo {
        algorithm: key.algorithm().to_string(),
        fingerprint: key.public_key().fingerprint(HashAlg::Sha256).to_string(),
        encrypted,
    })
}

/// Require a readable, unlocked private key. Run off the UI thread.
pub fn verify_private_key(bytes: &[u8], passphrase: Option<&[u8]>) -> Result<(), String> {
    unlock(bytes, passphrase)
        .map(drop)
        .map_err(|e| e.to_string())
}

pub(crate) fn unlock(bytes: &[u8], passphrase: Option<&[u8]>) -> Result<PrivateKey, KeyError> {
    let (key, _) = parse(bytes, passphrase)?;
    if key.is_encrypted() {
        return Err(Locked);
    }
    Ok(key)
}

fn parse(bytes: &[u8], passphrase: Option<&[u8]>) -> Result<(PrivateKey, bool), KeyError> {
    const INVALID: KeyError = Invalid("Invalid or unsupported SSH private key");
    if bytes.len() > crate::keys::MAX_KEY_FILE_BYTES as usize {
        return Err(Invalid("Private key exceeds 64 KiB"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?.trim();
    if text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") {
        let key = PrivateKey::from_openssh(text).map_err(|_| INVALID)?;
        let encrypted = key.is_encrypted();
        if encrypted && let Some(pass) = passphrase {
            // An imported file controls the cost of bcrypt-pbkdf.
            if !matches!(
                key.kdf(),
                Kdf::Bcrypt {
                    rounds: 1..=1024,
                    ..
                }
            ) {
                return Err(Invalid("Unsupported private key KDF or work factor"));
            }
            return key
                .decrypt(pass)
                .map(|k| (k, true))
                .map_err(|_| Invalid("Incorrect passphrase or invalid private key"));
        }
        return Ok((key, encrypted));
    }
    let encrypted = text.starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || text.lines().any(|l| l == "Proc-Type: 4,ENCRYPTED");
    let Some(label) = text
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("-----BEGIN "))
        .and_then(|l| l.strip_suffix("-----"))
    else {
        return Err(INVALID);
    };
    if !matches!(
        label,
        "RSA PRIVATE KEY" | "EC PRIVATE KEY" | "PRIVATE KEY" | "ENCRYPTED PRIVATE KEY"
    ) || !text.ends_with(&format!("-----END {label}-----"))
        || text.matches("-----BEGIN ").count() != 1
        || text.matches("-----END ").count() != 1
    {
        return Err(INVALID);
    }
    let pass = if encrypted {
        Some(
            std::str::from_utf8(passphrase.ok_or(Locked)?)
                .map_err(|_| Invalid("Invalid passphrase encoding"))?,
        )
    } else {
        None
    };
    russh::keys::decode_secret_key(text, pass)
        .map(|key| (key, encrypted))
        .map_err(|_| Invalid("Invalid private key or passphrase"))
}
