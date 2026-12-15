//! SQLite persistence shared by the stores in a local profile.

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::io;
use std::path::Path;
use std::time::Duration;

pub const FILE_NAME: &str = "jettyterm.sqlite3";
pub const CREDENTIALS_KEY: &str = "credentials";
pub const RDP_SECURITY_KEY: &str = "rdp_security";
pub const UPDATE_STATE_KEY: &str = "update_state";

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn connect(path: &Path, access: OpenFlags) -> io::Result<Connection> {
    // macOS exposes temp directories under /var, which is itself a symlink.
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "Missing profile database name")
    })?;
    let path = parent(path).canonicalize()?.join(name);
    let flags = access | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(path, flags).map_err(io::Error::other)?;
    db.busy_timeout(Duration::from_secs(2))
        .map_err(io::Error::other)?;
    Ok(db)
}

fn database_exists(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular profile database file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn open_writable(path: &Path) -> io::Result<Connection> {
    crate::store::ensure_private_dir(parent(path))?;
    if !database_exists(path)? {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                database_exists(path)?;
            }
            Err(error) => return Err(error),
        }
    }
    let db = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.pragma_update(None, "synchronous", "FULL")
        .map_err(io::Error::other)?;
    Ok(db)
}

fn schema_version(db: &Connection) -> io::Result<i32> {
    let version = db
        .pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))
        .map_err(io::Error::other)?;
    match version {
        0 | 1 => Ok(version),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported profile database schema version",
        )),
    }
}

fn value(db: &Connection, key: &str) -> io::Result<Option<Vec<u8>>> {
    db.query_row(
        "SELECT payload FROM profile_store WHERE name = ?1",
        [key],
        |row| row.get(0),
    )
    .optional()
    .map_err(io::Error::other)
}

/// Reads existing profile data without creating the database.
pub fn read(path: &Path, key: &str) -> io::Result<Option<Vec<u8>>> {
    if !database_exists(path)? {
        return Ok(None);
    }
    let db = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = db.unchecked_transaction().map_err(io::Error::other)?;
    if schema_version(&tx)? == 0 {
        return Ok(None);
    }
    value(&tx, key)
}

/// Reads, merges and commits one store under the same SQLite write transaction.
pub fn update<E: From<io::Error>>(
    path: &Path,
    key: &str,
    edit: impl FnOnce(Option<&[u8]>) -> Result<Vec<u8>, E>,
) -> Result<(), E> {
    let mut db = open_writable(path)?;
    let tx = begin_write(&mut db)?;
    let current = value(&tx, key)?;
    let data = edit(current.as_deref())?;
    tx.execute(
        "INSERT INTO profile_store (name, payload) VALUES (?1, ?2)
         ON CONFLICT(name) DO UPDATE SET payload = excluded.payload",
        params![key, data],
    )
    .map_err(io::Error::other)?;
    tx.commit().map_err(io::Error::other)?;
    Ok(())
}

fn begin_write(db: &mut Connection) -> io::Result<rusqlite::Transaction<'_>> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    if schema_version(&tx)? == 0 {
        tx.execute_batch(
            "CREATE TABLE profile_store (name TEXT PRIMARY KEY, payload BLOB NOT NULL) WITHOUT ROWID;
             PRAGMA user_version = 1;",
        )
        .map_err(io::Error::other)?;
    }
    Ok(tx)
}

/// Copies a consistent SQLite image, including committed writes in SQLite's journal.
pub fn copy_database(source: &Path, destination: &Path) -> io::Result<()> {
    let source = connect(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut destination = open_writable(destination)?;
    let backup =
        rusqlite::backup::Backup::new(&source, &mut destination).map_err(io::Error::other)?;
    match backup.step(-1).map_err(io::Error::other)? {
        rusqlite::backup::StepResult::Done => Ok(()),
        _ => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Profile database is busy",
        )),
    }
}

/// Restores profile data while keeping the live credential index, RDP trust decisions and update state.
/// The index follows the keychain, and rollback must keep the current TLS consent and update replay watermark.
pub fn restore_snapshot(source: &Path, destination: &Path) -> io::Result<()> {
    let source = connect(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let snapshot = source.unchecked_transaction().map_err(io::Error::other)?;
    let version = schema_version(&snapshot)?;
    let mut db = open_writable(destination)?;
    let tx = begin_write(&mut db)?;
    let live_keys = [CREDENTIALS_KEY, RDP_SECURITY_KEY, UPDATE_STATE_KEY];
    tx.execute(
        "DELETE FROM profile_store WHERE name NOT IN (?1, ?2, ?3)",
        live_keys,
    )
    .map_err(io::Error::other)?;
    if version != 0 {
        let mut select = snapshot
            .prepare("SELECT name, payload FROM profile_store WHERE name NOT IN (?1, ?2, ?3)")
            .map_err(io::Error::other)?;
        let records = select
            .query_map(live_keys, |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .map_err(io::Error::other)?;
        let mut insert = tx
            .prepare("INSERT INTO profile_store (name, payload) VALUES (?1, ?2)")
            .map_err(io::Error::other)?;
        for record in records {
            let (key, data) = record.map_err(io::Error::other)?;
            insert
                .execute(params![key, data])
                .map_err(io::Error::other)?;
        }
    }
    tx.commit().map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_update_keeps_all_existing_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert_eq!(read(&path, "settings").unwrap(), None);
        assert!(!path.exists());
        update::<io::Error>(&path, "settings", |_| Ok(b"settings".to_vec())).unwrap();
        update::<io::Error>(&path, "sessions", |_| Ok(b"sessions".to_vec())).unwrap();
        let result = update::<io::Error>(&path, "settings", |current| {
            assert_eq!(current, Some(b"settings".as_slice()));
            Err(io::Error::other("refused edit"))
        });
        assert!(result.is_err());
        assert_eq!(read(&path, "settings").unwrap().unwrap(), b"settings");
        assert_eq!(read(&path, "sessions").unwrap().unwrap(), b"sessions");
    }

    #[test]
    fn a_corrupt_database_cannot_be_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(&path, b"invalid SQLite database").unwrap();
        assert!(read(&path, "sessions").is_err());
        assert!(update::<io::Error>(&path, "sessions", |_| Ok(Vec::new())).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"invalid SQLite database");
    }
}
