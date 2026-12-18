//! SQLite persistence shared by the stores in a local profile.

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::io;
use std::path::Path;
use std::time::Duration;

pub const FILE_NAME: &str = "jettyterm.sqlite3";
pub const DEVICE_INDEX: &str = "device_credential_index";
pub const CREDENTIALS_KEY: &str = "credentials";
pub const RDP_SECURITY_KEY: &str = "rdp_security";
pub const SESSIONS_KEY: &str = "sessions";
pub const SETTINGS_KEY: &str = "settings";
pub const UPDATE_STATE_KEY: &str = "update_state";
pub const WINDOW_GEOMETRY_KEY: &str = "window_geometry";
pub const ENVIRONMENTS_KEY: &str = "environments";
pub const TUNNELS_KEY: &str = "tunnels";

const STORES: &[(&str, &str)] = &[
    (CREDENTIALS_KEY, "credentials"),
    (RDP_SECURITY_KEY, "rdp_security"),
    (SESSIONS_KEY, "sessions"),
    (SETTINGS_KEY, "settings"),
    (UPDATE_STATE_KEY, "update_state"),
    (WINDOW_GEOMETRY_KEY, "window_geometry"),
    (TUNNELS_KEY, "tunnels"),
    (ENVIRONMENTS_KEY, "environments"),
];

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
        0..=3 => Ok(version),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported profile database schema version",
        )),
    }
}

fn table(key: &str) -> io::Result<&'static str> {
    if key == DEVICE_INDEX {
        return Ok(DEVICE_INDEX);
    }
    STORES
        .iter()
        .find_map(|(store_key, table)| (*store_key == key).then_some(*table))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Unknown profile store: {key}"),
            )
        })
}

