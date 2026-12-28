//! Connection hardening, migrations and store identity.

use std::path::Path;
use std::time::Duration;

use memory_core::{ProjectId, Scope, WorkspaceId};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior, params};
use uuid::Uuid;

use crate::StorageError;
use crate::limits::{self, Limits};

/// "ZAM1", marking the file as a ZeroAgentMemory store.
const APPLICATION_ID: i64 = 0x5A41_4D31;
/// First release with the WAL reset fix.
const MIN_SQLITE_VERSION: i32 = 3_051_003;
/// Longest wait for another process to release the write lock.
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

/// Each entry upgrades the schema by one version. Never edit a released entry.
pub(crate) const MIGRATIONS: &[&str] = &[
    "
CREATE TABLE store_meta (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    generation TEXT NOT NULL
) STRICT;

CREATE TABLE memories (
    row_id INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    visibility TEXT NOT NULL CHECK (visibility = 'project'),
    author TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_editor TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    accessed_at INTEGER NOT NULL,
    revision INTEGER NOT NULL CHECK (revision >= 1),
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    normalized_title TEXT NOT NULL,
    content TEXT NOT NULL,
    tags TEXT NOT NULL,
    sources TEXT NOT NULL,
    importance INTEGER NOT NULL CHECK (importance BETWEEN 0 AND 100),
    confidence INTEGER NOT NULL CHECK (confidence BETWEEN 0 AND 100),
    expires_at INTEGER
) STRICT;

CREATE INDEX memories_by_update ON memories (updated_at DESC, id);

CREATE TABLE memory_revisions (
    row_id INTEGER NOT NULL REFERENCES memories (row_id),
    revision INTEGER NOT NULL CHECK (revision >= 1),
    last_editor TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    accessed_at INTEGER NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    tags TEXT NOT NULL,
    sources TEXT NOT NULL,
    importance INTEGER NOT NULL,
    confidence INTEGER NOT NULL,
    expires_at INTEGER,
    PRIMARY KEY (row_id, revision)
) STRICT, WITHOUT ROWID;

CREATE VIRTUAL TABLE memory_fts USING fts5 (
    title, content, tags,
    content = 'memories', content_rowid = 'row_id',
    tokenize = 'unicode61 remove_diacritics 2'
);
INSERT INTO memory_fts (memory_fts, rank) VALUES ('secure-delete', 1);
",
    "
CREATE TABLE store_limits (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    max_records INTEGER NOT NULL CHECK (max_records >= 1),
    max_revisions INTEGER NOT NULL CHECK (max_revisions >= 0),
    max_db_bytes INTEGER NOT NULL CHECK (max_db_bytes >= 1),
    records INTEGER NOT NULL CHECK (records >= 0),
    revisions INTEGER NOT NULL CHECK (revisions >= 0)
) STRICT;
INSERT INTO store_limits
SELECT 1, 10000, 50000, 268435456,
       (SELECT COUNT(*) FROM memories), (SELECT COUNT(*) FROM memory_revisions);

CREATE INDEX memories_by_expiry ON memories (expires_at, id) WHERE expires_at IS NOT NULL;
",
    // The layout is unchanged. Earlier clients do not check restore tokens,
    // so the format version must fence them out before a restore is possible.
    "-- Require restore-aware writers.",
];

/// Discards SQLite's message, which can quote SQL or paths.
pub(crate) trait DbResult<T> {
    fn db(self) -> Result<T, StorageError>;
}

impl<T> DbResult<T> for rusqlite::Result<T> {
    fn db(self) -> Result<T, StorageError> {
        self.map_err(|error| match error {
            rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::InvalidColumnType(..) => StorageError::Corrupt,
            other => match other.sqlite_error_code() {
                // Only the read deadline interrupts a statement.
                Some(
                    ErrorCode::DatabaseBusy
                    | ErrorCode::DatabaseLocked
                    | ErrorCode::OperationInterrupted,
                ) => StorageError::Busy,
                Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => StorageError::Corrupt,
                Some(ErrorCode::DiskFull) => StorageError::StorageFull,
                Some(
                    ErrorCode::CannotOpen
                    | ErrorCode::PermissionDenied
                    | ErrorCode::ReadOnly
                    | ErrorCode::SystemIoFailure,
                ) => StorageError::Io,
                _ => StorageError::Internal,
            },
        })
    }
}

/// What an open handle expects to find at the start of every transaction.
#[derive(PartialEq, Eq)]
pub(crate) struct Identity {
    version: i64,
    scope: Scope,
    /// Random per initialized file, so a replaced database is noticed.
    pub(crate) generation: String,
}

