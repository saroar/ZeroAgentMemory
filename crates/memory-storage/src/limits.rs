//! Size budgets stored in the database and enforced by every write.
//!
//! The counters change in the same transaction as the rows they count, and the
//! write lock is held throughout. Neither a restart nor a second process can
//! get past them, and no write has to count rows.

use std::{error, fmt};

use rusqlite::{Connection, OptionalExtension, params};

use crate::StorageError;
use crate::schema::{DbResult, pragma};

/// Pages the file may grow past its budget, so that a deletion that needs
/// working space succeeds in a full store. 4 MiB at the default page size.
const RECOVERY_PAGES: i64 = 1024;

/// How much one store may hold. Fixed when the store is created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    records: u32,
    revisions: u32,
    db_bytes: u64,
}

impl Limits {
    /// Smallest accepted database size. An empty store takes about 48 KiB.
    pub const MIN_DB_BYTES: u64 = 256 * 1024;
    /// Largest accepted database size.
    pub const MAX_DB_BYTES: u64 = 1 << 40;

    /// Checks the bounds. `records` counts live and expired records and must
    /// not be zero. `revisions` counts the earlier revisions of all records,
    /// so zero forbids updates. `db_bytes` bounds the main database file, not
    /// its temporary write-ahead log.
    pub fn new(records: u32, revisions: u32, db_bytes: u64) -> Result<Self, InvalidLimits> {
        let sized = (Self::MIN_DB_BYTES..=Self::MAX_DB_BYTES).contains(&db_bytes);
        if records == 0 || !sized {
            return Err(InvalidLimits);
        }
        Ok(Self {
            records,
            revisions,
            db_bytes,
        })
    }

    /// Most records, including expired ones.
    pub fn records(self) -> u32 {
        self.records
    }

    /// Most earlier revisions across all records.
    pub fn revisions(self) -> u32 {
        self.revisions
    }

    /// Largest database file in bytes.
    pub fn db_bytes(self) -> u64 {
        self.db_bytes
    }
}

impl Default for Limits {
    /// 10,000 records, 50,000 earlier revisions and 256 MiB.
    fn default() -> Self {
        Self {
            records: 10_000,
            revisions: 50_000,
            db_bytes: 256 * 1024 * 1024,
        }
    }
}

/// A limit is zero or outside the supported range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidLimits;

impl fmt::Display for InvalidLimits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "limits need at least 1 record and between {} and {} database bytes",
            Limits::MIN_DB_BYTES,
            Limits::MAX_DB_BYTES
        )
    }
}

impl error::Error for InvalidLimits {}

/// What a store holds, measured against its limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    /// Live and expired records.
    pub records: u32,
    /// Earlier revisions of all records.
    pub revisions: u32,
    /// Size of the database file, including free pages that will be reused.
    pub db_bytes: u64,
    /// The limits set when the store was created.
    pub limits: Limits,
}

/// Replaces the defaults that the migration stored.
pub(crate) fn set(conn: &Connection, limits: Limits) -> Result<(), StorageError> {
    let db_bytes = i64::try_from(limits.db_bytes).map_err(|_| StorageError::Internal)?;
    conn.execute(
        "UPDATE store_limits SET max_records = ?1, max_revisions = ?2, max_db_bytes = ?3",
        params![limits.records, limits.revisions, db_bytes],
    )
    .db()?;
    Ok(())
}

pub(crate) fn usage(conn: &Connection) -> Result<Usage, StorageError> {
    let (records, revisions, max_records, max_revisions, max_db_bytes) = conn
        .query_row(
            "SELECT records, revisions, max_records, max_revisions, max_db_bytes FROM store_limits",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()
        .db()?
        .ok_or(StorageError::Corrupt)?;
    let limits = u64::try_from(max_db_bytes)
        .ok()
        .and_then(|db_bytes| Limits::new(max_records, max_revisions, db_bytes).ok())
        .ok_or(StorageError::Corrupt)?;
    let db_bytes = pragma(conn, "page_count")? * pragma(conn, "page_size")?;
    Ok(Usage {
        records,
        revisions,
        db_bytes: db_bytes.unsigned_abs(),
        limits,
    })
}

/// Stops SQLite itself from growing the file past the budget and the recovery
/// headroom, even in the middle of a transaction. Lasts as long as `conn`.
pub(crate) fn cap_file(conn: &Connection) -> Result<(), StorageError> {
    // An upgraded store may already be over budget and still needs headroom.
    let cap = max_pages(conn)?.max(pragma(conn, "page_count")?) + RECOVERY_PAGES;
    conn.pragma_update(None, "max_page_count", cap).db()?;
    if pragma(conn, "max_page_count")? == cap {
        Ok(())
    } else {
        Err(StorageError::UnsafeConfiguration)
    }
}

/// Counts one new record, or refuses it.
pub(crate) fn add_record(conn: &Connection) -> Result<(), StorageError> {
    charge(
        conn,
        "UPDATE store_limits SET records = records + 1 WHERE records < max_records",
    )
}

/// Counts one revision moved to the history, or refuses it.
pub(crate) fn add_revision(conn: &Connection) -> Result<(), StorageError> {
    charge(
        conn,
        "UPDATE store_limits SET revisions = revisions + 1 WHERE revisions < max_revisions",
    )
}

fn charge(conn: &Connection, sql: &str) -> Result<(), StorageError> {
    if conn.execute(sql, []).db()? == 1 {
        Ok(())
    } else {
        Err(StorageError::StorageFull)
    }
}

/// Uncounts one purged record and its earlier revisions.
pub(crate) fn release(conn: &Connection, revisions: usize) -> Result<(), StorageError> {
    let revisions = i64::try_from(revisions).map_err(|_| StorageError::Internal)?;
    conn.execute(
        "UPDATE store_limits SET records = records - 1, revisions = revisions - ?1",
        [revisions],
    )
    .db()?;
    Ok(())
}

/// Refuses a transaction that grew the file from `before` pages to more than
/// its budget. Reusing free pages is always allowed. Otherwise a store that a
/// deletion took past the budget could never be written again.
pub(crate) fn check_growth(conn: &Connection, before: i64) -> Result<(), StorageError> {
    let pages = pragma(conn, "page_count")?;
    if pages > before && pages > max_pages(conn)? {
        Err(StorageError::StorageFull)
    } else {
        Ok(())
    }
}

/// Fails if the counters disagree with the rows. Counts every row.
pub(crate) fn check_counts(conn: &Connection) -> Result<(), StorageError> {
    let exact: bool = conn
        .query_row(
            "SELECT records = (SELECT COUNT(*) FROM memories)
                AND revisions = (SELECT COUNT(*) FROM memory_revisions)
             FROM store_limits",
            [],
            |row| row.get(0),
        )
        .db()?;
    if exact {
        Ok(())
    } else {
        Err(StorageError::Corrupt)
    }
}

fn max_pages(conn: &Connection) -> Result<i64, StorageError> {
    let bytes = i64::try_from(usage(conn)?.limits.db_bytes).map_err(|_| StorageError::Corrupt)?;
    bytes
        .checked_div(pragma(conn, "page_size")?)
        .ok_or(StorageError::Corrupt)
}
