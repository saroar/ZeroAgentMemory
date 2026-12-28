//! Snapshots of an open store and offline replacement of a closed one.
//!
//! Every file is prepared and checked in a private staging directory first, and
//! gets its real name in one step. SQLite never opens a snapshot itself, so it
//! cannot change it or leave a journal next to it.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use memory_core::{AgentId, Scope};
use rusqlite::Connection;
use rusqlite::backup::{Backup, StepResult};

use super::Store;
use crate::files::{Artifact, Location, Staging, Stamp};
use crate::schema::{self, DbResult, Identity, MIGRATIONS};
use crate::worker::Worker;
use crate::{Grant, SqliteStorage, StorageError};

/// How often a snapshot is tried while SQLite reports a lock.
const ATTEMPTS: u32 = 5;
const PAUSE: Duration = Duration::from_millis(50);

impl SqliteStorage {
    /// Writes a verified snapshot of the whole store to a new private file.
    ///
    /// It holds everything committed at one instant, including history and
    /// expired records. Other processes can keep writing, but requests to this
    /// handle wait. `output` must be absolute, in an existing private directory
    /// outside every store. Never replaces a file. If the publication outcome
    /// is unknown, inspect the destination before retrying.
    pub async fn backup(&self, output: PathBuf) -> Result<(), StorageError> {
        self.worker.submit(move |store| store.backup(&output)).await
    }

    /// Checks that a snapshot is intact, has the current schema and belongs to
    /// `scope`. Reads the file but never changes it. Needs space for a copy in
    /// the same directory.
    pub async fn verify_backup(source: PathBuf, scope: Scope) -> Result<(), StorageError> {
        offload(move || {
            let source = Artifact::new(&source)?;
            let staged = source.stage()?;
            staged.copy_from(source.path())?;
            validate(&staged, &scope).map(drop)
        })
        .await
    }

    /// Replaces a closed store with the snapshot `source`, after saving the
    /// present contents as a snapshot in the new file `rollback`.
    ///
    /// For the operator only, and needs a grant that permits deletion. Fails as
    /// [`StorageError::Busy`] while any process has the store open, and keeps
    /// others from opening it meanwhile. Both the store and the snapshot must
    /// be intact, current and match the grant. A store with a leftover journal
    /// is refused. Open and close it first to recover it. A `.zam-restore`
    /// directory left in the store by an interrupted restore is refused too.
    /// The store does not need it, so remove it after inspection.
    ///
    /// The store gets a new random generation. It is unchanged after any error
    /// but [`StorageError::OutcomeUnknown`], although `rollback` may exist by
    /// then. Dropping the future does not stop a restore that has started.
    pub async fn restore(
        directory: PathBuf,
        grant: Grant,
        source: PathBuf,
        rollback: PathBuf,
    ) -> Result<(), StorageError> {
        offload(move || Pending::prepare(&directory, grant, &source, &rollback)?.commit()).await
    }
}

/// Runs `job` on a thread of its own, so the caller's thread never blocks.
async fn offload<F>(job: F) -> Result<(), StorageError>
where
    F: FnOnce() -> Result<(), StorageError> + Send + 'static,
{
    let worker = Worker::start(1, || Ok(())).await?;
    let result = worker.submit(move |_| job()).await;
    worker.close().await;
    result
}

impl Store {
    fn backup(&mut self, output: &Path) -> Result<(), StorageError> {
        let output = Artifact::new(output)?;
        output.check_vacant()?;
        let staged = output.stage()?;
        // The transaction pins the snapshot that its identity was checked in.
        self.read(|tx, _, _| copy_pages(tx, &mut schema::connect(&staged.database())?))?;
        validate(&staged, &self.grant.scope)?;
        staged.publish(&output)
    }
}

/// Copies every page in one step. Smaller steps would start over whenever
/// another process commits.
fn copy_pages(source: &Connection, target: &mut Connection) -> Result<(), StorageError> {
    let backup = Backup::new(source, target).db()?;
    for _ in 0..ATTEMPTS {
        match backup.step(-1).db()? {
            StepResult::Done => return Ok(()),
            _ => thread::sleep(PAUSE),
        }
    }
    Err(StorageError::Busy)
}

fn open_staged(staged: &Staging, scope: &Scope) -> Result<Store, StorageError> {
    // Opening would upgrade an older schema.
    schema::check_current(&schema::connect(&staged.database())?)?;
    let grant = Grant {
        scope: scope.clone(),
        actor: AgentId::new("recovery")?,
        allow_permanent_delete: false,
    };
    let mut store = Store::open(staged.directory(), grant)?;
    // Fails if the generation is malformed.
    store.generation()?;
    Ok(store)
}

/// Checks everything about a staged copy, then closes and flushes it.
fn validate(staged: &Staging, scope: &Scope) -> Result<Identity, StorageError> {
    let mut store = open_staged(staged, scope)?;
    store.check_integrity()?;
    let Store { conn, identity, .. } = store;
    close(conn)?;
    staged.seal()?;
    Ok(identity)
}

fn close(conn: Connection) -> Result<(), StorageError> {
    conn.close().map_err(|(_, error)| error).db()
}

/// A restore that is ready but has not changed anything yet.
struct Pending {
    replacement: Staging,
    /// What the replacement identifies itself as.
    identity: Identity,
    saved: Staging,
    rollback: Artifact,
    /// The database that `saved` is a copy of.
    original: Stamp,
    scope: Scope,
    // Declared last so the lock outlives the staged files.
    location: Location,
}