fn create_store_tables(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS credentials (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS rdp_security (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS sessions (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS settings (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS update_state (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS window_geometry (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS tunnels (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL);",
    )
    .map_err(io::Error::other)
}

fn create_field_view(db: &Connection, table_name: &str) -> io::Result<()> {
    db.execute_batch(&format!(
            "CREATE VIEW IF NOT EXISTS {table_name}_fields AS
             SELECT source.id, field.fullkey AS field, field.type AS value_type, field.atom AS value
             FROM {table_name} AS source,
                  json_tree(CASE WHEN json_valid(source.payload) THEN source.payload ELSE 'null' END) AS field
             WHERE source.id = 1 AND field.type NOT IN ('array', 'object') AND json_valid(source.payload);"
        ))
        .map_err(io::Error::other)
}

// Additive v3 extension. Existing profiles do not have a labels table.
fn create_environments(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS environments (
        id INTEGER PRIMARY KEY CHECK(id=1), payload TEXT NOT NULL
    );
    CREATE VIEW IF NOT EXISTS environment_records AS
    SELECT item.key AS position, json_extract(item.value, '$.name') AS name,
           json_extract(item.value, '$.colour') AS colour,
           json_extract(item.value, '$.production_like') AS production_like
    FROM environments, json_each(CASE WHEN json_valid(payload) THEN payload END, '$.label') AS item
    WHERE item.type='object';",
    )
    .map_err(io::Error::other)?;
    create_field_view(db, ENVIRONMENTS_KEY)
}

fn create_field_views(db: &Connection) -> io::Result<()> {
    for (_, table_name) in STORES {
        if *table_name == ENVIRONMENTS_KEY {
            create_environments(db)?;
        } else {
            create_field_view(db, table_name)?;
        }
    }
    db.execute_batch(include_str!("profile_views.sql"))
        .map_err(io::Error::other)
}

fn value(db: &Connection, version: i32, key: &str) -> io::Result<Option<Vec<u8>>> {
    let table = table(key)?;
    if key == ENVIRONMENTS_KEY
        && (version < 3
            || !db
                .table_exists(None, ENVIRONMENTS_KEY)
                .map_err(io::Error::other)?)
    {
        return Ok(None);
    }
    if key == DEVICE_INDEX
        && (version != 3
            || !db
                .table_exists(None, DEVICE_INDEX)
                .map_err(io::Error::other)?)
    {
        return Ok(None);
    }
    let sql = match version {
        1 => "SELECT payload FROM profile_store WHERE name = ?1",
        2 => return value_v2(db, table),
        3 => return value_v3(db, table),
        _ => return Ok(None),
    };
    db.query_row(sql, [key], |row| row.get(0))
        .optional()
        .map_err(io::Error::other)
}

fn value_v2(db: &Connection, table: &str) -> io::Result<Option<Vec<u8>>> {
    db.query_row(
        &format!("SELECT payload FROM {table} WHERE id = 1"),
        [],
        |row| row.get(0),
    )
    .optional()
    .map_err(io::Error::other)
}

fn value_v3(db: &Connection, table: &str) -> io::Result<Option<Vec<u8>>> {
    db.query_row(
        &format!("SELECT payload FROM {table} WHERE id = 1"),
        [],
        |row| row.get::<_, String>(0).map(String::into_bytes),
    )
    .optional()
    .map_err(io::Error::other)
}

fn write_v3(db: &Connection, table: &str, data: &[u8]) -> io::Result<()> {
    let text = std::str::from_utf8(data).map_err(io::Error::other)?;
    db.execute(
        &format!(
            "INSERT INTO {table} (id, payload) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET payload = excluded.payload"
        ),
        [text],
    )
    .map_err(io::Error::other)?;
    Ok(())
}

fn migrate_v1(tx: &rusqlite::Transaction<'_>) -> io::Result<()> {
    create_store_tables(tx)?;
    create_environments(tx)?;
    let records = legacy_records(tx)?;
    for (key, data) in records {
        write_v3(tx, table(&key)?, &data)?;
    }
    tx.execute_batch("DROP TABLE profile_store; PRAGMA user_version = 3;")
        .map_err(io::Error::other)
        .and_then(|()| create_field_views(tx))
}

fn migrate_v2(tx: &rusqlite::Transaction<'_>) -> io::Result<()> {
    for (_, table_name) in STORES {
        if *table_name == ENVIRONMENTS_KEY {
            continue;
        }
        tx.execute_batch(&format!(
            "ALTER TABLE {table_name} RENAME TO {table_name}_blob;
             CREATE TABLE {table_name} (id INTEGER PRIMARY KEY CHECK (id = 1), payload TEXT NOT NULL);"
        ))
        .map_err(io::Error::other)?;
        let records = {
            let mut select = tx
                .prepare(&format!("SELECT id, payload FROM {table_name}_blob"))
                .map_err(io::Error::other)?;
            select
                .query_map([], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
                })
                .map_err(io::Error::other)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(io::Error::other)?
        };
        for (id, data) in records {
            let text = std::str::from_utf8(&data).map_err(io::Error::other)?;
            tx.execute(
                &format!("INSERT INTO {table_name} (id, payload) VALUES (?1, ?2)"),
                rusqlite::params![id, text],
            )
            .map_err(io::Error::other)?;
        }
        tx.execute_batch(&format!("DROP TABLE {table_name}_blob;"))
            .map_err(io::Error::other)?;
    }
    tx.pragma_update(None, "user_version", 3)
        .map_err(io::Error::other)?;
    create_field_views(tx)
}

fn legacy_records(db: &Connection) -> io::Result<Vec<(String, Vec<u8>)>> {
    let mut select = db
        .prepare("SELECT name, payload FROM profile_store")
        .map_err(io::Error::other)?;
    select
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .map_err(io::Error::other)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(io::Error::other)
}

/// Reads existing profile data without creating the database.
pub fn read(path: &Path, key: &str) -> io::Result<Option<Vec<u8>>> {
    if !database_exists(path)? {
        return Ok(None);
    }
    let db = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = db.unchecked_transaction().map_err(io::Error::other)?;
    let version = schema_version(&tx)?;
    if version == 0 {
        return Ok(None);
    }
    if version == 1 || version == 2 {
        drop(tx);
        drop(db);

        // Upgrade old profiles during startup reads when the profile is writable.
        // Keep read-only profiles usable if the migration cannot run.
        let migration = (|| {
            let mut db = open_writable(path)?;
            let tx = begin_write(&mut db)?;
            tx.commit().map_err(io::Error::other)
        })();
        if migration.is_ok() {
            return read(path, key);
        }

        let db = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let tx = db.unchecked_transaction().map_err(io::Error::other)?;
        return value(&tx, schema_version(&tx)?, key);
    }
    value(&tx, version, key)
}

/// Reads, merges and commits one store under the same SQLite write transaction.
pub fn update<E: From<io::Error>>(
    path: &Path,
    key: &str,
    edit: impl FnOnce(Option<&[u8]>) -> Result<Vec<u8>, E>,
) -> Result<(), E> {
    let table = table(key)?;
    let mut db = open_writable(path)?;
    let tx = begin_write(&mut db)?;
    let current = value(&tx, 3, key)?;
    let data = edit(current.as_deref())?;
    if key == DEVICE_INDEX {
        tx.execute_batch("CREATE TABLE IF NOT EXISTS device_credential_index (id INTEGER PRIMARY KEY CHECK(id=1), payload TEXT NOT NULL)").map_err(io::Error::other)?;
    }
    write_v3(&tx, table, &data)?;
    tx.commit().map_err(io::Error::other)?;
    Ok(())
}

/// Serialize device credential operations with other profile writers.
pub fn credential_transaction<T, E: From<io::Error>>(
    path: &Path,
    edit: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T, E>,
) -> Result<T, E> {
    let mut db = open_writable(path)?;
    let tx = begin_write(&mut db)?;
    let result = edit(&tx)?;
    tx.commit().map_err(io::Error::other)?;
    Ok(result)
}

fn begin_write(db: &mut Connection) -> io::Result<rusqlite::Transaction<'_>> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    let version = schema_version(&tx)?;
    match version {
        0 => {
            create_store_tables(&tx)?;
            create_field_views(&tx)?;
            tx.pragma_update(None, "user_version", 3)
                .map_err(io::Error::other)?;
        }
        1 => migrate_v1(&tx)?,
        2 => migrate_v2(&tx)?,
        _ if !tx
            .table_exists(None, ENVIRONMENTS_KEY)
            .map_err(io::Error::other)? =>
        {
            create_environments(&tx)?
        }
        _ => {}
    }
    Ok(tx)
}

/// Copy a consistent profile snapshot. Device records and their index never
/// enter the destination, even as free pages or journal entries.
pub fn copy_database(source: &Path, destination: &Path) -> io::Result<()> {
    let source = connect(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut destination = open_writable(destination)?;
    let snapshot = source.unchecked_transaction().map_err(io::Error::other)?;
    if schema_version(&snapshot)? == 3 {
        let tx = begin_write(&mut destination)?;
        for (key, name) in STORES {
            if *key == CREDENTIALS_KEY {
                continue;
            }
            tx.execute(&format!("DELETE FROM {name}"), [])
                .map_err(io::Error::other)?;
            if let Some(data) = value(&snapshot, 3, key)? {
                write_v3(&tx, name, &data)?;
            }
        }
        return tx.commit().map_err(io::Error::other);
    }
    drop(snapshot);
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
    let source_version = schema_version(&snapshot)?;
    if source_version == 1 {
        for (key, _) in legacy_records(&snapshot)? {
            table(&key)?;
        }
    }
    let mut db = open_writable(destination)?;
    let tx = begin_write(&mut db)?;
    let live_keys = [CREDENTIALS_KEY, RDP_SECURITY_KEY, UPDATE_STATE_KEY];
    for (key, table_name) in STORES {
        if live_keys.contains(key) {
            continue;
        }
        tx.execute(&format!("DELETE FROM {table_name}"), [])
            .map_err(io::Error::other)?;
        if source_version != 0
            && let Some(data) = value(&snapshot, source_version, key)?
        {
            write_v3(&tx, table_name, &data)?;
        }
    }
    tx.commit().map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_database(path: &Path, records: &[(&str, &[u8])]) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE profile_store (name TEXT PRIMARY KEY, payload BLOB NOT NULL) WITHOUT ROWID;
             PRAGMA user_version = 1;",
        )
        .unwrap();
        for (key, data) in records {
            db.execute(
                "INSERT INTO profile_store (name, payload) VALUES (?1, ?2)",
                rusqlite::params![key, data],
            )
            .unwrap();
        }
    }

    fn version_two_database(path: &Path, records: &[(&str, &[u8])]) {
        let db = Connection::open(path).unwrap();
        for (_, table_name) in STORES {
            if *table_name == ENVIRONMENTS_KEY {
                continue;
            }
            db.execute_batch(&format!(
                "CREATE TABLE {table_name} (id INTEGER PRIMARY KEY CHECK (id = 1), payload BLOB NOT NULL);"
            ))
            .unwrap();
        }
        db.pragma_update(None, "user_version", 2).unwrap();
        for (key, data) in records {
            let table_name = table(key).unwrap();
            db.execute(
                &format!("INSERT INTO {table_name} (id, payload) VALUES (1, ?1)"),
                [data],
            )
            .unwrap();
        }
    }

    #[test]
    fn a_failed_update_keeps_all_existing_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert_eq!(read(&path, SETTINGS_KEY).unwrap(), None);
        assert!(!path.exists());
        update::<io::Error>(&path, SETTINGS_KEY, |_| Ok(b"settings".to_vec())).unwrap();
        update::<io::Error>(&path, SESSIONS_KEY, |_| Ok(b"sessions".to_vec())).unwrap();
        let result = update::<io::Error>(&path, SETTINGS_KEY, |current| {
            assert_eq!(current, Some(b"settings".as_slice()));
            Err(io::Error::other("refused edit"))
        });
        assert!(result.is_err());
        assert_eq!(read(&path, SETTINGS_KEY).unwrap().unwrap(), b"settings");
        assert_eq!(read(&path, SESSIONS_KEY).unwrap().unwrap(), b"sessions");
    }

    #[test]
    fn a_corrupt_database_cannot_be_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(&path, b"invalid SQLite database").unwrap();
        assert!(read(&path, SESSIONS_KEY).is_err());
        assert!(update::<io::Error>(&path, SESSIONS_KEY, |_| Ok(Vec::new())).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"invalid SQLite database");
    }

    #[test]
    fn version_one_records_migrate_to_function_tables_on_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        legacy_database(
            &path,
            &[("settings", b"settings"), ("sessions", b"sessions")],
        );

        assert_eq!(read(&path, SETTINGS_KEY).unwrap().unwrap(), b"settings");
        let migrated = Connection::open(&path).unwrap();
        assert_eq!(
            migrated
                .pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))
                .unwrap(),
            3
        );
        for (_, table_name) in STORES {
            let table_count: i64 = migrated
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table_name],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(table_count, 1, "missing function table {table_name}");
        }
        let legacy_count: i64 = migrated
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'profile_store'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(legacy_count, 0);

        update::<io::Error>(&path, SETTINGS_KEY, |current| {
            assert_eq!(current, Some(b"settings".as_slice()));
            Ok(b"updated settings".to_vec())
        })
        .unwrap();

        let db = Connection::open(&path).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))
                .unwrap(),
            3
        );
        let profile_store_count: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'profile_store'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(profile_store_count, 0);
        for (_, table_name) in STORES {
            let table_count: i64 = db
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table_name],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(table_count, 1, "missing function table {table_name}");
        }
        assert_eq!(
            read(&path, SETTINGS_KEY).unwrap().unwrap(),
            b"updated settings"
        );
        assert_eq!(read(&path, SESSIONS_KEY).unwrap().unwrap(), b"sessions");
        assert_eq!(
            value_v3(&db, "settings").unwrap().unwrap(),
            b"updated settings"
        );
    }

    #[test]
    fn existing_v3_profiles_gain_environment_views_and_restore_labels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let snapshot = dir.path().join("backup.sqlite3");
        update::<io::Error>(&path, SESSIONS_KEY, |_| Ok(b"keep".to_vec())).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch("DROP VIEW environments_fields; DROP VIEW environment_records; DROP TABLE environments;").unwrap();
        assert_eq!(read(&path, ENVIRONMENTS_KEY).unwrap(), None);
        copy_database(&path, &snapshot).unwrap();
        let json =
            br#"{"version":2,"label":[{"name":"DR","colour":"red","production_like":true}]}"#;
        update::<io::Error>(&path, ENVIRONMENTS_KEY, |_| Ok(json.to_vec())).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT name FROM environment_records WHERE position=0 AND production_like=1",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "DR"
        );
        copy_database(&path, &snapshot).unwrap();
        update::<io::Error>(&path, ENVIRONMENTS_KEY, |_| Ok(b"{}".to_vec())).unwrap();
        restore_snapshot(&snapshot, &path).unwrap();
        assert_eq!(read(&path, ENVIRONMENTS_KEY).unwrap().unwrap(), json);
        assert_eq!(read(&path, SESSIONS_KEY).unwrap().unwrap(), b"keep");
    }

    #[test]
    fn version_two_blobs_migrate_to_text_with_field_views_on_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let sessions = br#"{"version":1,"folder":[],"session":[{"id":"s-1","name":"db","host":"db.example","port":22}]}"#;
        version_two_database(&path, &[(SESSIONS_KEY, sessions)]);

        assert_eq!(read(&path, SESSIONS_KEY).unwrap().unwrap(), sessions);

        let db = Connection::open(&path).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))
                .unwrap(),
            3
        );
        assert_eq!(
            db.query_row(
                "SELECT typeof(payload) FROM sessions WHERE id = 1",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            "text"
        );
        assert_eq!(
            db.query_row(
                "SELECT value FROM sessions_fields WHERE field = '$.session[0].name'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
            "db"
        );
        assert_eq!(
            db.query_row(
                "SELECT id, host, port, kind FROM session_records WHERE name = 'db'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap(),
            (
                "s-1".to_string(),
                "db.example".to_string(),
                22_i64,
                "ssh".to_string()
            )
        );
        for (_, table_name) in STORES {
            let view_count: i64 = db
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'view' AND name = ?1",
                    [format!("{table_name}_fields")],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(view_count, 1, "missing field view for {table_name}");
        }
    }

    #[test]
    fn invalid_utf8_rolls_back_the_entire_version_two_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        version_two_database(&path, &[(CREDENTIALS_KEY, b"{}"), (TUNNELS_KEY, b"\xff")]);

        assert_eq!(
            read(&path, CREDENTIALS_KEY).unwrap().as_deref(),
            Some(b"{}".as_slice())
        );
        let db = Connection::open(&path).unwrap();
        assert_eq!(schema_version(&db).unwrap(), 2);
        assert_eq!(
            value_v2(&db, "tunnels").unwrap().as_deref(),
            Some(b"\xff".as_slice())
        );
        assert_eq!(
            value_v2(&db, "credentials").unwrap().as_deref(),
            Some(b"{}".as_slice())
        );
    }

    #[test]
    fn an_unknown_legacy_store_rolls_back_migration_without_losing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        legacy_database(&path, &[("future_store", b"keep me")]);

        assert!(update::<io::Error>(&path, SETTINGS_KEY, |_| Ok(b"settings".to_vec())).is_err());

        let db = Connection::open(&path).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT payload FROM profile_store WHERE name = 'future_store'",
                [],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .unwrap(),
            b"keep me"
        );
    }

    #[test]
    fn restoring_a_legacy_snapshot_keeps_live_stores_and_restores_function_tables() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("snapshot.sqlite3");
        let destination = dir.path().join(FILE_NAME);
        legacy_database(
            &snapshot,
            &[
                ("credentials", b"snapshot credentials"),
                ("sessions", b"snapshot sessions"),
                ("settings", b"snapshot settings"),
            ],
        );
        update::<io::Error>(&destination, CREDENTIALS_KEY, |_| {
            Ok(b"live credentials".to_vec())
        })
        .unwrap();
        update::<io::Error>(
            &destination,
            SESSIONS_KEY,
            |_| Ok(b"live sessions".to_vec()),
        )
        .unwrap();

        restore_snapshot(&snapshot, &destination).unwrap();

        assert_eq!(
            read(&destination, CREDENTIALS_KEY).unwrap().unwrap(),
            b"live credentials"
        );
        assert_eq!(
            read(&destination, SESSIONS_KEY).unwrap().unwrap(),
            b"snapshot sessions"
        );
        assert_eq!(
            read(&destination, SETTINGS_KEY).unwrap().unwrap(),
            b"snapshot settings"
        );
    }
}
