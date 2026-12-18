//! Linux Secret Service backend (freedesktop.org Secret Service API over the D-Bus session bus: GNOME Keyring,
//! KeePassXC, KWallet ≥ 5.97…), via the `secret-service` crate's blocking API (pure-Rust zbus, Diffie-Hellman
//! session encryption so secrets don't cross the bus in clear).
//!
//! Item layout: the `default` collection, attributes `{application: <service>, id: <credential id>}` (service =
//! [`crate::service_name`]), label `MyXterm credential <id>`, content type `application/octet-stream`. No hostnames in
//! attributes or label; the scope is inside the secret. Secret Service protects per user, not per app (DES-005
//! §4.8).
//!
//! No Secret Service on the bus (headless box, no session bus, no default collection) is [`Error::Unavailable`]: the
//! UI explains it, and MyXterm never falls back to a file (an encrypted vault file is the opt-in VAULT-002). A locked
//! collection is unlocked through the provider's own prompt; a dismissed prompt is an error. Calls block (D-Bus
//! round trips), so callers keep them off the UI thread.

use crate::{Error, Result, Secret, SecretStore, check_id, check_secret};
use secret_service::EncryptionType;
use secret_service::blocking::{Collection, SecretService};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct SecretServiceStore {
    service: String,
}

impl Default for SecretServiceStore {
    fn default() -> Self {
        SecretServiceStore::new()
    }
}

fn map_err(what: &str, e: secret_service::Error) -> Error {
    use secret_service::Error as S;
    match e {
        S::Unavailable => {
            Error::Unavailable("no Secret Service provider on the D-Bus session bus".into())
        }
        S::Zbus(z) => Error::Unavailable(format!("D-Bus session bus: {z}")),
        S::Locked => Error::Backend(format!("{what} failed: the collection is locked")),
        S::Prompt | S::PromptDisconnected => {
            Error::Backend(format!("{what} failed: the unlock prompt was dismissed"))
        }
        S::NoResult => Error::Unavailable("the Secret Service has no default collection".into()),
        other => Error::Backend(format!("{what} failed: {other}")),
    }
}

impl SecretServiceStore {
    pub fn new() -> SecretServiceStore {
        SecretServiceStore {
            service: crate::service_name().to_string(),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    /// Connects and finds the default collection, nothing more: no item is read and no unlock prompt is shown.
    pub fn probe(&self) -> Result<()> {
        let ss = SecretService::connect(EncryptionType::Dh).map_err(|e| map_err("probe", e))?;
        ss.get_default_collection()
            .map(|_| ())
            .map_err(|e| map_err("probe", e))
    }

    fn attributes<'a>(&'a self, id: &'a str) -> HashMap<&'a str, &'a str> {
        HashMap::from([("application", self.service.as_str()), ("id", id)])
    }

    fn with_collection<T>(
        &self,
        what: &str,
        f: impl FnOnce(&Collection<'_>) -> std::result::Result<T, secret_service::Error>,
    ) -> Result<T> {
        let ss = SecretService::connect(EncryptionType::Dh).map_err(|e| map_err(what, e))?;
        let collection = ss.get_default_collection().map_err(|e| map_err(what, e))?;
        collection.ensure_unlocked().map_err(|e| map_err(what, e))?;
        f(&collection).map_err(|e| map_err(what, e))
    }
}

impl SecretStore for SecretServiceStore {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        check_id(id)?;
        let bytes = self.with_collection("secret read", |c| {
            let items = c.search_items(self.attributes(id))?;
            match items.first() {
                Some(item) => item.get_secret().map(Some),
                None => Ok(None),
            }
        })?;
        Ok(bytes.map(Secret::new))
    }

    fn set(&self, id: &str, secret: &Secret) -> Result<()> {
        check_id(id)?;
        check_secret(secret)?;
        let label = crate::device::label(id);
        self.with_collection("secret write", |c| {
            c.create_item(
                &label,
                self.attributes(id),
                secret.expose(),
                true,
                "application/octet-stream",
            )
            .map(|_| ())
        })
    }

    fn delete(&self, id: &str) -> Result<bool> {
        check_id(id)?;
        self.with_collection("secret delete", |c| {
            let items = c.search_items(self.attributes(id))?;
            for item in &items {
                item.delete()?;
            }
            Ok(!items.is_empty())
        })
    }
}
