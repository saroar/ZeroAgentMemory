//! Record operations, run on the worker thread that owns the connection.
//!
//! Every operation runs in one transaction that first confirms the store is
//! still the one that was opened.

#[path = "recovery.rs"]
mod recovery;
#[path = "transfer.rs"]
mod transfer;

use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use memory_core::{
    AgentId, Draft, MAX_TAG_BYTES, MAX_TAGS, Memory, MemoryFields, MemoryId, MemoryKind, Revision,
    Scope, Timestamp,
};
use memory_search::{
    LiteralQuery, MAX_CANDIDATES, MAX_LIST_OFFSET, Page, RankSignals, normalize_title,
};
use memory_security::SecretPolicy;
use rusqlite::{Connection, Params, Row, Transaction, TransactionBehavior, named_params, params};
use uuid::Uuid;

use crate::files::Location;
use crate::limits::{self, Limits, Usage};
use crate::schema::{self, DbResult, Identity, MIGRATIONS};
use crate::{
    Expired, ExpiredCursor, ExpiredResults, Filter, Grant, Results, Stats, StorageError, Summary,
};

/// Reads closer together than this do not each cause a write.
const ACCESS_INTERVAL_SECONDS: i64 = 60;
/// Cooperative budget for an interactive read, including scans and ranking.
const READ_TIME: Duration = Duration::from_secs(2);
/// Index pages a purge may rewrite to win back space, about 1 MiB. A larger
/// index is merged over several purges.
const MERGE_PAGES: i64 = 256;
/// SQLite instructions between two looks at the clock.
const READ_STEPS: i32 = 1_000;

const CURRENT: &str = "
SELECT m.row_id, m.id, m.visibility, m.author, m.created_at,
       m.last_editor, m.updated_at, m.accessed_at, m.revision, m.kind, m.title,
       m.content, m.tags, m.sources, m.importance, m.confidence, m.expires_at, m.normalized_title
FROM memories AS m";

/// [`CURRENT`] with stand-ins for the content and sources. [`load`] still checks
/// everything else, and [`summary`] drops both.
const OUTLINE: &str = "
SELECT m.row_id, m.id, m.visibility, m.author, m.created_at,
       m.last_editor, m.updated_at, m.accessed_at, m.revision, m.kind, m.title,
       '-', m.tags, '[]', m.importance, m.confidence, m.expires_at
FROM memories AS m";

const EARLIER: &str = "
SELECT m.row_id, m.id, m.visibility, m.author, m.created_at,
       r.last_editor, r.updated_at, r.accessed_at, r.revision, r.kind, r.title,
       r.content, r.tags, r.sources, r.importance, r.confidence, r.expires_at
FROM memory_revisions AS r JOIN memories AS m ON m.row_id = r.row_id";

const FILTER: &str = "
    (m.expires_at IS NULL OR m.expires_at > :now)
    AND m.updated_at >= :from AND m.updated_at < :before
    AND (:kinds IS NULL OR m.kind IN (SELECT value FROM json_each(:kinds)))
    AND NOT EXISTS (
        SELECT 1 FROM json_each(:tags) AS wanted
        WHERE wanted.value NOT IN (SELECT value FROM json_each(m.tags))
    )";

/// The connection and everything that must live as long as it does.
pub(crate) struct Store {
    // Declared before `location` so the lock outlives the connection.
    conn: Connection,
    identity: Identity,
    grant: Grant,
    policy: SecretPolicy,
    clock: fn() -> Result<Timestamp, StorageError>,
    read_time: Duration,
    _location: Location,
}

impl Store {
    pub(crate) fn init(
        directory: &Path,
        grant: Grant,
        limits: Limits,
    ) -> Result<Self, StorageError> {
        let location = Location::create(directory)?;
        let created = schema::connect(&location.database()).and_then(|mut conn| {
            schema::checkpoint_on_close(&conn, false)?;
            schema::check_empty(&mut conn)?;
            schema::checkpoint_on_close(&conn, true)?;
            schema::create(&mut conn, MIGRATIONS, &grant.scope, limits)
        });
        if let Err(error) = created {
            location.discard();
            return Err(error);
        }
        location.share()?;
        Self::attach(location, grant)
    }

    pub(crate) fn open(directory: &Path, grant: Grant) -> Result<Self, StorageError> {
        Self::attach(Location::existing(directory)?, grant)
    }

    /// Replaces the built-in policy for as long as the store is open. Nothing
    /// about it is stored.
    pub(crate) fn with_policy(self, policy: SecretPolicy) -> Self {
        Self { policy, ..self }
    }

    fn attach(location: Location, grant: Grant) -> Result<Self, StorageError> {
        let mut conn = schema::connect(&location.database())?;
        // A pre-existing WAL may be the only copy of unverified changes.
        // On a clean store let SQLite remove its own empty verification
        // sidecars on close, including when the grant is refused.
        let preserve_wal = location.has_wal_data()?;
        if preserve_wal {
            schema::checkpoint_on_close(&conn, false)?;
        }
        let identity = schema::verify(&mut conn, MIGRATIONS, &grant.scope)?;
        if preserve_wal {
            schema::checkpoint_on_close(&conn, true)?;
        }
        schema::set_durable(&conn)?;
        let identity = schema::upgrade(&mut conn, MIGRATIONS, identity)?;
        limits::cap_file(&conn)?;
        location.check_files()?;
        Ok(Self {
            conn,
            identity,
            grant,
            policy: SecretPolicy::default(),
            clock: system_time,
            read_time: READ_TIME,
            _location: location,
        })
    }

