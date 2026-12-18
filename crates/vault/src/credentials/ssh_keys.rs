//! Only a bounded manifest is stored in the scoped record. The key and optional
//! passphrase have separate authenticated records, never addressable as credential ids.
use super::*;

#[derive(Debug)]
pub struct SshKeyMaterial {
    pub key: Option<Secret>,
    pub passphrase: Option<Secret>,
    pub fingerprint: String,
    pub algorithm: String,
    pub provider: Option<ProviderKind>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    // Mandatory: never infer consent policy from the editable index.
    pub(super) require_presence: bool,
    pub(super) provider: Option<ProviderKind>,
    algorithm: String,
    fingerprint: String,
    bytes: usize,
    passphrase: bool,
}

impl Manifest {
    fn validate(&self, hosts: &[String]) -> Result<()> {
        if !text_ok(&self.algorithm, 80)
            || !text_ok(&self.fingerprint, 128)
            || !self.fingerprint.starts_with("SHA256:")
            || self.fingerprint.len() <= 7
            || self.bytes > Secret::MAX_LEN
            || self.provider.is_some() != (self.bytes == 0)
            || self.provider.is_some() && (self.passphrase || hosts.is_empty())
        {
            return Err(Error::Invalid(
                "invalid SSH key metadata or agent scope".into(),
            ));
        }
        Ok(())
    }

    fn parts(&self, id: &str, part_size: usize) -> impl Iterator<Item = String> {
        (0..self.bytes.div_ceil(part_size)).map(move |i| format!("ssh.{id}.{i}"))
    }
}

pub(super) fn metadata(rec: &Record) -> Result<Manifest> {
    let m: Manifest = serde_json::from_slice(rec.secret.expose())
        .map_err(|_| Error::Invalid("invalid SSH key manifest".into()))?;
    m.validate(&rec.hosts)?;
    Ok(m)
}

impl Kind {
    pub(super) fn reject_ssh(self) -> Result<()> {
        if self == Kind::SshPrivateKey {
            return Err(Error::Invalid("use the dedicated SSH key operation".into()));
        }
        Ok(())
    }
}

const PREFIX: &str = "sshkey-";

/// Route even a missing SSH credential to the dedicated, fail-closed path.
pub fn is_ssh_key_id(id: &str) -> bool {
    id.starts_with(PREFIX)
}

impl<S: SecretStore> CredentialStore<S> {
    // The OS blob limit applies only to direct keyring backends.
    fn part_size(&self) -> usize {
        if self.index_key == profile_db::DEVICE_INDEX {
            Secret::MAX_LEN
        } else {
            MAX_RECORD
        }
    }

    /// Import a key inspected by the SSH layer or bind an agent fingerprint.
    pub fn add_ssh_key(
        &mut self,
        mut credential: Credential,
        material: SshKeyMaterial,
    ) -> Result<String> {
        if credential.kind != Kind::SshPrivateKey
            || material.key.as_ref().is_some_and(Secret::is_empty)
        {
            return Err(Error::Invalid("expected an SSH key credential".into()));
        }
        if let Some(pass) = &material.passphrase {
            check_credential_secret(pass)?;
        }
        let m = Manifest {
            require_presence: credential.require_presence,
            provider: material.provider,
            algorithm: material.algorithm,
            fingerprint: material.fingerprint,
            bytes: material.key.as_ref().map_or(0, Secret::len),
            passphrase: material.passphrase.is_some(),
        };
        m.validate(&credential.hosts)?;
        self.generation += 1;
        if self.index.len() >= MAX_CREDENTIALS {
            return Err(Error::Invalid("too many credentials".into()));
        }
        let id = format!("{PREFIX}{}", new_id()?);
        credential.id = id.clone();
        credential.validate()?;
        let mut entry = credential.index_entry();
        entry.provider = m.provider;
        let rec = Record {
            require_presence: credential.require_presence,
            kind: credential.kind,
            username: credential.username,
            hosts: credential.hosts,
            source: None,
            allow_unencrypted: false,
            secret: Secret::new(
                serde_json::to_vec(&m)
                    .map_err(|_| Error::Invalid("invalid SSH metadata".into()))?,
            ),
        };
        check_credential_secret(&rec.secret)?;
        let blob = rec.encode_checked()?;
        if self.get(&id).is_some() || self.secrets.get(&id)?.is_some() {
            return Err(Error::Invalid("duplicate SSH key id".into()));
        }
        let mut written = Vec::new();
        let result = (|| {
            let mut write = |account: String, value: &Secret| -> Result<()> {
                self.secrets.set(&account, value)?;
                written.push(account);
                Ok(())
            };
            if let Some(key) = material.key {
                for (account, chunk) in m
                    .parts(&id, self.part_size())
                    .zip(key.expose().chunks(self.part_size()))
                {
                    write(account, &Secret::from_slice(chunk))?;
                }
            }
            if let Some(pass) = material.passphrase {
                write(format!("ssh.{id}.pass"), &pass)?;
            }
            write(id.clone(), &blob)?;
            self.index.push(entry);
            if let Err(err) = self.save() {
                self.index.pop();
                self.adopt_disk();
                return Err(err);
            }
            Ok(())
        })();
        if let Err(err) = result {
            for item in written.iter().rev() {
                let _ = self.secrets.delete(item);
            }
            return Err(err);
        }
        Ok(id)
    }