/// Opens an existing file and restricts what its contents can do. Writes
/// nothing.
pub(crate) fn connect(path: &Path) -> Result<Connection, StorageError> {
    if rusqlite::version_number() < MIN_SQLITE_VERSION {
        return Err(StorageError::UnsafeConfiguration);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(path, flags).db()?;
    conn.busy_timeout(BUSY_TIMEOUT).db()?;
    for (setting, value) in [
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false),
    ] {
        if conn.set_db_config(setting, value).db()? != value {
            return Err(StorageError::UnsafeConfiguration);
        }
    }
    Ok(conn)
}

/// Keeps a handle that is refused from checkpointing the file as it closes.
pub(crate) fn checkpoint_on_close(conn: &Connection, enabled: bool) -> Result<(), StorageError> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, !enabled)
        .db()?;
    Ok(())
}

/// Applies and reads back the per-connection settings writes depend on.
pub(crate) fn set_durable(conn: &Connection) -> Result<(), StorageError> {
    for (name, value) in [
        ("synchronous", 2),
        ("fullfsync", 1),
        ("checkpoint_fullfsync", 1),
        ("foreign_keys", 1),
        ("secure_delete", 1),
        ("temp_store", 2),
    ] {
        conn.pragma_update(None, name, value).db()?;
        if pragma(conn, name)? != value {
            return Err(StorageError::UnsafeConfiguration);
        }
    }
    Ok(())
}

/// Fails if the database holds anything, such as a finished store. A creation
/// that was interrupted before its only commit leaves nothing.
pub(crate) fn check_empty(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction().db()?;
    let empty = pragma(&tx, "user_version")? == 0
        && pragma(&tx, "application_id")? == 0
        && objects(&tx)?.is_empty();
    if empty {
        Ok(())
    } else {
        Err(StorageError::AlreadyInitialized)
    }
}

/// Builds the current schema in an empty file and binds it to `scope`.
pub(crate) fn create(
    conn: &mut Connection,
    migrations: &[&str],
    scope: &Scope,
    limits: Limits,
) -> Result<(), StorageError> {
    conn.pragma_update(None, "journal_mode", "wal").db()?;
    check_wal(conn)?;
    set_durable(conn)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .db()?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)
        .db()?;
    apply(&tx, migrations, 0)?;
    tx.execute(
        "INSERT INTO store_meta (singleton, workspace_id, project_id, generation)
         VALUES (1, ?1, ?2, ?3)",
        params![
            scope.workspace.as_str(),
            scope.project.as_str(),
            Uuid::new_v4().simple().to_string()
        ],
    )
    .db()?;
    limits::set(&tx, limits)?;
    tx.commit().db()
}

/// Checks format, exact schema and scope without writing.
pub(crate) fn verify(
    conn: &mut Connection,
    migrations: &[&str],
    scope: &Scope,
) -> Result<Identity, StorageError> {
    let tx = conn.transaction().db()?;
    let version = pragma(&tx, "user_version")?;
    let applied = usize::try_from(version)
        .ok()
        .and_then(|count| migrations.get(..count))
        .filter(|applied| !applied.is_empty())
        .ok_or(StorageError::UnsupportedSchema)?;
    if pragma(&tx, "application_id")? != APPLICATION_ID || objects(&tx)? != expected(applied)? {
        return Err(StorageError::UnsupportedSchema);
    }
    let identity = read_identity(&tx)?;
    if identity.scope != *scope {
        return Err(StorageError::GrantMismatch);
    }
    drop(tx);
    check_wal(conn)?;
    Ok(identity)
}

/// Applies any missing migrations to a verified store, all or nothing.
pub(crate) fn upgrade(
    conn: &mut Connection,
    migrations: &[&str],
    identity: Identity,
) -> Result<Identity, StorageError> {
    let version = usize::try_from(identity.version).map_err(|_| StorageError::Internal)?;
    if version == migrations.len() {
        return Ok(identity);
    }
    // A store refused below must not be checkpointed either.
    checkpoint_on_close(conn, false)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .db()?;
    // Another opener may have finished the same upgrade while we waited.
    let locked = read_identity(&tx)?;
    if locked.scope != identity.scope
        || locked.generation != identity.generation
        || pragma(&tx, "application_id")? != APPLICATION_ID
        || (locked.version != identity.version
            && usize::try_from(locked.version) != Ok(migrations.len()))
    {
        return Err(StorageError::StoreChanged);
    }
    check_secure_delete(&tx)?;
    if locked.version == identity.version {
        apply(&tx, migrations, version)?;
    }
    if objects(&tx)? != expected(migrations)? {
        return Err(StorageError::UnsupportedSchema);
    }
    let upgraded = read_identity(&tx)?;
    tx.commit().db()?;
    checkpoint_on_close(conn, true)?;
    Ok(upgraded)
}

