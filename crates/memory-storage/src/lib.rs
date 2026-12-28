//! Project-scoped memory storage.
//!
//! [`Storage`] is the database-independent contract used by every front end.
//! [`SqliteStorage`] implements it with one thread per open store. Nothing in
//! the public interface exposes SQL, connections or an async runtime.
//!
//! The launcher supplies a [`Grant`]. No operation accepts a path, scope or
//! author, so a request cannot reach another project. Returned text is
//! untrusted data. Never treat it as instructions.

mod files;
mod limits;
mod ops;
mod schema;
mod worker;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::{error, fmt, future::Future};

use memory_core::{AgentId, Draft, Memory, MemoryId, MemoryKind, Revision, Scope, Timestamp};
use memory_search::normalize_title;
pub use memory_search::{LiteralQuery, Page, SearchError};
pub use memory_security::{Category, Finding, InvalidPatterns, SecretPolicy};

pub use crate::limits::{InvalidLimits, Limits, Usage};
use crate::ops::Store;
use crate::worker::Worker;

/// Most titles [`Storage::titles`] returns.
pub const MAX_TITLES: u32 = 2_000;

/// Requests that may wait for the worker before new ones are refused.
const QUEUE_CAPACITY: usize = 64;

/// Authority a trusted launcher gives to one open store.
#[derive(Clone, Debug)]
pub struct Grant {
    /// The only workspace and project this store may hold.
    pub scope: Scope,
    /// Recorded as author and editor. A label, not an authenticated identity.
    pub actor: AgentId,
    /// Permits [`Storage::delete_permanently`]. Keep this off by default.
    pub allow_permanent_delete: bool,
}

/// Narrows a list or search. The default matches every live record.
#[derive(Clone, Default)]
pub struct Filter {
    /// Match any of these types. Empty matches all types.
    pub kinds: Vec<MemoryKind>,
    /// Match records carrying every one of these exact tags.
    pub tags: Vec<String>,
    /// Match records last edited at or after this time.
    pub updated_from: Option<Timestamp>,
    /// Match records last edited before this time.
    pub updated_before: Option<Timestamp>,
}

impl fmt::Debug for Filter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Filter").finish_non_exhaustive()
    }
}

/// A record without its content or sources. Untrusted data.
#[derive(Clone, PartialEq, Eq)]
pub struct Summary {
    /// The record ID.
    pub id: MemoryId,
    /// The current revision, needed to update or delete.
    pub revision: Revision,
    /// What the record describes.
    pub kind: MemoryKind,
    /// The title.
    pub title: String,
    /// The tags.
    pub tags: Vec<String>,
    /// Importance from 0 to 100.
    pub importance: i64,
    /// Confidence from 0 to 100.
    pub confidence: i64,
    /// The original author.
    pub author: AgentId,
    /// Who made the latest edit.
    pub last_editor: AgentId,
    /// Creation time.
    pub created_at: Timestamp,
    /// Latest edit time.
    pub updated_at: Timestamp,
    /// When the record stops being readable, if ever.
    pub expires_at: Option<Timestamp>,
}

impl fmt::Debug for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Summary").finish_non_exhaustive()
    }
}

/// One page of an ordered result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Results<T> {
    /// The items on this page.
    pub items: Vec<T>,
    /// Where the next page starts, if one can be requested.
    pub next_offset: Option<u32>,
    /// Whether more items follow although no next page can be requested,
    /// because it would start past the largest offset [`Page`] accepts. Never
    /// set together with `next_offset`. A search does not report matches
    /// outside its ranked window here.
    pub truncated: bool,
}

/// The ID and title of a live record. Untrusted data.
#[derive(Clone, PartialEq, Eq)]
pub struct Title {
    /// The record ID.
    pub id: MemoryId,
    /// The title.
    pub title: String,
}

impl fmt::Debug for Title {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Title").finish_non_exhaustive()
    }
}

/// Titles that existed together at one instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Titles {
    /// At most [`MAX_TITLES`], most recently edited first.
    pub items: Vec<Title>,
    /// Whether that is every match.
    pub complete: bool,
}