    pub(crate) fn save(&mut self, draft: Draft) -> Result<Memory, StorageError> {
        admit(&self.policy, &draft)?;
        self.grow(|tx, grant, now| Self::insert(tx, grant, now, draft))
    }

    fn insert(
        tx: &Transaction<'_>,
        grant: &Grant,
        now: Timestamp,
        draft: Draft,
    ) -> Result<Memory, StorageError> {
        let id = MemoryId::new(&Uuid::new_v4().simple().to_string())?;
        let memory = Memory::create(id, grant.scope.clone(), grant.actor.clone(), now, draft)?;
        limits::add_record(tx)?;
        let MemoryFields {
            id,
            scope: _,
            visibility,
            author,
            created_at,
            last_editor,
            updated_at,
            accessed_at,
            revision,
            draft,
        } = memory.fields();
        tx.execute(
            "INSERT INTO memories (
                 id, visibility, author, created_at, last_editor, updated_at, accessed_at,
                 revision, kind, title, normalized_title, content, tags, sources, importance,
                 confidence, expires_at
             ) VALUES (
                 :id, :visibility, :author, :created_at, :last_editor, :updated_at,
                 :accessed_at, :revision, :kind, :title, :normalized_title, :content, :tags,
                 :sources, :importance, :confidence, :expires_at
             )",
            named_params! {
                ":id": id.as_str(),
                ":visibility": visibility.as_str(),
                ":author": author.as_str(),
                ":created_at": created_at.unix_seconds(),
                ":last_editor": last_editor.as_str(),
                ":updated_at": updated_at.unix_seconds(),
                ":accessed_at": accessed_at.unix_seconds(),
                ":revision": revision.get(),
                ":kind": draft.kind.as_str(),
                ":title": draft.title,
                ":normalized_title": normalize_title(&draft.title),
                ":content": draft.content,
                ":tags": to_json(&draft.tags)?,
                ":sources": to_json(&draft.sources)?,
                ":importance": draft.importance,
                ":confidence": draft.confidence,
                ":expires_at": draft.expires_at.map(Timestamp::unix_seconds),
            },
        )
        .db()?;
        index(tx, tx.last_insert_rowid())?;
        Ok(memory)
    }

    pub(crate) fn generation(&mut self) -> Result<Option<String>, StorageError> {
        let value = self.store_generation()?;
        Ok(value.starts_with("restored-").then_some(value))
    }

    pub(crate) fn store_generation(&mut self) -> Result<String, StorageError> {
        self.timed_read(|tx, _, _| generation(tx))
    }

    pub(crate) fn get(&mut self, id: &MemoryId) -> Result<Memory, StorageError> {
        let (row_id, memory, accessed) = self.timed_read(|tx, grant, now| {
            let (row_id, memory) = find(tx, id, &grant.scope)?;
            let accessed = memory.access(&grant.scope, now)?;
            Ok((row_id, memory, accessed))
        })?;
        let seconds = |memory: &Memory| memory.fields().accessed_at.unix_seconds();
        if seconds(&accessed) - seconds(&memory) < ACCESS_INTERVAL_SECONDS {
            return Ok(memory);
        }
        // Access time is a hint. Never make a read wait or fail for it.
        let recorded = self.conn.busy_timeout(Duration::ZERO).db().and_then(|()| {
            self.write(|tx, _, _| {
                let changed = tx
                    .execute(
                        "UPDATE memories SET accessed_at = ?1
                         WHERE row_id = ?2 AND id = ?3 AND revision = ?4 AND accessed_at < ?1",
                        params![
                            seconds(&accessed),
                            row_id,
                            id.as_str(),
                            memory.fields().revision.get()
                        ],
                    )
                    .db()?;
                Ok(changed == 1)
            })
        });
        self.conn.busy_timeout(schema::BUSY_TIMEOUT).db()?;
        Ok(if recorded == Ok(true) {
            accessed
        } else {
            memory
        })
    }

    pub(crate) fn update(
        &mut self,
        id: &MemoryId,
        expected: Revision,
        draft: Draft,
    ) -> Result<Memory, StorageError> {
        admit(&self.policy, &draft)?;
        self.grow(|tx, grant, now| {
            let (row_id, current) = find(tx, id, &grant.scope)?;
            let edited = current.edit(&grant.scope, expected, grant.actor.clone(), now, draft)?;
            limits::add_revision(tx)?;
            tx.execute(
                "INSERT INTO memory_revisions
                 SELECT row_id, revision, last_editor, updated_at, accessed_at, kind, title,
                        content, tags, sources, importance, confidence, expires_at
                 FROM memories WHERE row_id = ?1",
                [row_id],
            )
            .db()?;
            // FTS5 reads the old text from the row, so this must come first.
            unindex(tx, row_id)?;
            let fields = edited.fields();
            let draft = &fields.draft;
            let changed = tx
                .execute(
                    "UPDATE memories SET
                         last_editor = :last_editor, updated_at = :updated_at,
                         revision = :revision, kind = :kind, title = :title,
                         normalized_title = :normalized_title, content = :content, tags = :tags,
                         sources = :sources, importance = :importance, confidence = :confidence,
                         expires_at = :expires_at
                     WHERE row_id = :row_id AND revision = :expected",
                    named_params! {
                        ":last_editor": fields.last_editor.as_str(),
                        ":updated_at": fields.updated_at.unix_seconds(),
                        ":revision": fields.revision.get(),
                        ":kind": draft.kind.as_str(),
                        ":title": draft.title,
                        ":normalized_title": normalize_title(&draft.title),
                        ":content": draft.content,
                        ":tags": to_json(&draft.tags)?,
                        ":sources": to_json(&draft.sources)?,
                        ":importance": draft.importance,
                        ":confidence": draft.confidence,
                        ":expires_at": draft.expires_at.map(Timestamp::unix_seconds),
                        ":row_id": row_id,
                        ":expected": expected.get(),
                    },
                )
                .db()?;
            if changed != 1 {
                return Err(StorageError::RevisionConflict);
            }
            index(tx, row_id)?;
            Ok(edited)
        })
    }

    pub(crate) fn delete(&mut self, id: &MemoryId, expected: Revision) -> Result<(), StorageError> {
        self.purge(id, expected, |memory, scope, now| {
            memory.check_purge(scope, expected, now)
        })
    }

    pub(crate) fn purge_expired(
        &mut self,
        id: &MemoryId,
        expected: Revision,
    ) -> Result<(), StorageError> {
        self.purge(id, expected, |memory, scope, now| {
            if memory.check_readable(scope, now).is_ok() {
                Err(memory_core::Error::NotFound)
            } else if memory.fields().revision != expected {
                Err(memory_core::Error::Conflict)
            } else {
                Ok(())
            }
        })
    }

    /// Removes a record that passes `check`. Unlike [`Store::grow`], this may
    /// use the recovery headroom, so it also works in a full store.
    fn purge(
        &mut self,
        id: &MemoryId,
        expected: Revision,
        check: impl FnOnce(&Memory, &Scope, Timestamp) -> Result<(), memory_core::Error>,
    ) -> Result<(), StorageError> {
        if !self.grant.allow_permanent_delete {
            return Err(StorageError::DeletionNotGranted);
        }
        self.write(|tx, grant, now| {
            let (row_id, memory) = find(tx, id, &grant.scope)?;
            check(&memory, &grant.scope, now)?;
            unindex(tx, row_id)?;
            let revisions = tx
                .execute("DELETE FROM memory_revisions WHERE row_id = ?1", [row_id])
                .db()?;
            limits::release(tx, revisions)?;
            let changed = tx
                .execute(
                    "DELETE FROM memories WHERE row_id = ?1 AND revision = ?2",
                    [row_id, expected.get()],
                )
                .db()?;
            if changed == 1 {
                Ok(())
            } else {
                Err(StorageError::RevisionConflict)
            }
        })?;
        // The purge is committed and the rest is best effort. FTS5 blanks purged
        // text but keeps its pages until a merge, which would leave a full
        // store unable to accept anything new. The merge needs working space
        // and must not take it from beyond the budget, or the file would grow
        // with every purge.
        let _ = self.grow(|tx, _, _| {
            tx.execute(
                "INSERT INTO memory_fts (memory_fts, rank) VALUES ('merge', ?1)",
                [-MERGE_PAGES],
            )
            .db()
        });
        // Another process may still be reading old pages from the log.
        let _ = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        Ok(())
    }

    pub(crate) fn list(
        &mut self,
        filter: &Filter,
        page: Page,
    ) -> Result<Results<Summary>, StorageError> {
        let filter = BoundFilter::new(filter)?;
        self.timed_read(|tx, grant, now| {
            let sql = format!(
                "{OUTLINE} WHERE {FILTER}
                 ORDER BY m.updated_at DESC, m.id LIMIT :limit OFFSET :offset"
            );
            let found = select(
                tx,
                &sql,
                named_params! {
                    ":now": now.unix_seconds(),
                    ":from": filter.from,
                    ":before": filter.before,
                    ":kinds": filter.kinds,
                    ":tags": filter.tags,
                    ":limit": page.limit() + 1,
                    ":offset": page.offset(),
                },
                &grant.scope,
            )?;
            let items = found.into_iter().map(|(_, memory)| summary(memory));
            Ok(paginate(items.collect(), page))
        })
    }

    /// One statement, so every title comes from the same snapshot. A damaged
    /// store may hold text of any length, which is measured without reading it.
    /// With a `title`, only reads records with the same normalized title.
    pub(crate) fn titles(
        &mut self,
        filter: &Filter,
        title: Option<&str>,
    ) -> Result<crate::Titles, StorageError> {
        const MOST: usize = crate::MAX_TITLES as usize;
        let filter = BoundFilter::new(filter)?;
        let title = title.map(normalize_title);
        self.timed_read(|tx, _, now| {
            let sql = format!(
                "SELECT iif(octet_length(m.id) <= :id_bytes, m.id, NULL),
                        iif(octet_length(m.title) <= :title_bytes, m.title, NULL)
                 FROM memories AS m
                 WHERE (:title IS NULL OR m.normalized_title = :title) AND {FILTER}
                 ORDER BY m.updated_at DESC, m.id LIMIT :limit"
            );
            let mut statement = tx.prepare(&sql).db()?;
            let mut rows = statement
                .query(named_params! {
                    ":title": title,
                    ":id_bytes": memory_core::MAX_ID_BYTES as i64,
                    ":title_bytes": memory_core::MAX_TITLE_BYTES as i64,
                    ":now": now.unix_seconds(),
                    ":from": filter.from,
                    ":before": filter.before,
                    ":kinds": filter.kinds,
                    ":tags": filter.tags,
                    ":limit": crate::MAX_TITLES + 1,
                })
                .db()?;
            let mut items = Vec::new();
            while let Some(row) = rows.next().db()? {
                // NULL stands for oversized text and is reported as damage.
                let id: String = row.get(0).db()?;
                items.push(crate::Title {
                    id: MemoryId::new(&id).map_err(|_| StorageError::Corrupt)?,
                    title: row.get(1).db()?,
                });
            }
            let complete = items.len() <= MOST;
            items.truncate(MOST);
            Ok(crate::Titles { items, complete })
        })
    }

    /// Records listed so far keep their place in this order, because whatever
    /// expires later sorts after them.
    pub(crate) fn list_expired(
        &mut self,
        after: Option<&ExpiredCursor>,
        page: Page,
    ) -> Result<ExpiredResults, StorageError> {
        self.read(|tx, _, now| {
            let mut statement = tx
                .prepare(
                    "SELECT id, revision, expires_at FROM memories
                     WHERE expires_at <= ?1 AND (expires_at, id) > (?2, ?3)
                     ORDER BY expires_at, id LIMIT ?4 OFFSET ?5",
                )
                .db()?;
            let bounds = params![
                now.unix_seconds(),
                after.map_or(i64::MIN, |after| after.expires_at.unix_seconds()),
                after.map_or("", |after| after.id.as_str()),
                page.limit() + 1,
                page.offset()
            ];
            let rows = statement
                .query_map(bounds, |row| {
                    Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
                })
                .db()?;
            let mut items = Vec::new();
            for row in rows {
                let (id, revision, expires_at) = row.db()?;
                items.push(Expired {
                    id: MemoryId::new(&id).map_err(|_| StorageError::Corrupt)?,
                    revision: Revision::new(revision).map_err(|_| StorageError::Corrupt)?,
                    expires_at: Timestamp::from_unix_seconds(expires_at)
                        .map_err(|_| StorageError::Corrupt)?,
                });
            }
            let more = items.len() > page.limit() as usize;
            // The cursor always continues, so this listing is never truncated.
            let Results {
                items, next_offset, ..
            } = paginate(items, page);
            let last = items.last().filter(|_| more);
            Ok(ExpiredResults {
                next_after: last.map(|last| ExpiredCursor {
                    expires_at: last.expires_at,
                    id: last.id.clone(),
                }),
                items,
                next_offset,
            })
        })
    }

    pub(crate) fn search(
        &mut self,
        query: &LiteralQuery,
        filter: &Filter,
        page: Page,
    ) -> Result<Results<Summary>, StorageError> {
        let page = page.within_candidates().map_err(StorageError::Search)?;
        let filter = BoundFilter::new(filter)?;
        self.timed_read(|tx, grant, now| {
            let candidates = candidates(tx, query, &filter, now)?;
            let start = page.offset() as usize;
            let end = start + page.limit() as usize;
            let shown = candidates.iter().take(end).skip(start);
            let row_ids: Vec<i64> = shown.map(|candidate| candidate.row_id).collect();
            let row_ids = serde_json::to_string(&row_ids).map_err(|_| StorageError::Internal)?;
            let sql = format!(
                "{OUTLINE} JOIN json_each(?1) AS shown ON m.row_id = shown.value
                 ORDER BY shown.key"
            );
            let found = select(tx, &sql, [row_ids], &grant.scope)?;
            let items = found.into_iter().map(|(_, memory)| summary(memory));
            Ok(Results {
                items: items.collect(),
                next_offset: (candidates.len() > end).then(|| page.offset() + page.limit()),
                // The ranked window ends far below the largest offset.
                truncated: false,
            })
        })
    }

    pub(crate) fn history(
        &mut self,
        id: &MemoryId,
        page: Page,
    ) -> Result<Results<Memory>, StorageError> {
        self.timed_read(|tx, grant, now| {
            let (row_id, current) = find(tx, id, &grant.scope)?;
            current.check_readable(&grant.scope, now)?;
            let sql = format!(
                "{EARLIER} WHERE r.row_id = ?1 AND (r.expires_at IS NULL OR r.expires_at > ?2)
                 ORDER BY r.revision DESC LIMIT ?3 OFFSET ?4"
            );
            let bounds = params![row_id, now.unix_seconds(), page.limit() + 1, page.offset()];
            let found = select(tx, &sql, bounds, &grant.scope)?;
            let items = found.into_iter().map(|(_, memory)| memory);
            Ok(paginate(items.collect(), page))
        })
    }

    pub(crate) fn stats(&mut self) -> Result<Stats, StorageError> {
        self.timed_read(|tx, _, now| count_live(tx, now))
    }

    pub(crate) fn usage(&mut self) -> Result<Usage, StorageError> {
        self.timed_read(|tx, _, _| limits::usage(tx))
    }

    pub(crate) fn stats_and_usage(&mut self) -> Result<(Stats, Usage), StorageError> {
        self.read(|tx, _, now| Ok((count_live(tx, now)?, limits::usage(tx)?)))
    }

    pub(crate) fn check_integrity(&mut self) -> Result<(), StorageError> {
        self.validate_store(false).map(drop)
    }

    fn validate_store(&mut self, scan: bool) -> Result<(u64, u64), StorageError> {
        let policy = scan.then(|| self.policy.clone());
        self.write(|tx, grant, _| {
            let result: String = tx
                .query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))
                .db()?;
            let dangling = tx
                .prepare("PRAGMA foreign_key_check")
                .and_then(|mut statement| statement.exists([]))
                .db()?;
            if result != "ok" || dangling {
                return Err(StorageError::Corrupt);
            }
            limits::check_counts(tx)?;
            // The primary key guarantees unique positive revision numbers.
            // Check the count and upper bound to catch gaps or stale heads.
            let broken = tx.prepare(
                "SELECT 1 FROM memories m WHERE
                    m.revision - 1 <> (SELECT count(*) FROM memory_revisions r WHERE r.row_id = m.row_id)
                    OR EXISTS (SELECT 1 FROM memory_revisions r WHERE r.row_id = m.row_id AND r.revision >= m.revision)"
            ).and_then(|mut stmt| stmt.exists([])).db()?;
            // Each replacement is at least as recent as the preceding edit
            // and access, while the old draft must still have been live.
            let reversed = tx.prepare(
                "SELECT 1 FROM memory_revisions r
                 JOIN memories m ON m.row_id = r.row_id
                 LEFT JOIN memory_revisions n ON n.row_id = r.row_id AND n.revision = r.revision + 1
                 WHERE COALESCE(n.updated_at, m.updated_at) < MAX(r.updated_at, r.accessed_at)
                    OR COALESCE(n.accessed_at, m.accessed_at) < r.accessed_at
                    OR COALESCE(n.updated_at, m.updated_at) >= r.expires_at"
            ).and_then(|mut stmt| stmt.exists([])).db()?;
            if broken || reversed {
                return Err(StorageError::Corrupt);
            }
            // Compares the index with the stored text and fails on a mismatch.
            tx.execute(
                "INSERT INTO memory_fts (memory_fts, rank) VALUES ('integrity-check', 1)",
                [],
            )
            .db()?;
            // A valid SQLite file can still contain invalid domain values.
            let (mut scanned, mut flagged) = (0, 0);
            for (query, current) in [(CURRENT, true), (EARLIER, false)] {
                let mut stmt = tx.prepare(query).db()?;
                let mut rows = stmt.query([]).db()?;
                while let Some(row) = rows.next().db()? {
                    let memory = load(row, &grant.scope)?;
                    let draft = &memory.fields().draft;
                    if current && row.get::<_, String>(17).db()? != normalize_title(&draft.title) {
                        return Err(StorageError::Corrupt);
                    }
                    scanned += 1;
                    if policy.as_ref().is_some_and(|policy| policy.scan(draft).is_err()) {
                        flagged += 1;
                    }
                }
            }
            Ok((scanned, flagged))
        })
    }

    fn timed_read<T>(
        &mut self,
        operation: impl FnOnce(&Transaction<'_>, &Grant, Timestamp) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let deadline = Instant::now() + self.read_time;
        self.conn
            .progress_handler(READ_STEPS, Some(move || Instant::now() >= deadline))
            .db()?;
        let result = self.read(operation);
        // Release the callback on errors as well. Operator maintenance and
        // full snapshots may legitimately take longer than one client read.
        self.conn.progress_handler(0, None::<fn() -> bool>).db()?;
        result
    }

    fn read<T>(
        &mut self,
        operation: impl FnOnce(&Transaction<'_>, &Grant, Timestamp) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let tx = self.conn.transaction().db()?;
        schema::check_identity(&tx, &self.identity)?;
        operation(&tx, &self.grant, (self.clock)()?)
    }

    /// Runs a write that adds data, and refuses it if the file outgrew its
    /// budget. The operation itself must count what it adds.
    fn grow<T>(
        &mut self,
        operation: impl FnOnce(&Transaction<'_>, &Grant, Timestamp) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        self.write(|tx, grant, now| {
            let before = schema::pragma(tx, "page_count")?;
            let value = operation(tx, grant, now)?;
            // FTS5 would otherwise write its share during the commit, after
            // the file was measured.
            tx.execute("INSERT INTO memory_fts (memory_fts) VALUES ('flush')", [])
                .db()?;
            limits::check_growth(tx, before)?;
            Ok(value)
        })
    }

    /// Takes the write lock before reading the clock or any row, so nothing
    /// checked inside can change before the commit. Errors roll back.
    fn write<T>(
        &mut self,
        operation: impl FnOnce(&Transaction<'_>, &Grant, Timestamp) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .db()?;
        schema::check_identity(&tx, &self.identity)?;
        schema::check_secure_delete(&tx)?;
        let value = operation(&tx, &self.grant, (self.clock)()?)?;
        tx.commit().db().map_err(|error| match error {
            StorageError::Busy | StorageError::StorageFull => error,
            _ => StorageError::OutcomeUnknown,
        })?;
        Ok(value)
    }
}

/// Refuses a draft before any of it reaches the database.
fn admit(policy: &SecretPolicy, draft: &Draft) -> Result<(), StorageError> {
    draft.validate()?;
    policy.scan(draft).map_err(StorageError::Sensitive)
}

pub(crate) fn generation(conn: &Connection) -> Result<String, StorageError> {
    Ok(schema::read_identity(conn)?.generation)
}

fn system_time() -> Result<Timestamp, StorageError> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| StorageError::Internal)?;
    let seconds = i64::try_from(elapsed.as_secs()).map_err(|_| StorageError::Internal)?;
    Ok(Timestamp::from_unix_seconds(seconds)?)
}

