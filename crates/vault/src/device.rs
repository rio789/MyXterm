//! VAULT-105. The OS account contains only the device key. The profile database
//! holds a separate index and independently authenticated credential records.
use crate::{CredentialStore, Error, Result, Secret, SecretStore, check_id, check_secret};
use chacha20poly1305::{AeadInOut, KeyInit, XChaCha20Poly1305};
use jettyterm_paths::{Layout, Probe, profile_db};
use rusqlite::{Connection, OptionalExtension};
use std::{collections::HashMap, path::PathBuf, sync::Mutex};

const MASTER: &str = "jettyterm.master.v1";
const CHECK: &str = "@check";
// v1 | random XChaCha nonce | detached Poly1305 tag | ciphertext
const VERSION: u8 = 1;
const OVERHEAD: usize = 1 + 24 + 16;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn label(id: &str) -> String {
    if id == MASTER {
        "JettyTerm Master Key".into()
    } else {
        format!("JettyTerm credential {id}")
    }
}

/// Portable sessions carry references only. Use the machine's installed profile
/// for the credential database, even when the executable runs from removable media.
pub fn open_device_store() -> Result<CredentialStore<Box<dyn SecretStore>>> {
    let path = device_path(Probe::system())?;
    let store = DeviceStore::new(path.clone(), crate::platform_store());
    CredentialStore::load_index(path, Box::new(store), profile_db::DEVICE_INDEX)
}

fn device_path(mut probe: Probe<'_>) -> Result<PathBuf> {
    probe.exe = None;
    let layout = Layout::resolve(&probe);
    let path = layout
        .config_dir()
        .ok_or_else(|| Error::Backend("no device profile directory".into()))?
        .join(if crate::service_name() == crate::DEV_SERVICE {
            "jettyterm-dev-credentials.sqlite3"
        } else {
            profile_db::FILE_NAME
        });
    Ok(path)
}

struct DeviceStore<S> {
    path: PathBuf,
    os: S,
    // The nonce doubles as an optimistic version. No key or plaintext is cached.
    seen: Mutex<HashMap<String, Option<Vec<u8>>>>,
}

fn sql(err: rusqlite::Error) -> Error {
    Error::Backend(format!("credential database: {err}"))
}
fn invalid() -> Error {
    Error::Backend("Cannot authenticate device credentials. Check the original JettyTerm master key and profile.".into())
}
fn random(buf: &mut [u8]) -> Result<()> {
    getrandom::fill(buf)
        .map_err(|_| Error::Backend("device credential randomness unavailable".into()))
}

fn seal(cipher: &XChaCha20Poly1305, aad: &[u8], secret: &Secret) -> Result<Vec<u8>> {
    let mut out = vec![0; OVERHEAD + secret.len()];
    out[0] = VERSION;
    let (nonce, rest) = out[1..].split_at_mut(24);
    random(nonce)?;
    let (tag, body) = rest.split_at_mut(16);
    body.copy_from_slice(secret.expose());
    let result = cipher.encrypt_inout_detached(
        (&*nonce).try_into().map_err(|_| invalid())?,
        aad,
        body.into(),
    );
    match result {
        Ok(t) => tag.copy_from_slice(&t),
        Err(_) => {
            zeroize::Zeroize::zeroize(body);
            return Err(invalid());
        }
    }
    Ok(out)
}

fn unseal(cipher: &XChaCha20Poly1305, aad: &[u8], blob: &[u8]) -> Result<Secret> {
    if !(OVERHEAD + 1..=OVERHEAD + Secret::MAX_LEN).contains(&blob.len()) || blob[0] != VERSION {
        return Err(invalid());
    }
    let (nonce, rest) = blob[1..].split_at(24);
    let (tag, body) = rest.split_at(16);
    let mut secret = Secret::from_slice(body);
    cipher
        .decrypt_inout_detached(
            nonce.try_into().map_err(|_| invalid())?,
            aad,
            secret.expose_mut().into(),
            tag.try_into().map_err(|_| invalid())?,
        )
        .map_err(|_| invalid())?;
    Ok(secret)
}

fn read(db: &Connection, id: &str) -> Result<Option<Vec<u8>>> {
    db.query_row(
        "SELECT substr(blob,1,?2) FROM device_secrets WHERE account=?1",
        rusqlite::params![id, (OVERHEAD + Secret::MAX_LEN + 1) as i64],
        |r| r.get(0),
    )
    .optional()
    .map_err(sql)
}
fn put(db: &Connection, id: &str, blob: &[u8]) -> Result<()> {
    db.execute(
        "INSERT INTO device_secrets(account,blob) VALUES(?1,?2)
         ON CONFLICT(account) DO UPDATE SET blob=excluded.blob",
        (id, blob),
    )
    .map_err(sql)?;
    Ok(())
}