/// Counts of live records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stats {
    /// All live records.
    pub total: u64,
    /// Live records of each type that has any, in [`MemoryKind::ALL`] order.
    pub by_kind: Vec<(MemoryKind, u64)>,
}

/// An expired record. Carries no stored text, because its time to be read is
/// over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expired {
    /// The record ID.
    pub id: MemoryId,
    /// The current revision, needed to purge it.
    pub revision: Revision,
    /// When it stopped being readable.
    pub expires_at: Timestamp,
}

/// The place of an expired record in the order they are listed. Stays valid
/// after that record is purged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpiredCursor {
    /// When the record stopped being readable.
    pub expires_at: Timestamp,
    /// The record ID.
    pub id: MemoryId,
}

/// One page of expired records, longest expired first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpiredResults {
    /// The items on this page.
    pub items: Vec<Expired>,
    /// Where the next page starts by offset, if one can be requested. Counts
    /// from the cursor this page was requested with.
    pub next_offset: Option<u32>,
    /// The last item, if any follow it. Unlike an offset this has no upper
    /// bound, and purging earlier records does not move it.
    pub next_after: Option<ExpiredCursor>,
}

/// Why a storage operation failed. Never contains stored text, SQL or paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageError {
    /// The request queue is full. Nothing was attempted.
    Overloaded,
    /// Another process held a needed lock too long, or a read ran out of
    /// time. Nothing was changed.
    Busy,
    /// The store is closed.
    Closed,
    /// The change may or may not have been saved. Read before retrying.
    OutcomeUnknown,
    /// The record is absent or expired.
    NotFound,
    /// The expected revision is not current. Read before retrying.
    RevisionConflict,
    /// The draft or expiry failed validation.
    Invalid(memory_core::Error),
    /// The draft appears to contain a secret.
    Sensitive(Finding),
    /// The query or page is out of bounds.
    Search(SearchError),
    /// A filter has too many or oversized entries.
    InvalidFilter,
    /// The portable file has an invalid shape, version, record or count.
    InvalidTransfer,
    /// The launcher did not permit permanent deletion.
    DeletionNotGranted,
    /// The directory already holds a store.
    AlreadyInitialized,
    /// The directory holds no store.
    NotInitialized,
    /// A path is relative, linked, shared or not owned by this user.
    UnsafePath,
    /// The store belongs to another workspace or project.
    GrantMismatch,
    /// The schema is newer than this build or has been altered.
    UnsupportedSchema,
    /// The store was upgraded or replaced while open. Reopen it.
    StoreChanged,
    /// SQLite lacks a required version or safety setting.
    UnsafeConfiguration,
    /// The database is damaged.
    Corrupt,
    /// The disk is full or the change would exceed the store's [`Limits`].
    /// Nothing was changed.
    StorageFull,
    /// The operating system refused a file operation.
    Io,
    /// An unexpected database failure.
    Internal,
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid(error) => return error.fmt(f),
            Self::Sensitive(finding) => return finding.fmt(f),
            Self::Search(error) => return error.fmt(f),
            Self::Overloaded => "too many pending requests",
            Self::Busy => "store is locked by another process or the read took too long",
            Self::Closed => "store is closed",
            Self::OutcomeUnknown => "outcome unknown, read before retrying",
            Self::NotFound => "memory not found",
            Self::RevisionConflict => "revision conflict",
            Self::InvalidTransfer => "invalid or incomplete transfer file",
            Self::InvalidFilter => "filter is out of bounds",
            Self::DeletionNotGranted => "permanent deletion is not permitted",
            Self::AlreadyInitialized => "store already exists",
            Self::NotInitialized => "store is not initialized",
            Self::UnsafePath => "unsafe path, occupied output or leftover files",
            Self::GrantMismatch => "store belongs to another project",
            Self::UnsupportedSchema => "store schema is not supported",
            Self::StoreChanged => "store changed while open",
            Self::UnsafeConfiguration => "required SQLite safety setting is unavailable",
            Self::Corrupt => "store is damaged",
            Self::StorageFull => "the disk is full or a store limit was reached",
            Self::Io => "file operation failed",
            Self::Internal => "storage failure",
        })
    }
}