    /// Check the authoritative host scope before accessing any private bytes.
    /// The broker handles explicit presence confirmation before calling this method.
    pub fn release_ssh_key(
        &self,
        id: &str,
        to: &Destination<'_>,
        user: &str,
    ) -> Result<SshKeyMaterial> {
        if self.is_rejected(id) {
            return Err(Error::Rejected(id.into()));
        }
        let (_, rec) = self.record(id)?;
        if rec.kind != Kind::SshPrivateKey || !is_ssh_key_id(id) {
            return Err(Error::Invalid("not an available SSH key".into()));
        }
        if rec
            .username
            .as_deref()
            .is_some_and(|expected| expected != user)
        {
            return Err(Error::Invalid("SSH credential username mismatch".into()));
        }
        let host = to.host;
        if host.trim().is_empty() || host.contains('*') {
            return Err(Error::HostNotAllowed {
                id: id.into(),
                host: host.into(),
            });
        }
        Self::check_destination(id, &rec, to)?;
        let m = metadata(&rec)?;
        let read = |account: &str| {
            self.secrets
                .get(account)?
                .ok_or_else(|| Error::MissingSecret(id.into()))
        };
        let mut key = Zeroizing::new(Vec::with_capacity(m.bytes));
        for account in m.parts(id, self.part_size()) {
            let chunk = read(&account)?;
            if chunk.len() != self.part_size().min(m.bytes - key.len()) {
                return Err(Error::Inconsistent(id.into()));
            }
            key.extend_from_slice(chunk.expose());
        }
        let passphrase = if m.passphrase {
            let pass = read(&format!("ssh.{id}.pass"))?;
            check_credential_secret(&pass)?;
            Some(pass)
        } else {
            None
        };
        Ok(SshKeyMaterial {
            key: (m.bytes != 0).then(|| Secret::new(std::mem::take(&mut *key))),
            passphrase,
            fingerprint: m.fingerprint,
            algorithm: m.algorithm,
            provider: m.provider,
        })
    }