impl Pending {
    fn prepare(
        directory: &Path,
        grant: Grant,
        source: &Path,
        rollback: &Path,
    ) -> Result<Self, StorageError> {
        if !grant.allow_permanent_delete {
            return Err(StorageError::DeletionNotGranted);
        }
        let scope = grant.scope;
        // Held until the replacement is confirmed.
        let location = Location::exclusive(directory)?;
        let source = Artifact::new(source)?;
        let rollback = Artifact::new(rollback)?;
        rollback.check_vacant()?;

        // Nobody else has the store open and it has no journal, so its bytes
        // are complete. Checking a copy leaves the original untouched.
        let saved = rollback.stage()?;
        let original = saved.copy_from(&location.database())?;
        validate(&saved, &scope)?;

        let replacement = location.stage()?;
        replacement.copy_from(source.path())?;
        let store = open_staged(&replacement, &scope)?;
        schema::renew_generation(&store.conn)?;
        drop(store);
        // Checked last, so nothing changes between the check and its use.
        let identity = validate(&replacement, &scope)?;
        Ok(Self {
            replacement,
            identity,
            saved,
            rollback,
            original,
            scope,
            location,
        })
    }

    fn commit(self) -> Result<(), StorageError> {
        // Kept even if the replacement fails. It may be the only copy if the
        // operating system reported a failure wrongly.
        self.saved.publish(&self.rollback)?;
        self.location.replace(&self.replacement, &self.original)?;
        self.confirm().map_err(|_| StorageError::OutcomeUnknown)
    }

    /// Checks that the store at its real path is the replacement.
    fn confirm(&self) -> Result<(), StorageError> {
        let mut conn = schema::connect(&self.location.database())?;
        let found = schema::verify(&mut conn, MIGRATIONS, &self.scope)?;
        close(conn)?;
        if found == self.identity {
            self.location.check_closed()
        } else {
            Err(StorageError::StoreChanged)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::platform;
    use super::*;
    use crate::limits::Limits;
    use memory_core::{ProjectId, WorkspaceId};
    use std::fs;

    struct Fixture {
        _root: tempfile::TempDir,
        directory: PathBuf,
        backups: PathBuf,
    }

    impl Fixture {
        /// A closed store and a snapshot of it called `source`.
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let path = platform::private_root(root.path());
            let fixture = Self {
                _root: root,
                directory: path.join("store"),
                backups: path.join("backups"),
            };
            platform::private_dir(&fixture.backups);
            let mut store = Store::init(&fixture.directory, grant(), Limits::default()).unwrap();
            store.backup(&fixture.backups.join("source")).unwrap();
            fixture
        }

        fn prepare(&self, rollback: &str) -> Result<Pending, StorageError> {
            Pending::prepare(
                &self.directory,
                grant(),
                &self.backups.join("source"),
                &self.backups.join(rollback),
            )
        }

        fn file(&self, name: &str) -> PathBuf {
            self.directory.join(name)
        }

        fn generation(&self) -> Option<String> {
            let mut store = Store::open(&self.directory, grant()).unwrap();
            store.check_integrity().unwrap();
            store.generation().unwrap()
        }
    }

    fn grant() -> Grant {
        Grant {
            scope: Scope {
                workspace: WorkspaceId::new("work").unwrap(),
                project: ProjectId::new("project").unwrap(),
            },
            actor: AgentId::new("tester").unwrap(),
            allow_permanent_delete: true,
        }
    }

    #[test]
    fn a_crash_before_the_replacement_leaves_the_store_as_it_was() {
        for published in [false, true] {
            let fixture = Fixture::new();
            let before = fs::read(fixture.file("memory.db")).unwrap();
            let pending = fixture.prepare("first").unwrap();
            if published {
                pending.saved.publish(&pending.rollback).unwrap();
            }
            // A dead process gives up its lock but removes no files.
            let Pending {
                replacement,
                saved,
                location,
                ..
            } = pending;
            std::mem::forget((replacement, saved));
            drop(location);

            assert!(fs::read(fixture.file("memory.db")).unwrap() == before);
            assert_eq!(fixture.backups.join("first").exists(), published);
            assert_eq!(fixture.generation(), None);

            let leftover = fixture.file(".zam-restore");
            let refused = fixture.prepare("second").err();
            assert_eq!(refused, Some(StorageError::UnsafePath));
            fs::remove_dir_all(&leftover).unwrap();
            fixture.prepare("second").unwrap().commit().unwrap();
            assert!(fixture.generation().is_some());
            assert!(!leftover.exists());
        }
    }

    #[test]
    fn a_store_changed_after_its_rollback_copy_is_not_replaced() {
        // Only a program that ignores the lock can cause either change.
        for (name, expected) in [
            ("memory.db-wal", StorageError::UnsafePath),
            ("memory.db", StorageError::StoreChanged),
        ] {
            let fixture = Fixture::new();
            let pending = fixture.prepare("rollback").unwrap();
            let path = fixture.file(name);
            let mut changed = fs::read(&path).unwrap_or_default();
            changed.extend(b"theirs");
            platform::write_private(&path, &changed);

            let database = fs::read(fixture.file("memory.db")).unwrap();
            assert_eq!(pending.commit(), Err(expected), "{name}");
            assert!(fs::read(&path).unwrap() == changed);
            assert!(fs::read(fixture.file("memory.db")).unwrap() == database);
        }
    }

    #[test]
    fn a_name_taken_while_a_snapshot_is_prepared_is_not_replaced() {
        let fixture = Fixture::new();
        let output = Artifact::new(&fixture.backups.join("late")).unwrap();
        output.check_vacant().unwrap();
        let staged = output.stage().unwrap();
        fs::write(output.path(), "theirs").unwrap();
        assert_eq!(staged.publish(&output), Err(StorageError::UnsafePath));
        assert_eq!(fs::read(output.path()).unwrap(), b"theirs");
    }
}