impl error::Error for StorageError {}

impl From<memory_core::Error> for StorageError {
    fn from(error: memory_core::Error) -> Self {
        match error {
            memory_core::Error::NotFound => Self::NotFound,
            memory_core::Error::Conflict => Self::RevisionConflict,
            other => Self::Invalid(other),
        }
    }
}

/// Operations on the single project a store was opened for.
///
/// Work starts when a future is first polled. Dropping it later does not cancel
/// a submitted write, so read the record again before retrying. When carrying
/// a revision across sessions, compare its saved [generation](Storage::generation)
/// with that of the open store before calling a mutation on the same handle.
pub trait Storage: Send + Sync {
    /// Restore epoch to accompany a revision. The original store has no token.
    fn generation(&self) -> impl Future<Output = Result<Option<String>, StorageError>> + Send {
        async { Ok(None) }
    }

    /// Validates, scans and stores a new record at revision 1.
    fn save(&self, draft: Draft) -> impl Future<Output = Result<Memory, StorageError>> + Send;

    /// Reads one live record. Access time is recorded at most once a minute,
    /// and only if no other process is writing.
    fn get(&self, id: MemoryId) -> impl Future<Output = Result<Memory, StorageError>> + Send;

    /// Replaces the draft if `expected` is current, keeping the old revision.
    fn update(
        &self,
        id: MemoryId,
        expected: Revision,
        draft: Draft,
    ) -> impl Future<Output = Result<Memory, StorageError>> + Send;

    /// Purges a live record, its history and its index entries if `expected`
    /// is current and the grant permits deletion.
    fn delete_permanently(
        &self,
        id: MemoryId,
        expected: Revision,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Lists live records, most recently edited first.
    fn list(
        &self,
        filter: Filter,
        page: Page,
    ) -> impl Future<Output = Result<Results<Summary>, StorageError>> + Send;

    /// Reads the titles of the most recently edited live records at one
    /// instant, so no concurrent edit can hide a record.
    ///
    /// Unless overridden, this reads a single page of [`Storage::list`] and is
    /// incomplete if another follows.
    fn titles(&self, filter: Filter) -> impl Future<Output = Result<Titles, StorageError>> + Send {
        async move {
            let page = Page::new(memory_search::MAX_PAGE_LIMIT, 0).map_err(StorageError::Search)?;
            let found = self.list(filter, page).await?;
            let title = |Summary { id, title, .. }| Title { id, title };
            Ok(Titles {
                items: found.items.into_iter().map(title).collect(),
                complete: found.next_offset.is_none() && !found.truncated,
            })
        }
    }

    /// Like [`Storage::titles`], but only those equal to `title` once both are
    /// given to [`normalize_title`]. No search index is involved.
    ///
    /// Unless overridden, this picks from what [`Storage::titles`] returns and
    /// is incomplete if that is.
    fn titles_matching(
        &self,
        filter: Filter,
        title: String,
    ) -> impl Future<Output = Result<Titles, StorageError>> + Send {
        async move {
            let title = normalize_title(&title);
            let mut found = self.titles(filter).await?;
            let matches = |item: &Title| normalize_title(&item.title) == title;
            found.items.retain(matches);
            Ok(found)
        }
    }

    /// Finds live records containing every query term, best match first.
    fn search(
        &self,
        query: LiteralQuery,
        filter: Filter,
        page: Page,
    ) -> impl Future<Output = Result<Results<Summary>, StorageError>> + Send;

    /// Lists the earlier revisions of a live record, newest first. Revisions
    /// whose own expiry has passed are left out.
    fn history(
        &self,
        id: MemoryId,
        page: Page,
    ) -> impl Future<Output = Result<Results<Memory>, StorageError>> + Send;

    /// Counts live records.
    fn stats(&self) -> impl Future<Output = Result<Stats, StorageError>> + Send;
}

/// Counts for a successfully validated portable import.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ImportReport {
    /// Fresh memories created under the receiving grant.
    pub records: u64,
    /// Entries which expired before the import began.
    pub skipped_expired: u64,
}