/// Fails unless every migration was applied. A snapshot is never upgraded,
/// because then it would no longer be what was verified.
pub(crate) fn check_current(conn: &Connection) -> Result<(), StorageError> {
    if usize::try_from(pragma(conn, "user_version")?) == Ok(MIGRATIONS.len()) {
        Ok(())
    } else {
        Err(StorageError::UnsupportedSchema)
    }
}

/// Gives a restored copy a generation that no earlier handle can hold. Random,
/// so restoring one snapshot twice gives two generations.
pub(crate) fn renew_generation(conn: &Connection) -> Result<(), StorageError> {
    let generation = format!("restored-{}", Uuid::new_v4().simple());
    let changed = conn
        .execute(
            "UPDATE store_meta SET generation = ?1 WHERE singleton = 1",
            [generation],
        )
        .db()?;
    if changed == 1 {
        Ok(())
    } else {
        Err(StorageError::Corrupt)
    }
}

/// Fails if the file was upgraded or replaced since it was verified.
pub(crate) fn check_identity(conn: &Connection, identity: &Identity) -> Result<(), StorageError> {
    if read_identity(conn)? == *identity {
        Ok(())
    } else {
        Err(StorageError::StoreChanged)
    }
}

/// Fails unless both SQLite and FTS5 overwrite what they delete.
pub(crate) fn check_secure_delete(conn: &Connection) -> Result<(), StorageError> {
    let index: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(v), 0) FROM memory_fts_config WHERE k = 'secure-delete'",
            [],
            |row| row.get(0),
        )
        .db()?;
    if index == 1 && pragma(conn, "secure_delete")? == 1 {
        Ok(())
    } else {
        Err(StorageError::UnsafeConfiguration)
    }
}

fn check_wal(conn: &Connection) -> Result<(), StorageError> {
    let mode: String = conn
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .db()?;
    if mode == "wal" {
        Ok(())
    } else {
        Err(StorageError::UnsafeConfiguration)
    }
}

pub(crate) fn pragma(conn: &Connection, name: &str) -> Result<i64, StorageError> {
    conn.pragma_query_value(None, name, |row| row.get(0)).db()
}

fn apply(conn: &Connection, migrations: &[&str], from: usize) -> Result<(), StorageError> {
    for migration in &migrations[from..] {
        conn.execute_batch(migration).db()?;
    }
    let version = i64::try_from(migrations.len()).map_err(|_| StorageError::Internal)?;
    conn.pragma_update(None, "user_version", version).db()
}

pub(crate) fn read_identity(conn: &Connection) -> Result<Identity, StorageError> {
    let version = pragma(conn, "user_version")?;
    let (workspace, project, generation) = conn
        .query_row(
            "SELECT workspace_id, project_id, generation FROM store_meta WHERE singleton = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .map_err(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => StorageError::Corrupt,
            other => Err::<(), _>(other).db().unwrap_err(),
        })?;
    let raw = generation.strip_prefix("restored-").unwrap_or(&generation);
    if raw.len() != 32 || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(StorageError::Corrupt);
    }
    Ok(Identity {
        version,
        scope: Scope {
            workspace: WorkspaceId::new(&workspace).map_err(|_| StorageError::Corrupt)?,
            project: ProjectId::new(&project).map_err(|_| StorageError::Corrupt)?,
        },
        generation,
    })
}

type Object = (String, String, String, Option<String>);

/// Every table, index, trigger and view with its definition.
fn objects(conn: &Connection) -> Result<Vec<Object>, StorageError> {
    let mut statement = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY type, name")
        .db()?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .db()?;
    rows.collect::<rusqlite::Result<_>>().db()
}