    pub(super) fn delete_items(&self, entry: &IndexEntry) -> Result<()> {
        let id = &entry.id;
        if is_ssh_key_id(id)
            && let Some(blob) = self.secrets.get(id)?
        {
            let rec = Record::decode(id, &blob)?;
            if rec.kind != Kind::SshPrivateKey {
                return Err(Error::Inconsistent(id.clone()));
            }
            let m = metadata(&rec)?;
            for account in m.parts(id, self.part_size()) {
                self.secrets.delete(&account)?;
            }
            if m.passphrase {
                self.secrets.delete(&format!("ssh.{id}.pass"))?;
            }
        }
        self.secrets.delete(id)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStore;

    fn credential() -> Credential {
        let mut c = Credential::new("example", Kind::SshPrivateKey);
        c.hosts.push("*.example".into());
        c
    }

    fn local(bytes: usize) -> SshKeyMaterial {
        SshKeyMaterial {
            key: Some(Secret::new(vec![42; bytes])),
            passphrase: Some(Secret::from_slice(b"synthetic-secret")),
            algorithm: "ssh-ed25519".into(),
            fingerprint: format!("SHA256:{}", "a".repeat(43)),
            provider: None,
        }
    }

    #[test]
    fn real_platform_store_chunked_ssh_key() {
        if std::env::var_os("MYXTERM_TEST_KEYCHAIN").as_deref() != Some(std::ffi::OsStr::new("1")) {
            return;
        }
        assert_eq!(crate::service_name(), crate::DEV_SERVICE);
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(profile_db::FILE_NAME);
        let mut store = CredentialStore::load(&db, crate::platform_store()).unwrap();
        let bytes = MAX_RECORD * 2 + 1;
        let id = store.add_ssh_key(credential(), local(bytes)).unwrap();

        struct Cleanup<'a> {
            db: &'a Path,
            id: &'a str,
        }
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                if let Ok(mut store) = CredentialStore::load(self.db, crate::platform_store()) {
                    let _ = store.delete(self.id);
                }
            }
        }
        let _cleanup = Cleanup { db: &db, id: &id };
        let mut reopened = CredentialStore::load(&db, crate::platform_store()).unwrap();
        let material = reopened
            .release_ssh_key(&id, &Destination::legacy("a.example"), "user")
            .unwrap();
        assert_eq!(material.key.unwrap().expose(), vec![42; bytes]);
        assert_eq!(material.passphrase.unwrap().expose(), b"synthetic-secret");
        assert!(reopened.delete(&id).unwrap());
        assert!(store.secrets.get(&id).unwrap().is_none());
        assert!(
            store
                .secrets
                .get(&format!("ssh.{id}.pass"))
                .unwrap()
                .is_none()
        );
        for index in 0..bytes.div_ceil(MAX_RECORD) {
            assert!(
                store
                    .secrets
                    .get(&format!("ssh.{id}.{index}"))
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn scoped_chunked_key_has_no_password_path() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(profile_db::FILE_NAME);
        let os = MemoryStore::new();
        let mut s = CredentialStore::load(&db, &os).unwrap();
        let id = s.add_ssh_key(credential(), local(Secret::MAX_LEN)).unwrap();
        assert_eq!(os.len(), Secret::MAX_LEN.div_ceil(MAX_RECORD) + 2);
        assert_eq!(s.list().len(), 1);
        let index =
            String::from_utf8(profile_db::read(&db, CREDENTIALS_KEY).unwrap().unwrap()).unwrap();
        for needle in ["***", "synthetic-secret", "SHA256:", "*.example"] {
            assert!(!index.contains(needle));
        }
        assert!(matches!(
            s.release_ssh_key(&id, &Destination::legacy("elsewhere"), "user"),
            Err(Error::HostNotAllowed { .. })
        ));
        assert!(s.release_for_host(&id, "a.example").is_err());
        assert!(s.secret(&id).is_err());
        let pass = Secret::from_slice(b"x");
        assert!(s.rotate(&id, &pass).is_err());
        assert!(s.add(credential(), &pass).is_err());
        assert!(s.update(&id, Credential::new("x", Kind::Password)).is_err());
        s.rename(&id, "renamed").unwrap();
        let mut disk = CredentialStore::load(&db, &os).unwrap();
        let material = disk
            .release_ssh_key(&id, &Destination::legacy("B.example"), "user")
            .unwrap();
        assert!(material.key.unwrap().expose() == vec![42; Secret::MAX_LEN]);
        assert!(material.passphrase.unwrap().expose() == b"synthetic-secret");
        disk.index[0].kind = Kind::Password;
        assert!(disk.release_for_host(&id, "a.example").is_err());
        disk.index[0].kind = Kind::SshPrivateKey;
        disk.index[0].require_presence = true;
        assert!(matches!(
            disk.release_ssh_key(&id, &Destination::legacy("a.example"), "user"),
            Err(Error::Inconsistent(_))
        ));
        os.delete(&format!("ssh.{id}.1")).unwrap();
        assert!(
            s.release_ssh_key(&id, &Destination::legacy("a.example"), "user")
                .is_err()
        );
        assert!(s.delete(&id).unwrap());
        assert!(os.is_empty());
    }

    #[test]
    fn agent_requires_scope_and_no_secret() {
        let dir = tempfile::tempdir().unwrap();
        let mut s =
            CredentialStore::load(dir.path().join(profile_db::FILE_NAME), MemoryStore::new())
                .unwrap();

        assert!(
            s.add_ssh_key(credential(), local(Secret::MAX_LEN + 1))
                .is_err()
        );
        for provider in ProviderKind::ALL {
            let make = || SshKeyMaterial {
                provider: Some(provider),
                key: None,
                passphrase: None,
                ..local(1)
            };
            assert!(
                s.add_ssh_key(Credential::new("x", Kind::SshPrivateKey), make())
                    .is_err()
            );
            assert!(
                s.add_ssh_key(
                    credential(),
                    SshKeyMaterial {
                        provider: Some(provider),
                        ..local(10)
                    }
                )
                .is_err()
            );
            let id = s.add_ssh_key(credential(), make()).unwrap();
            let m = s
                .release_ssh_key(&id, &Destination::legacy("a.example"), "user")
                .unwrap();
            assert_eq!(m.provider, Some(provider));
            assert!(m.key.is_none() && m.passphrase.is_none());
            assert!(
                s.release_ssh_key(&id, &Destination::legacy("bad"), "user")
                    .is_err()
            );
        }
        assert_eq!(s.secrets.len(), 3);
        let ids: Vec<_> = s.list().iter().map(|e| e.id.clone()).collect();
        for id in ids {
            assert!(s.delete(&id).unwrap());
        }
        assert!(s.secrets.is_empty());
    }

    #[test]
    fn index_cannot_disable_presence_for_local_or_agent_keys() {
        for provider in [None, Some(ProviderKind::OnePassword)] {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join(profile_db::FILE_NAME);
            let os = MemoryStore::new();
            let mut s = CredentialStore::load(&db, &os).unwrap();
            let mut c = credential();
            c.require_presence = true;
            let mut material = local(10);
            if provider.is_some() {
                material.provider = provider;
                material.key = None;
                material.passphrase = None;
            }
            let id = s.add_ssh_key(c, material).unwrap();
            assert!(s.details(&id).unwrap().require_presence);
            s.index[0].require_presence = false;
            s.save().unwrap();
            let disk = CredentialStore::load(&db, &os).unwrap();
            assert!(!disk.get(&id).unwrap().require_presence);
            assert!(matches!(disk.details(&id), Err(Error::Inconsistent(_))));
            assert!(matches!(
                disk.release_ssh_key(&id, &Destination::legacy("a.example"), "user"),
                Err(Error::Inconsistent(_))
            ));
        }
    }

    #[test]
    fn destination_and_username_apply_before_key_release() {
        let dir = tempfile::tempdir().unwrap();
        let mut s =
            CredentialStore::load(dir.path().join(profile_db::FILE_NAME), MemoryStore::new())
                .unwrap();
        let mut c = credential();
        c.require_presence = true;
        c.username = Some("user".into());
        c.hosts.push("jump.example".into());
        let id = s.add_ssh_key(c, local(10)).unwrap();
        assert!(crate::is_ssh_key_id(&id) && id.starts_with("sshkey-"));
        assert!(s.get(&id).unwrap().require_presence);
        let mut to = Destination {
            prod: true,
            ..Destination::legacy("a.example")
        };
        assert!(s.release_ssh_key(&id, &to, "other").is_err());
        assert!(s.release_ssh_key(&id, &to, "user").is_ok());
        to.exact_scope = true;
        assert!(matches!(
            s.release_ssh_key(&id, &to, "user"),
            Err(Error::ScopeNotExact { .. })
        ));
        to.host = "jump.example";
        assert!(s.release_ssh_key(&id, &to, "user").is_ok());
        to.encrypted = false;
        assert!(matches!(
            s.release_ssh_key(&id, &to, "user"),
            Err(Error::Unencrypted { .. })
        ));
        let any = s
            .add_ssh_key(Credential::new("any", Kind::SshPrivateKey), local(10))
            .unwrap();
        to.encrypted = true;
        to.exact_scope = false;
        assert!(matches!(
            s.release_ssh_key(&any, &to, "user"),
            Err(Error::AnyHostToProd(_))
        ));
        s.delete(&id).unwrap();
        assert!(crate::is_ssh_key_id(&id) && s.release_ssh_key(&id, &to, "user").is_err());
    }

    #[test]
    fn partial_write_rolls_back() {
        struct FailManifest(MemoryStore);
        impl SecretStore for FailManifest {
            fn get(&self, id: &str) -> Result<Option<Secret>> {
                self.0.get(id)
            }
            fn set(&self, id: &str, value: &Secret) -> Result<()> {
                assert!(value.len() <= MAX_RECORD);
                if is_ssh_key_id(id) {
                    return Err(Error::Unsupported);
                }
                self.0.set(id, value)
            }
            fn delete(&self, id: &str) -> Result<bool> {
                self.0.delete(id)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut s = CredentialStore::load(
            dir.path().join(profile_db::FILE_NAME),
            FailManifest(MemoryStore::new()),
        )
        .unwrap();
        assert!(matches!(
            s.add_ssh_key(credential(), local(4000)),
            Err(Error::Unsupported)
        ));
        assert!(s.list().is_empty() && s.secrets.0.is_empty());
    }
}