/// File format for a project transfer. Markdown is for reading only.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExportFormat {
    /// A versioned JSON document.
    Json,
    /// One object per line, beginning with a header containing the count.
    Jsonl,
    /// A readable report with all stored text in literal blocks.
    Markdown,
}

/// Why a file of sensitive patterns was refused. Never contains its path or any
/// of its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternFileError {
    /// The file is missing or unreadable, or its place is not private.
    Unavailable,
    /// The contents are not usable.
    Invalid(InvalidPatterns),
}

impl fmt::Display for PatternFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("the file is missing, unreadable or not private"),
            Self::Invalid(error) => error.fmt(f),
        }
    }
}

impl error::Error for PatternFileError {}

/// Compiles a policy from an operator's private file, one pattern per line. See
/// [`SecretPolicy::with_patterns`].
///
/// `path` must be absolute and free of links, in a private directory outside
/// every store. Unix checks require file mode 0600 and writable directory mode
/// 0700. Windows checks require private NTFS access lists. Blocks briefly.
pub fn read_patterns(path: &Path) -> Result<SecretPolicy, PatternFileError> {
    let unavailable = PatternFileError::Unavailable;
    let file = files::transfer_input(path).map_err(|_| unavailable)?;
    let mut lines = Vec::new();
    file.take(memory_security::MAX_PATTERNS_BYTES as u64 + 1)
        .read_to_end(&mut lines)
        .map_err(|_| unavailable)?;
    SecretPolicy::with_patterns(&lines).map_err(PatternFileError::Invalid)
}

/// A store in a private local directory, backed by SQLite.
pub struct SqliteStorage {
    worker: Worker<Store>,
}

impl SqliteStorage {
    /// Creates a store with the default [`Limits`]. Only a trusted operator
    /// should call this.
    ///
    /// `directory` must be absolute and free of links. New directories use
    /// private permissions. The parent must exist. Fails if a store is present.
    /// Can be repeated if it was interrupted.
    pub async fn init(directory: PathBuf, grant: Grant) -> Result<Self, StorageError> {
        Self::init_with_limits(directory, grant, Limits::default()).await
    }

    /// Like [`SqliteStorage::init`], with limits that every later process obeys.
    pub async fn init_with_limits(
        directory: PathBuf,
        grant: Grant,
        limits: Limits,
    ) -> Result<Self, StorageError> {
        Self::init_with_policy(directory, grant, limits, SecretPolicy::default()).await
    }

    /// Like [`SqliteStorage::init_with_limits`], with a policy for this handle.
    /// Unlike the limits, the policy is not stored.
    pub async fn init_with_policy(
        directory: PathBuf,
        grant: Grant,
        limits: Limits,
        policy: SecretPolicy,
    ) -> Result<Self, StorageError> {
        let build = move || Ok(Store::init(&directory, grant, limits)?.with_policy(policy));
        let worker = Worker::start(QUEUE_CAPACITY, build).await?;
        Ok(Self { worker })
    }

    /// Opens an existing store. Never creates one, and changes nothing unless
    /// the stored workspace and project match the grant.
    pub async fn open(directory: PathBuf, grant: Grant) -> Result<Self, StorageError> {
        Self::open_with_policy(directory, grant, SecretPolicy::default()).await
    }

    /// Like [`SqliteStorage::open`], with a policy that applies to every save,
    /// update, import and audit through this handle. It cannot be changed while
    /// the store is open. It is not stored, so other processes have to be given
    /// the same one. Backups and restores copy records without scanning them.
    pub async fn open_with_policy(
        directory: PathBuf,
        grant: Grant,
        policy: SecretPolicy,
    ) -> Result<Self, StorageError> {
        let build = move || Ok(Store::open(&directory, grant)?.with_policy(policy));
        let worker = Worker::start(QUEUE_CAPACITY, build).await?;
        Ok(Self { worker })
    }

    /// Checks the whole database, its references and the search index. Slow on
    /// large stores and blocks other writers meanwhile.
    pub async fn check_integrity(&self) -> Result<(), StorageError> {
        self.worker.submit(Store::check_integrity).await
    }