fn index(tx: &Transaction<'_>, row_id: i64) -> Result<(), StorageError> {
    tx.execute(
        "INSERT INTO memory_fts (rowid, title, content, tags)
         SELECT row_id, title, content, tags FROM memories WHERE row_id = ?1",
        [row_id],
    )
    .db()?;
    Ok(())
}

fn unindex(tx: &Transaction<'_>, row_id: i64) -> Result<(), StorageError> {
    tx.execute("DELETE FROM memory_fts WHERE rowid = ?1", [row_id])
        .db()?;
    Ok(())
}

fn count_live(tx: &Transaction<'_>, now: Timestamp) -> Result<Stats, StorageError> {
    let mut statement = tx
        .prepare(
            "SELECT kind, COUNT(*) FROM memories
             WHERE expires_at IS NULL OR expires_at > ?1 GROUP BY kind",
        )
        .db()?;
    let rows = statement
        .query_map([now.unix_seconds()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .db()?;
    let mut by_kind = Vec::new();
    for row in rows {
        let (kind, count) = row.db()?;
        let kind: MemoryKind = kind.parse().map_err(|_| StorageError::Corrupt)?;
        by_kind.push((kind, count.unsigned_abs()));
    }
    by_kind.sort_by_key(|(kind, _)| MemoryKind::ALL.iter().position(|k| k == kind));
    Ok(Stats {
        total: by_kind.iter().map(|(_, count)| count).sum(),
        by_kind,
    })
}

fn find(tx: &Transaction<'_>, id: &MemoryId, scope: &Scope) -> Result<(i64, Memory), StorageError> {
    let sql = format!("{CURRENT} WHERE m.id = ?1");
    select(tx, &sql, [id.as_str()], scope)?
        .pop()
        .ok_or(StorageError::NotFound)
}

fn select(
    tx: &Transaction<'_>,
    sql: &str,
    params: impl Params,
    scope: &Scope,
) -> Result<Vec<(i64, Memory)>, StorageError> {
    let mut statement = tx.prepare(sql).db()?;
    let mut rows = statement.query(params).db()?;
    let mut found = Vec::new();
    while let Some(row) = rows.next().db()? {
        found.push((row.get(0).db()?, load(row, scope)?));
    }
    Ok(found)
}

/// Rebuilds a record. The verified store identity supplies its scope.
fn load(row: &Row<'_>, scope: &Scope) -> Result<Memory, StorageError> {
    let text = |column: usize| row.get::<_, String>(column).db();
    let number = |column: usize| row.get::<_, i64>(column).db();
    let time = |column: usize| {
        Timestamp::from_unix_seconds(number(column)?).map_err(|_| StorageError::Corrupt)
    };
    let agent = |column: usize| AgentId::new(&text(column)?).map_err(|_| StorageError::Corrupt);
    let strings = |column: usize| {
        serde_json::from_str::<Vec<String>>(&text(column)?).map_err(|_| StorageError::Corrupt)
    };
    let expires_at = row
        .get::<_, Option<i64>>(16)
        .db()?
        .map(Timestamp::from_unix_seconds)
        .transpose()
        .map_err(|_| StorageError::Corrupt)?;
    Memory::rehydrate(MemoryFields {
        id: MemoryId::new(&text(1)?).map_err(|_| StorageError::Corrupt)?,
        scope: scope.clone(),
        visibility: text(2)?.parse().map_err(|_| StorageError::Corrupt)?,
        author: agent(3)?,
        created_at: time(4)?,
        last_editor: agent(5)?,
        updated_at: time(6)?,
        accessed_at: time(7)?,
        revision: Revision::new(number(8)?).map_err(|_| StorageError::Corrupt)?,
        draft: Draft {
            kind: text(9)?.parse().map_err(|_| StorageError::Corrupt)?,
            title: text(10)?,
            content: text(11)?,
            tags: strings(12)?,
            sources: strings(13)?,
            importance: number(14)?,
            confidence: number(15)?,
            expires_at,
        },
    })
    .map_err(|_| StorageError::Corrupt)
}

struct Candidate {
    row_id: i64,
    id: String,
    exact: bool,
    updated_at: i64,
    importance: i64,
    bm25: f64,
}

impl Candidate {
    fn signals(&self) -> RankSignals<'_> {
        RankSignals {
            bm25: self.bm25,
            exact: self.exact,
            updated_at: self.updated_at,
            importance: self.importance as f64 / memory_core::MAX_SCORE as f64,
            id: &self.id,
        }
    }
}

/// The best [`MAX_CANDIDATES`] matches in ranking order. Scores every match but
/// never holds more than twice that many.
fn candidates(
    tx: &Transaction<'_>,
    query: &LiteralQuery,
    filter: &BoundFilter,
    now: Timestamp,
) -> Result<Vec<Candidate>, StorageError> {
    const MOST: usize = MAX_CANDIDATES as usize;
    // Title matches weigh most, then tags, then content.
    let sql = format!(
        "SELECT m.row_id, m.id, m.normalized_title = :title, m.updated_at, m.importance,
                bm25(memory_fts, 8.0, 1.0, 4.0)
         FROM memory_fts JOIN memories AS m ON m.row_id = memory_fts.rowid
         WHERE memory_fts MATCH :query AND {FILTER}"
    );
    let mut statement = tx.prepare(&sql).db()?;
    let rows = statement
        .query_map(
            named_params! {
                ":query": query.fts_expression(),
                ":title": query.normalized(),
                ":now": now.unix_seconds(),
                ":from": filter.from,
                ":before": filter.before,
                ":kinds": filter.kinds,
                ":tags": filter.tags,
            },
            |row| {
                Ok(Candidate {
                    row_id: row.get(0)?,
                    id: row.get(1)?,
                    exact: row.get(2)?,
                    updated_at: row.get(3)?,
                    importance: row.get(4)?,
                    bm25: row.get(5)?,
                })
            },
        )
        .db()?;
    let now = now.unix_seconds();
    let rank =
        |a: &Candidate, b: &Candidate| memory_search::compare(&a.signals(), &b.signals(), now);
    let mut best = Vec::new();
    for row in rows {
        best.push(row.db()?);
        if best.len() == 2 * MOST {
            best.select_nth_unstable_by(MOST, rank);
            best.truncate(MOST);
        }
    }
    best.sort_unstable_by(rank);
    best.truncate(MOST);
    Ok(best)
}

/// A checked filter in the form the SQL expects.
struct BoundFilter {
    kinds: Option<String>,
    tags: String,
    from: i64,
    before: i64,
}

impl BoundFilter {
    fn new(filter: &Filter) -> Result<Self, StorageError> {
        let bounded = filter.kinds.len() <= MemoryKind::ALL.len()
            && filter.tags.len() <= MAX_TAGS
            && filter.tags.iter().all(|tag| tag.len() <= MAX_TAG_BYTES);
        if !bounded {
            return Err(StorageError::InvalidFilter);
        }
        let kinds: Vec<_> = filter.kinds.iter().map(|kind| kind.as_str()).collect();
        Ok(Self {
            kinds: (!kinds.is_empty()).then(|| to_json(&kinds)).transpose()?,
            tags: to_json(&filter.tags)?,
            from: filter.updated_from.map_or(0, Timestamp::unix_seconds),
            before: filter
                .updated_before
                .map_or(i64::MAX, Timestamp::unix_seconds),
        })
    }
}

fn to_json<T: AsRef<str>>(values: &[T]) -> Result<String, StorageError> {
    let values: Vec<&str> = values.iter().map(AsRef::as_ref).collect();
    serde_json::to_string(&values).map_err(|_| StorageError::Internal)
}

/// Drops the extra row fetched to learn whether another page exists.
fn paginate<T>(mut items: Vec<T>, page: Page) -> Results<T> {
    let limit = page.limit() as usize;
    let more = items.len() > limit;
    items.truncate(limit);
    let next = page.offset() + page.limit();
    let reachable = next <= MAX_LIST_OFFSET;
    Results {
        items,
        next_offset: (more && reachable).then_some(next),
        truncated: more && !reachable,
    }
}

fn summary(memory: Memory) -> Summary {
    let fields = memory.into_fields();
    Summary {
        id: fields.id,
        revision: fields.revision,
        kind: fields.draft.kind,
        title: fields.draft.title,
        tags: fields.draft.tags,
        importance: fields.draft.importance,
        confidence: fields.draft.confidence,
        author: fields.author,
        last_editor: fields.last_editor,
        created_at: fields.created_at,
        updated_at: fields.updated_at,
        expires_at: fields.draft.expires_at,
    }
}

#[cfg(test)]
#[path = "../tests/platform.rs"]
mod platform;

#[cfg(test)]
mod tests {
    use super::*;
    use memory_core::{ProjectId, WorkspaceId};
    use std::cell::{Cell, RefCell};

    thread_local! {
        static NOW: Cell<i64> = const { Cell::new(1_000) };
    }

    fn fake_time() -> Result<Timestamp, StorageError> {
        Ok(Timestamp::from_unix_seconds(NOW.get())?)
    }

    fn private_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn limited(root: &tempfile::TempDir, limits: Limits) -> Store {
        let directory = platform::private_root(root.path()).join("store");
        let grant = Grant {
            scope: Scope {
                workspace: WorkspaceId::new("work").unwrap(),
                project: ProjectId::new("project").unwrap(),
            },
            actor: AgentId::new("tester").unwrap(),
            allow_permanent_delete: false,
        };
        let mut store = Store::init(&directory, grant, limits).unwrap();
        store.clock = fake_time;
        store
    }

    fn store(root: &tempfile::TempDir) -> Store {
        limited(root, Limits::default())
    }

    fn draft(content: &str) -> Draft {
        Draft {
            kind: MemoryKind::TestingResult,
            title: "Result".into(),
            content: content.into(),
            tags: Vec::new(),
            sources: Vec::new(),
            importance: 0,
            confidence: 0,
            expires_at: None,
        }
    }

    fn matches(store: &mut Store, text: &str) -> usize {
        let query = LiteralQuery::parse(text).unwrap();
        let found = store.search(&query, &Filter::default(), Page::default());
        found.unwrap().items.len()
    }

    #[test]
    fn access_time_is_coarse_and_never_changes_the_revision() {
        let root = private_dir();
        let mut store = store(&root);
        let saved = store.save(draft("text")).unwrap();
        let id = saved.fields().id.clone();

        NOW.set(1_059);
        assert!(store.get(&id).unwrap() == saved);
        NOW.set(1_060);
        let read = store.get(&id).unwrap();
        assert_eq!(read.fields().accessed_at.unix_seconds(), 1_060);
        assert_eq!(read.fields().updated_at, saved.fields().updated_at);
        assert_eq!(read.fields().revision, Revision::FIRST);
        assert!(store.get(&id).unwrap() == read);

        // A writer elsewhere costs the hint, not the read.
        let blocker = Connection::open(store._location.database()).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        NOW.set(2_000);
        assert!(store.get(&id).unwrap() == read);
        blocker.execute_batch("ROLLBACK").unwrap();
        let read = store.get(&id).unwrap();
        assert_eq!(read.fields().accessed_at.unix_seconds(), 2_000);
        store.check_integrity().unwrap();
    }

    #[test]
    fn a_failed_update_rolls_back_row_history_and_index() {
        let root = private_dir();
        let mut store = store(&root);
        let saved = store.save(draft("original")).unwrap();
        let id = saved.fields().id.clone();
        let large: String = (0..1_500).map(|n| format!("word{n} ")).collect();

        let pages: i64 = store
            .conn
            .pragma_query_value(None, "page_count", |row| row.get(0))
            .unwrap();
        let limit = |store: &Store, pages: i64| {
            store
                .conn
                .pragma_update(None, "max_page_count", pages)
                .unwrap();
        };
        limit(&store, pages);
        let failed = store.update(&id, Revision::FIRST, draft(&large));
        assert_eq!(failed.err(), Some(StorageError::StorageFull));

        limit(&store, 1 << 20);
        assert!(store.get(&id).unwrap() == saved);
        let history = store.history(&id, Page::default()).unwrap();
        assert!(history.items.is_empty());
        assert_eq!(matches(&mut store, "original"), 1);
        assert_eq!(matches(&mut store, "word7"), 0);
        store.check_integrity().unwrap();

        store.update(&id, Revision::FIRST, draft(&large)).unwrap();
        assert_eq!(matches(&mut store, "original"), 0);
        assert_eq!(matches(&mut store, "word7"), 1);
    }

    #[test]
    fn expired_records_fill_the_store_until_the_operator_purges_them() {
        let root = private_dir();
        let limits = Limits::new(2, 1, Limits::MIN_DB_BYTES).unwrap();
        let mut store = limited(&root, limits);
        NOW.set(1_000);
        let live = store.save(draft("lasting")).unwrap().fields().id.clone();
        let mut brief = draft("fleeting");
        brief.expires_at = Some(Timestamp::from_unix_seconds(1_010).unwrap());
        let id = store.save(brief.clone()).unwrap().fields().id.clone();
        store.update(&id, Revision::FIRST, brief).unwrap();
        let current = Revision::new(2).unwrap();
        let page = Page::default();
        assert!(store.list_expired(None, page).unwrap().items.is_empty());

        NOW.set(1_010);
        let expired = store.list_expired(None, page).unwrap();
        let expected = Expired {
            id: id.clone(),
            revision: current,
            expires_at: Timestamp::from_unix_seconds(1_010).unwrap(),
        };
        assert_eq!(expired.items, [expected]);
        assert_eq!(expired.next_offset, None);
        assert_eq!(store.stats().unwrap().total, 1);
        assert_eq!(store.usage().unwrap().records, 2);
        let full = Some(StorageError::StorageFull);
        assert_eq!(store.save(draft("refused")).err(), full);
        let update = store.update(&live, Revision::FIRST, draft("refused"));
        assert_eq!(update.err(), full);

        let denied = store.purge_expired(&id, current);
        assert_eq!(denied, Err(StorageError::DeletionNotGranted));
        store.grant.allow_permanent_delete = true;
        for (id, revision, error) in [
            (&id, Revision::FIRST, StorageError::RevisionConflict),
            (&live, Revision::FIRST, StorageError::NotFound),
        ] {
            assert_eq!(store.purge_expired(id, revision), Err(error));
        }
        // The ordinary deletion still cannot tell that the record exists.
        assert_eq!(store.delete(&id, current), Err(StorageError::NotFound));

        store.purge_expired(&id, current).unwrap();
        assert!(store.list_expired(None, page).unwrap().items.is_empty());
        let usage = store.usage().unwrap();
        assert_eq!((usage.records, usage.revisions), (1, 0));
        store
            .update(&live, Revision::FIRST, draft("changed"))
            .unwrap();
        store.save(draft("accepted")).unwrap();
        store.check_integrity().unwrap();
    }

    #[test]
    fn stats_and_usage_come_from_one_snapshot() {
        thread_local! {
            static RIVAL: RefCell<Option<Store>> = const { RefCell::new(None) };
        }
        /// Lets another connection save a record in the middle of every read.
        fn contended_time() -> Result<Timestamp, StorageError> {
            RIVAL.with_borrow_mut(|rival| rival.as_mut().unwrap().save(draft("rival")))?;
            fake_time()
        }

        let root = private_dir();
        let mut store = store(&root);
        let directory = platform::private_root(root.path()).join("store");
        let mut rival = Store::open(&directory, store.grant.clone()).unwrap();
        rival.clock = fake_time;
        RIVAL.set(Some(rival));
        store.clock = contended_time;
        for saved in 0..3 {
            let (stats, usage) = store.stats_and_usage().unwrap();
            assert_eq!((stats.total, usage.records), (saved.into(), saved));
        }
        RIVAL.set(None);
    }

    #[test]
    fn interactive_reads_stop_at_the_deadline_and_release_the_handler() {
        let root = private_dir();
        let mut store = store(&root);
        for number in 0..128 {
            store.save(draft(&format!("common {number}"))).unwrap();
        }
        let query = LiteralQuery::parse("common").unwrap();
        for _ in 0..2 {
            store.read_time = Duration::ZERO;
            let stopped = store.search(&query, &Filter::default(), Page::default());
            assert_eq!(stopped.err(), Some(StorageError::Busy));

            // Each of these takes far more steps than one look at the clock.
            let page = Page::new(100, 0).unwrap();
            assert_eq!(
                store.list(&Filter::default(), page).err(),
                Some(StorageError::Busy)
            );
            assert_eq!(store.stats().err(), Some(StorageError::Busy));
            assert_eq!(
                store.titles(&Filter::default(), None).err(),
                Some(StorageError::Busy)
            );
            // Operator recovery must remain available on a slow store.
            assert!(store.stats_and_usage().unwrap().0.total >= 128);
            store.list_expired(None, Page::default()).unwrap();
            store.check_integrity().unwrap();
            store.save(draft("other")).unwrap();
            store.read_time = READ_TIME;
            assert_eq!(
                store.list(&Filter::default(), page).unwrap().items.len(),
                100
            );
            assert!(store.stats().unwrap().total >= 128);
            assert_eq!(matches(&mut store, "common"), 20);
        }
    }
}
