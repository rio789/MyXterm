//! Windows Credential Manager backend, via `windows-native-keyring-store` (which wraps `CredWriteW`/`CredReadW`/
//! `CredDeleteW`, so this crate keeps `forbid(unsafe_code)`).
//!
//! Item layout: `CRED_TYPE_GENERIC`, target name `<service>/<id>` (service = [`crate::service_name`], e.g.
//! `org.jettyterm.JettyTerm/c-0123…`), persistence `CRED_PERSIST_LOCAL_MACHINE` (this user, this machine; never
//! `CRED_PERSIST_ENTERPRISE`, which roams with the domain profile). No hostnames in the target name; the scope is inside
//! the blob. Credential Manager protects per user, not per app (DES-005 §4.8). The blob limit is 2560 bytes
//! (`CRED_MAX_CREDENTIAL_BLOB_SIZE`), which `CredentialStore` keeps every record under.

use crate::{Error, Result, Secret, SecretStore, check_id, check_secret};
use keyring_core::Entry;
use keyring_core::api::CredentialStoreApi;
use std::collections::HashMap;
use std::sync::Arc;
use windows_native_keyring_store::Store;

#[derive(Debug, Clone)]
pub struct CredentialManagerStore {
    service: String,
}

impl Default for CredentialManagerStore {
    fn default() -> Self {
        CredentialManagerStore::new()
    }
}

/// Maps a keyring-core error without ever formatting its payload (`BadEncoding`/`BadDataFormat` carry raw bytes).
fn map_err(what: &str, e: keyring_core::Error) -> Error {
    use keyring_core::Error as K;
    let detail = match &e {
        K::PlatformFailure(p) => format!("platform failure: {p}"),
        K::NoStorageAccess(p) => format!("no storage access: {p}"),
        K::NoEntry => "no entry".into(),
        K::BadEncoding(_) | K::BadDataFormat(..) => "bad data format".into(),
        K::TooLong(field, max) => format!("{field} longer than {max}"),
        K::Invalid(field, why) => format!("invalid {field}: {why}"),
        _ => "credential manager error".into(),
    };
    match e {
        K::NoStorageAccess(_) => {
            Error::Unavailable(format!("Windows Credential Manager: {detail}"))
        }
        _ => Error::Backend(format!("{what} failed: {detail}")),
    }
}

impl CredentialManagerStore {
    pub fn new() -> CredentialManagerStore {
        CredentialManagerStore {
            service: crate::service_name().to_string(),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    fn entry(&self, id: &str) -> Result<Entry> {
        let store: Arc<Store> = Store::new().map_err(|e| map_err("credential store", e))?;
        let target = format!("{}/{id}", self.service);
        let mods: HashMap<&str, &str> =
            HashMap::from([("target", target.as_str()), ("persistence", "Local")]);
        store
            .build(&self.service, id, Some(&mods))
            .map_err(|e| map_err("credential entry", e))
    }
}

impl SecretStore for CredentialManagerStore {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        check_id(id)?;
        match self.entry(id)?.get_secret() {
            Ok(bytes) => Ok(Some(Secret::new(bytes))),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_err("credential read", e)),
        }
    }

    fn set(&self, id: &str, secret: &Secret) -> Result<()> {
        check_id(id)?;
        check_secret(secret)?;
        self.entry(id)?
            .set_secret(secret.expose())
            .map_err(|e| map_err("credential write", e))
    }

    fn delete(&self, id: &str) -> Result<bool> {
        check_id(id)?;
        match self.entry(id)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring_core::Error::NoEntry) => Ok(false),
            Err(e) => Err(map_err("credential delete", e)),
        }
    }
}