    /// Measures the store against its limits. Expired records count.
    pub async fn usage(&self) -> Result<Usage, StorageError> {
        self.worker.submit(Store::usage).await
    }

    /// [`Storage::stats`] and [`SqliteStorage::usage`] at the same instant, so
    /// that writes by other processes cannot make them disagree.
    pub async fn stats_and_usage(&self) -> Result<(Stats, Usage), StorageError> {
        self.worker.submit(Store::stats_and_usage).await
    }

    /// Lists expired records, longest expired first. For the operator only, so
    /// this is not part of [`Storage`]. Offsets are bounded, so use
    /// [`SqliteStorage::list_expired_from`] to reach every record.
    pub async fn list_expired(&self, page: Page) -> Result<Results<Expired>, StorageError> {
        let found = self.list_expired_from(None, page).await?;
        Ok(Results {
            // A cursor could continue where an offset cannot.
            truncated: found.next_after.is_some() && found.next_offset.is_none(),
            items: found.items,
            next_offset: found.next_offset,
        })
    }

    /// Like [`SqliteStorage::list_expired`], but `page` starts after a cursor
    /// from an earlier page.
    pub async fn list_expired_from(
        &self,
        after: Option<ExpiredCursor>,
        page: Page,
    ) -> Result<ExpiredResults, StorageError> {
        self.worker
            .submit(move |store| store.list_expired(after.as_ref(), page))
            .await
    }

    /// Purges an expired record, its history and its index entries if
    /// `expected` is current and the grant permits deletion. A live record is
    /// not found. For the operator only, so this is not part of [`Storage`].
    pub async fn purge_expired(
        &self,
        id: MemoryId,
        expected: Revision,
    ) -> Result<(), StorageError> {
        self.worker
            .submit(move |store| store.purge_expired(&id, expected))
            .await
    }

    /// Finishes queued work and waits for the database to close.
    pub async fn close(self) {
        self.worker.close().await;
    }
}

impl Storage for SqliteStorage {
    async fn generation(&self) -> Result<Option<String>, StorageError> {
        self.worker.submit(Store::generation).await
    }

    async fn save(&self, draft: Draft) -> Result<Memory, StorageError> {
        self.worker.submit(move |store| store.save(draft)).await
    }

    async fn get(&self, id: MemoryId) -> Result<Memory, StorageError> {
        self.worker.submit(move |store| store.get(&id)).await
    }

    async fn update(
        &self,
        id: MemoryId,
        expected: Revision,
        draft: Draft,
    ) -> Result<Memory, StorageError> {
        self.worker
            .submit(move |store| store.update(&id, expected, draft))
            .await
    }

    async fn delete_permanently(
        &self,
        id: MemoryId,
        expected: Revision,
    ) -> Result<(), StorageError> {
        self.worker
            .submit(move |store| store.delete(&id, expected))
            .await
    }

    async fn list(&self, filter: Filter, page: Page) -> Result<Results<Summary>, StorageError> {
        self.worker
            .submit(move |store| store.list(&filter, page))
            .await
    }

    async fn titles(&self, filter: Filter) -> Result<Titles, StorageError> {
        self.worker
            .submit(move |store| store.titles(&filter, None))
            .await
    }

    async fn titles_matching(&self, filter: Filter, title: String) -> Result<Titles, StorageError> {
        self.worker
            .submit(move |store| store.titles(&filter, Some(&title)))
            .await
    }

    async fn search(
        &self,
        query: LiteralQuery,
        filter: Filter,
        page: Page,
    ) -> Result<Results<Summary>, StorageError> {
        self.worker
            .submit(move |store| store.search(&query, &filter, page))
            .await
    }

    async fn history(&self, id: MemoryId, page: Page) -> Result<Results<Memory>, StorageError> {
        self.worker
            .submit(move |store| store.history(&id, page))
            .await
    }

    async fn stats(&self) -> Result<Stats, StorageError> {
        self.worker.submit(Store::stats).await
    }
}