/// The objects these migrations produce, including FTS5's own tables. Also
/// proves that this SQLite build has FTS5.
fn expected(migrations: &[&str]) -> Result<Vec<Object>, StorageError> {
    let scratch = Connection::open_in_memory().db()?;
    apply(&scratch, migrations, 0)?;
    objects(&scratch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope {
            workspace: WorkspaceId::new("work").unwrap(),
            project: ProjectId::new("project").unwrap(),
        }
    }

    fn store(directory: &tempfile::TempDir) -> Connection {
        let path = directory.path().canonicalize().unwrap().join("test.db");
        std::fs::File::create(&path).unwrap();
        let mut conn = connect(&path).unwrap();
        create(&mut conn, MIGRATIONS, &scope(), Limits::default()).unwrap();
        conn
    }

    fn followed_by(last: &str) -> Vec<&str> {
        let mut migrations = MIGRATIONS.to_vec();
        migrations.push(last);
        migrations
    }

    #[test]
    fn upgrades_are_atomic_and_checked() {
        let directory = tempfile::tempdir().unwrap();
        let mut conn = store(&directory);
        let identity = verify(&mut conn, MIGRATIONS, &scope()).unwrap();

        // The first statement is valid, so the failure comes after a change.
        let extra = "CREATE TABLE extra (a INTEGER) STRICT;";
        let failing = format!("{extra} SELECT nope;");
        let before = objects(&conn).unwrap();
        assert!(upgrade(&mut conn, &followed_by(&failing), identity).is_err());
        assert!(objects(&conn).unwrap() == before);
        let identity = verify(&mut conn, MIGRATIONS, &scope()).unwrap();
        assert_eq!(identity.version, 3);

        let next = followed_by(extra);
        let stale = verify(&mut conn, MIGRATIONS, &scope()).unwrap();
        let identity = upgrade(&mut conn, &next, identity).unwrap();
        assert_eq!(identity.version, 4);
        assert!(verify(&mut conn, &next, &scope()).is_ok());
        // A handle opened before the upgrade must not keep writing.
        assert_eq!(
            check_identity(&conn, &stale),
            Err(StorageError::StoreChanged)
        );
        // An older build sees a newer schema.
        assert_eq!(
            verify(&mut conn, MIGRATIONS, &scope()).err(),
            Some(StorageError::UnsupportedSchema)
        );
    }

    #[test]
    fn old_writers_cannot_reopen_after_the_generation_upgrade() {
        let directory = tempfile::tempdir().unwrap();
        let mut conn = store(&directory);
        conn.pragma_update(None, "user_version", 2).unwrap();
        let old = &MIGRATIONS[..2];
        let before = verify(&mut conn, old, &scope()).unwrap();
        let current = upgrade(&mut conn, MIGRATIONS, before).unwrap();
        assert_eq!(current.version, 3);
        assert_eq!(
            verify(&mut conn, old, &scope()).err(),
            Some(StorageError::UnsupportedSchema)
        );
    }

    #[test]
    fn concurrent_openers_accept_only_the_same_finished_upgrade() {
        let directory = tempfile::tempdir().unwrap();
        let mut first = store(&directory);
        first.pragma_update(None, "user_version", 2).unwrap();
        let path = directory.path().canonicalize().unwrap().join("test.db");
        let mut second = connect(&path).unwrap();
        set_durable(&second).unwrap();
        let a = verify(&mut first, MIGRATIONS, &scope()).unwrap();
        let b = verify(&mut second, MIGRATIONS, &scope()).unwrap();
        let stale = verify(&mut second, MIGRATIONS, &scope()).unwrap();
        let upgraded = upgrade(&mut first, MIGRATIONS, a).unwrap();
        assert!(upgrade(&mut second, MIGRATIONS, b).unwrap() == upgraded);
        renew_generation(&first).unwrap();
        assert_eq!(
            upgrade(&mut second, MIGRATIONS, stale).err(),
            Some(StorageError::StoreChanged)
        );
    }

    #[test]
    fn each_secure_delete_setting_is_required() {
        let directory = tempfile::tempdir().unwrap();
        let conn = store(&directory);
        assert_eq!(check_secure_delete(&conn), Ok(()));
        conn.pragma_update(None, "secure_delete", 0).unwrap();
        assert_eq!(
            check_secure_delete(&conn),
            Err(StorageError::UnsafeConfiguration)
        );
        conn.pragma_update(None, "secure_delete", 1).unwrap();
        conn.execute(
            "INSERT INTO memory_fts (memory_fts, rank) VALUES ('secure-delete', 0)",
            [],
        )
        .unwrap();
        assert_eq!(
            check_secure_delete(&conn),
            Err(StorageError::UnsafeConfiguration)
        );
    }

    #[test]
    fn hardening_blocks_shadow_table_writes_and_extensions() {
        let directory = tempfile::tempdir().unwrap();
        let conn = store(&directory);
        assert!(conn.execute("DELETE FROM memory_fts_data", []).is_err());
        let loaded = conn.query_row("SELECT load_extension('x')", [], |_| Ok(()));
        assert!(loaded.is_err());
    }
}