enum Op<'a> {
    Read,
    Write(&'a Secret),
    Delete,
}
impl<S: SecretStore> DeviceStore<S> {
    fn new(path: PathBuf, os: S) -> Self {
        Self {
            path,
            os,
            seen: Mutex::default(),
        }
    }

    fn access(&self, id: &str, op: Op<'_>) -> Result<Option<Secret>> {
        check_id(id)?;
        let mut seen = self.seen.lock().map_err(|_| invalid())?;
        // Fetch outside SQLite's writer lock. Recheck absence under the lock
        // so concurrent first writers can never replace each other's key.
        let key = self.os.get(MASTER)?;
        let (value, version) = profile_db::credential_transaction(&self.path, |db| -> Result<_> {
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS device_secrets(
                    account TEXT PRIMARY KEY, blob BLOB NOT NULL
                 ) WITHOUT ROWID",
            )
            .map_err(sql)?;
            let check = read(db, CHECK)?;
            if check.is_none() {
                if db
                    .query_row("SELECT EXISTS(SELECT 1 FROM device_secrets)", [], |r| {
                        r.get::<_, bool>(0)
                    })
                    .map_err(sql)?
                {
                    return Err(invalid());
                }
                if !matches!(op, Op::Write(_)) {
                    return Ok((None, None));
                }
            }
            let key = match key {
                Some(k) => k,
                None => match self.os.get(MASTER)? {
                    Some(k) => k,
                    None if check.is_some() => return Err(invalid()),
                    None => {
                        let mut k = Secret::new(vec![0; 32]);
                        random(k.expose_mut())?;
                        self.os.set(MASTER, &k)?;
                        let saved = self.os.get(MASTER)?.ok_or_else(invalid)?;
                        if saved.expose() != k.expose() {
                            return Err(invalid());
                        }
                        k
                    }
                },
            };
            let cipher = XChaCha20Poly1305::new_from_slice(key.expose()).map_err(|_| invalid())?;
            let domain = format!("JettyTerm/v{VERSION}/{}/device", crate::service_name());
            let profile = match check {
                Some(blob) => unseal(&cipher, domain.as_bytes(), &blob)?,
                None => {
                    let mut profile = Secret::new(vec![0; 32]);
                    random(profile.expose_mut())?;
                    put(db, CHECK, &seal(&cipher, domain.as_bytes(), &profile)?)?;
                    profile
                }
            };
            let mut aad = domain.into_bytes();
            aad.extend_from_slice(profile.expose());
            aad.push(if id.starts_with("ssh.") {
                1
            } else if id.starts_with("trust.") {
                2
            } else {
                0
            });
            aad.extend_from_slice(id.as_bytes());
            let blob = read(db, id)?;
            let old = blob
                .as_deref()
                .map(|b| unseal(&cipher, &aad, b))
                .transpose()?;
            let version = blob.map(|b| b[1..25].to_vec());
            if matches!(op, Op::Read) {
                return Ok((old, version));
            }
            if seen.get(id).is_some_and(|expected| expected != &version) {
                return Err(Error::Invalid(
                    "Credential changed in another window. Reopen it before editing.".into(),
                ));
            }
            if let Op::Write(secret) = op {
                let blob = seal(&cipher, &aad, secret)?;
                put(db, id, &blob)?;
                Ok((None, Some(blob[1..25].to_vec())))
            } else {
                db.execute("DELETE FROM device_secrets WHERE account=?1", [id])
                    .map_err(sql)?;
                Ok((old, None))
            }
        })?;
        if matches!(op, Op::Read) {
            seen.entry(id.to_owned()).or_insert(version);
        } else {
            seen.insert(id.to_owned(), version);
        }
        Ok(value)
    }
}
impl<S: SecretStore> SecretStore for DeviceStore<S> {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        self.access(id, Op::Read)
    }
    fn set(&self, id: &str, value: &Secret) -> Result<()> {
        check_secret(value)?;
        self.access(id, Op::Write(value)).map(|_| ())
    }
    fn delete(&self, id: &str) -> Result<bool> {
        Ok(self.access(id, Op::Delete)?.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        MemoryStore,
        credentials::{Credential, Destination, Kind, SshKeyMaterial},
    };
    use std::path::Path;

    fn load<'a, S: SecretStore>(path: &Path, os: &'a S) -> CredentialStore<DeviceStore<&'a S>> {
        CredentialStore::load_index(
            path.into(),
            DeviceStore::new(path.into(), os),
            profile_db::DEVICE_INDEX,
        )
        .unwrap()
    }

    #[test]
    fn portable_sessions_leave_device_records_behind() {
        let media = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(media.path().join(jettyterm_paths::MARKER), b"").unwrap();
        let vars = |name: &str| (name == "HOME").then(|| home.path().as_os_str().to_owned());
        let probe = Probe {
            os: jettyterm_paths::Os::Linux,
            exe: Some(media.path().join("jettyterm")),
            var: &vars,
            package: None,
        };
        let layout = Layout::resolve(&probe);
        assert!(layout.is_portable());
        let db = device_path(probe).unwrap();
        assert!(db.starts_with(home.path()));
        let os = MemoryStore::new();
        let id = load(&db, &os)
            .add(
                Credential::new("label", Kind::Password),
                &Secret::from_slice(b"example"),
            )
            .unwrap();
        assert!(
            !layout
                .config_dir()
                .unwrap()
                .join(profile_db::FILE_NAME)
                .exists()
        );
        let other = MemoryStore::new();
        assert!(load(&db, &other).password_for_display(&id).is_err());
        assert!(other.is_empty());
    }

    #[test]
    fn clean_namespace_reentry_sharing_and_ssh() {
        let os = MemoryStore::new();
        exercise_device(&os);
        assert_eq!(os.len(), 1);
    }

    #[test]
    #[ignore = "uses a temporary OS credential in the development service"]
    fn real_device_store() {
        assert_eq!(crate::service_name(), crate::DEV_SERVICE);
        struct Isolated {
            os: Box<dyn SecretStore>,
            id: String,
        }
        impl SecretStore for Isolated {
            fn get(&self, id: &str) -> Result<Option<Secret>> {
                assert_eq!(id, MASTER);
                self.os.get(&self.id)
            }
            fn set(&self, id: &str, secret: &Secret) -> Result<()> {
                assert_eq!(id, MASTER);
                assert_eq!(secret.len(), 32);
                assert!(self.os.get(&self.id)?.is_none());
                self.os.set(&self.id, secret)
            }
            fn delete(&self, _: &str) -> Result<bool> {
                panic!("must retain the master key")
            }
        }
        impl Drop for Isolated {
            fn drop(&mut self) {
                let _ = self.os.delete(&self.id);
            }
        }
        let mut bytes = [0; 16];
        random(&mut bytes).unwrap();
        let id = format!("test.device.{:032x}", u128::from_le_bytes(bytes));
        let os = crate::platform_store();
        assert!(os.get(&id).unwrap().is_none());
        let isolated = Isolated { os, id };
        exercise_device(&isolated);
        assert!(isolated.os.delete(&isolated.id).unwrap());
        assert!(isolated.os.get(&isolated.id).unwrap().is_none());
    }

    fn exercise_device(os: &impl SecretStore) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(profile_db::FILE_NAME);
        profile_db::update::<std::io::Error>(&path, profile_db::CREDENTIALS_KEY, |_| {
            Ok(b"broken legacy index".to_vec())
        })
        .unwrap();
        let mut store = load(&path, os);
        assert!(store.list().is_empty());
        let marker = b"test-password-never-in-sqlite";
        let mut c = Credential::new("test", Kind::Password);
        c.hosts.push("test.example".into());
        for _ in 0..100 {
            store.add(c.clone(), &Secret::from_slice(marker)).unwrap();
        }
        let id = store.list()[0].id.clone();
        let other = store.list()[1].id.clone();
        let mut ssh = Credential::new("key", Kind::SshPrivateKey);
        ssh.hosts = c.hosts;
        let key_id = store
            .add_ssh_key(
                ssh,
                SshKeyMaterial {
                    key: Some(Secret::new(vec![42; Secret::MAX_LEN])),
                    passphrase: Some(Secret::from_slice(marker)),
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: format!("SHA256:{}", "a".repeat(43)),
                    provider: None,
                },
            )
            .unwrap();
        drop(store);
        let key = os.get(MASTER).unwrap().unwrap();
        assert_eq!(key.len(), 32);
        let mut reopened = load(&path, os);
        assert_eq!(reopened.list().len(), 101);
        assert!(reopened.release_for_host(&id, "wrong.example").is_err());
        let material = reopened
            .release_ssh_key(&key_id, &Destination::legacy("test.example"), "user")
            .unwrap();
        assert_eq!(material.key.unwrap().expose(), vec![42; Secret::MAX_LEN]);
        assert_eq!(material.passphrase.unwrap().expose(), marker);
        let db = Connection::open(&path).unwrap();
        let snapshot = dir.path().join("snapshot.sqlite3");
        profile_db::copy_database(&path, &snapshot).unwrap();
        let copy = Connection::open(&snapshot).unwrap();
        for table in [profile_db::DEVICE_INDEX, "device_secrets"] {
            assert!(!copy.table_exists(None, table).unwrap());
        }
        let unchanged = read(&db, &other).unwrap();
        reopened
            .rotate(&id, &Secret::from_slice(b"rotated"))
            .unwrap();
        profile_db::restore_snapshot(&snapshot, &path).unwrap();
        assert_eq!(unchanged, read(&db, &other).unwrap());
        assert_eq!(
            load(&path, os).password_for_display(&id).unwrap().expose(),
            b"rotated"
        );
        assert!(reopened.delete(&key_id).unwrap());
        assert_eq!(
            profile_db::read(&path, profile_db::CREDENTIALS_KEY)
                .unwrap()
                .unwrap(),
            b"broken legacy index"
        );
        for file in std::fs::read_dir(dir.path()).unwrap() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            for needle in [marker.as_slice(), key.expose(), b"test.example", &[42; 32]] {
                assert!(!bytes.windows(needle.len()).any(|w| w == needle));
            }
        }
    }

    #[test]
    fn corrupt_swapped_missing_and_wrong_key_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(profile_db::FILE_NAME);
        let os = MemoryStore::new();
        let store = DeviceStore::new(path.clone(), &os);
        let value = Secret::from_slice(b"example");
        store.set("a", &value).unwrap();
        store.set("b", &value).unwrap();
        let db = Connection::open(&path).unwrap();
        let mut blob = read(&db, "a").unwrap().unwrap();
        put(&db, "b", &blob).unwrap();
        assert!(store.get("b").is_err());
        assert!(store.get("a").is_ok());
        for offset in [0, 1, 25, 41] {
            blob[offset] ^= 1;
            put(&db, "a", &blob).unwrap();
            assert!(store.get("a").is_err());
            assert!(store.set("a", &value).is_err());
            blob[offset] ^= 1;
        }
        put(&db, "a", &blob).unwrap();
        os.delete(MASTER).unwrap();
        assert!(store.get("a").is_err());
        assert!(store.set("c", &value).is_err());
        assert!(os.is_empty());
        os.set(MASTER, &Secret::new(vec![1; 32])).unwrap();
        assert!(store.get("a").is_err());
        assert!(store.set("c", &value).is_err());
    }

    #[test]
    fn listing_never_reads_the_key_and_denied_access_cannot_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(profile_db::FILE_NAME);
        let os = MemoryStore::new();
        let id = load(&path, &os)
            .add(
                Credential::new("label", Kind::Password),
                &Secret::from_slice(b"example"),
            )
            .unwrap();
        let backend = DeviceStore::new(path.clone(), crate::Unsupported);
        let mut locked =
            CredentialStore::load_index(path.clone(), backend, profile_db::DEVICE_INDEX).unwrap();
        assert_eq!(locked.list().len(), 1);
        assert!(locked.password_for_display(&id).is_err());
        assert!(locked.rotate(&id, &Secret::from_slice(b"replace")).is_err());
        assert_eq!(
            load(&path, &os).password_for_display(&id).unwrap().expose(),
            b"example"
        );
    }

    #[test]
    fn concurrent_first_writers_and_stale_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(profile_db::FILE_NAME);
        let os = MemoryStore::new();
        std::thread::scope(|scope| {
            for id in ["a", "b"] {
                scope.spawn(|| {
                    DeviceStore::new(path.clone(), &os)
                        .set(id, &Secret::from_slice(id.as_bytes()))
                        .unwrap()
                });
            }
        });
        let first = DeviceStore::new(path.clone(), &os);
        let second = DeviceStore::new(path, &os);
        for id in ["a", "b"] {
            assert_eq!(first.get(id).unwrap().unwrap().expose(), id.as_bytes());
            second.get(id).unwrap();
        }
        first.set("a", &Secret::from_slice(b"updated")).unwrap();
        assert!(second.set("a", &Secret::from_slice(b"stale")).is_err());
        assert_eq!(first.get("a").unwrap().unwrap().expose(), b"updated");
    }
}
