//! Exercises backup, verification and offline restore on real files with
//! synthetic records.

mod platform;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use memory_core::{
    AgentId, Draft, Memory, MemoryId, MemoryKind, ProjectId, Revision, Scope, WorkspaceId,
};
use memory_storage::{Grant, Page, SqliteStorage, Storage, StorageError};
use platform::{private_dir, write_private};
use rusqlite::Connection;
use tempfile::TempDir;

const SIDECARS: [&str; 3] = ["memory.db-wal", "memory.db-shm", "memory.db-journal"];

struct Fixture {
    _root: TempDir,
    root: PathBuf,
    store: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = platform::private_root(root.path());
        private_dir(&path.join("backups"));
        Self {
            _root: root,
            store: path.join("store"),
            root: path,
        }
    }

    /// A path in the private directory for snapshots.
    fn backup(&self, name: &str) -> PathBuf {
        self.root.join("backups").join(name)
    }

    async fn init(&self) -> SqliteStorage {
        SqliteStorage::init(self.store.clone(), grant("alpha"))
            .await
            .unwrap()
    }

    async fn open(&self) -> Result<SqliteStorage, StorageError> {
        SqliteStorage::open(self.store.clone(), grant("alpha")).await
    }

    async fn restore(&self, source: &str, rollback: &str) -> Result<(), StorageError> {
        self.restore_paths(self.backup(source), self.backup(rollback))
            .await
    }

    async fn restore_paths(&self, source: PathBuf, rollback: PathBuf) -> Result<(), StorageError> {
        SqliteStorage::restore(self.store.clone(), grant("alpha"), source, rollback).await
    }

    /// A closed store whose record was edited after the snapshot `old`.
    async fn edited(&self) -> Memory {
        let store = self.init().await;
        let saved = store.save(draft("Plan", "original")).await.unwrap();
        store.backup(self.backup("old")).await.unwrap();
        store
            .update(id(&saved), Revision::FIRST, draft("Plan", "edited"))
            .await
            .unwrap();
        store.close().await;
        saved
    }
}

fn grant(project: &str) -> Grant {
    Grant {
        scope: Scope {
            workspace: WorkspaceId::new("work").unwrap(),
            project: ProjectId::new(project).unwrap(),
        },
        actor: AgentId::new("tester").unwrap(),
        allow_permanent_delete: true,
    }
}

fn draft(title: &str, content: &str) -> Draft {
    Draft {
        kind: MemoryKind::ProjectConvention,
        title: title.into(),
        content: content.into(),
        tags: vec!["shared".into()],
        sources: Vec::new(),
        importance: 50,
        confidence: 80,
        expires_at: None,
    }
}

fn id(memory: &Memory) -> MemoryId {
    memory.fields().id.clone()
}

/// Every file below `directory` with its contents, and every link with its
/// target. Links are not followed, because one may lead back here.
fn files(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            found.extend(files(&path));
        } else {
            let contents = match fs::read_link(&path) {
                Ok(target) => target.into_os_string().into_encoded_bytes(),
                Err(_) => fs::read(&path).unwrap_or_default(),
            };
            found.insert(path, contents);
        }
    }
    found
}

/// What verification must not change about a file besides its contents.
fn identity(path: &Path) -> impl PartialEq + std::fmt::Debug {
    let modified = fs::metadata(path).unwrap().modified().unwrap();
    (platform::identity(path), modified)
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Reads one value from a copy, because opening a file changes it.
fn query<T: rusqlite::types::FromSql>(database: &Path, sql: &str) -> T {
    let scratch = tempfile::tempdir().unwrap();
    let copy = scratch.path().join("copy.db");
    fs::copy(database, &copy).unwrap();
    let conn = Connection::open(copy).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn generation(database: &Path) -> String {
    query(database, "SELECT generation FROM store_meta")
}

async fn verify(path: PathBuf) -> Result<(), StorageError> {
    SqliteStorage::verify_backup(path, grant("alpha").scope).await
}

#[tokio::test]
async fn a_backup_is_one_private_file_that_verification_leaves_alone() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let saved = store.save(draft("Kept", "first")).await.unwrap();
    store
        .update(id(&saved), Revision::FIRST, draft("Kept", "second"))
        .await
        .unwrap();
    let live = fixture.store.join("memory.db");
    // The commits are still only in the log, where a plain copy misses them.
    assert!(fs::metadata(live.with_extension("db-wal")).unwrap().len() > 0);

    let output = fixture.backup("snapshot.db");
    store.backup(output.clone()).await.unwrap();
    platform::assert_private(&[&output]);
    let made = identity(&output);
    assert_eq!(names(&fixture.root.join("backups")), ["snapshot.db"]);

    let before = files(&fixture.root.join("backups"));
    verify(output.clone()).await.unwrap();
    let other = SqliteStorage::verify_backup(output.clone(), grant("beta").scope).await;
    assert_eq!(other, Err(StorageError::GrantMismatch));
    assert!(files(&fixture.root.join("backups")) == before);
    assert_eq!(identity(&output), made);

    let revisions = "SELECT COUNT(*) FROM memory_revisions";
    assert_eq!(query::<i64>(&output, revisions), 1);
    assert_eq!(
        query::<String>(&output, "SELECT content FROM memories"),
        "second"
    );
    // The store is unaffected and can be backed up again elsewhere.
    store.save(draft("Later", "text")).await.unwrap();
    store.backup(fixture.backup("later.db")).await.unwrap();
    store.check_integrity().await.unwrap();
}

#[tokio::test]
async fn backups_are_consistent_while_another_connection_writes() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let writer = fixture.open().await.unwrap();
    let (begun, finished, done) = (Cell::new(0), Cell::new(0), Cell::new(false));
    let write = async {
        while !done.get() {
            begun.set(begun.get() + 1);
            let saved = writer.save(draft("Record", "text")).await.unwrap();
            writer
                .update(id(&saved), Revision::FIRST, draft("Record", "changed"))
                .await
                .unwrap();
            finished.set(finished.get() + 1);
        }
    };
    let back_up = async {
        let mut taken: Vec<(PathBuf, i64, i64)> = Vec::new();
        // Both sides must overlap, so also wait for the writer to progress.
        while taken.len() < 5 || finished.get() < 5 {
            let output = fixture.backup(&format!("{}.db", taken.len()));
            let least = finished.get();
            store.backup(output.clone()).await.unwrap();
            taken.push((output, least, begun.get()));
        }
        done.set(true);
        taken
    };
    let ((), taken) = tokio::join!(write, back_up);
    for (output, least, most) in taken {
        verify(output.clone()).await.unwrap();
        let records: i64 = query(&output, "SELECT COUNT(*) FROM memories");
        assert!(
            (least..=most).contains(&records),
            "{least} {records} {most}"
        );
        let revisions: i64 = query(&output, "SELECT COUNT(*) FROM memory_revisions");
        // Saved but not yet updated is the only state in between.
        assert!((records - 1..=records).contains(&revisions));
    }
}

#[tokio::test]
async fn restore_brings_back_a_snapshot_and_keeps_what_it_replaced() {
    let fixture = Fixture::new();
    let live = fixture.store.join("memory.db");
    let saved = fixture.edited().await;
    let source = fs::read(fixture.backup("old")).unwrap();
    let replaced = fs::read(&live).unwrap();
    let lock = platform::identity(&fixture.store.join("memory.lock"));
    let mut generations = vec![generation(&fixture.backup("old"))];

    // The same snapshot twice, then the state before the first restore.
    for (source, rollback, revision) in [
        ("old", "before", 1),
        ("old", "between", 1),
        ("before", "after", 2),
    ] {
        fixture.restore(source, rollback).await.unwrap();
        assert_eq!(names(&fixture.store), ["memory.db", "memory.lock"]);
        verify(fixture.backup(rollback)).await.unwrap();
        generations.push(generation(&live));

        let store = fixture.open().await.unwrap();
        let read = store.get(id(&saved)).await.unwrap();
        assert_eq!(read.fields().revision.get(), revision);
        let history = store.history(id(&saved), Page::default()).await.unwrap();
        assert_eq!(history.items.len() as i64, revision - 1);
        store.check_integrity().await.unwrap();
        store.save(draft("New", "writable")).await.unwrap();
        store.close().await;
    }
    assert!(fs::read(fixture.backup("old")).unwrap() == source);
    // The rollback file is exactly the database that was replaced.
    assert!(fs::read(fixture.backup("before")).unwrap() == replaced);

    for restored in &generations[1..] {
        let random = restored.strip_prefix("restored-").unwrap();
        assert_eq!(random.len(), 32);
        assert!(
            random
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_eq!(random.as_bytes()[12], b'4', "not a version 4 UUID");
    }
    generations.sort();
    generations.dedup();
    assert_eq!(generations.len(), 4);

    // Every process must keep meeting at the same lock.
    let after = platform::identity(&fixture.store.join("memory.lock"));
    assert_eq!(after, lock);
    platform::assert_private(&[&live]);
}

#[tokio::test]
async fn unsafe_snapshot_paths_are_refused_in_every_role() {
    let fixture = Fixture::new();
    fixture.edited().await;
    let good = fs::read(fixture.backup("old")).unwrap();
    let nested = fixture.store.join("nested");
    let public = fixture.root.join("public");
    private_dir(&nested);
    fs::create_dir(&public).unwrap();
    platform::share(&public, 0o755);
    platform::link_dir(&fixture.root.join("backups"), &fixture.root.join("link"));
    write_private(&fixture.backup("stale-journal"), "old");
    let before = files(&fixture.root);

    let unsafe_path = Err(StorageError::UnsafePath);
    for path in [
        PathBuf::from("relative"),
        fixture.store.join("snapshot"),
        nested.join("snapshot"),
        public.join("snapshot"),
        fixture.root.join("link/snapshot"),
        fixture.root.join("backups/../backups/snapshot"),
        fixture.backup("snapshot-wal"),
        fixture.backup("snapshot-SHM"),
        fixture.backup("MEMORY.LOCK"),
        fixture.backup("Memory.Db"),
        // SQLite would apply the journal next to it.
        fixture.backup("stale"),
    ] {
        let store = fixture.open().await.unwrap();
        assert_eq!(store.backup(path.clone()).await, unsafe_path, "{path:?}");
        store.close().await;
        let rollback = fixture.restore_paths(fixture.backup("old"), path.clone());
        assert_eq!(rollback.await, unsafe_path, "{path:?}");
        assert!(files(&fixture.root) == before, "{path:?}");

        // As a source, even a good snapshot is refused there.
        if path.is_absolute() {
            write_private(&path, &good);
        }
        assert_eq!(verify(path.clone()).await, unsafe_path, "{path:?}");
        let source = fixture.restore_paths(path.clone(), fixture.backup("rollback"));
        assert_eq!(source.await, unsafe_path, "{path:?}");
        if path.is_absolute() {
            fs::remove_file(&path).unwrap();
        }
        assert!(files(&fixture.root) == before, "{path:?}");
    }
}

#[tokio::test]
async fn existing_names_are_never_replaced_and_links_are_never_followed() {
    let fixture = Fixture::new();
    fixture.edited().await;
    let good = fs::read(fixture.backup("old")).unwrap();
    write_private(&fixture.backup("original"), &good);
    fs::hard_link(fixture.backup("original"), fixture.backup("hard")).unwrap();
    platform::link(&fixture.backup("old"), &fixture.backup("soft"));
    platform::link(&fixture.backup("nowhere"), &fixture.backup("dangling"));
    write_private(&fixture.backup("readable"), &good);
    platform::share(&fixture.backup("readable"), 0o640);
    private_dir(&fixture.backup("directory"));
    let before = files(&fixture.root);

    let unsafe_path = Err(StorageError::UnsafePath);
    for name in ["hard", "soft", "dangling", "readable", "directory", "old"] {
        let store = fixture.open().await.unwrap();
        let output = store.backup(fixture.backup(name)).await;
        assert_eq!(output, unsafe_path, "{name}");
        store.close().await;
        assert_eq!(fixture.restore("old", name).await, unsafe_path, "{name}");
        if name != "old" {
            assert_eq!(verify(fixture.backup(name)).await, unsafe_path, "{name}");
            let source = fixture.restore(name, "rollback").await;
            assert_eq!(source, unsafe_path, "{name}");
        }
        assert!(files(&fixture.root) == before, "{name}");
    }
    assert!(!fixture.backup("nowhere").exists());
    assert_eq!(verify(fixture.backup("none")).await, Err(StorageError::Io));
}

#[tokio::test]
async fn damaged_or_foreign_snapshots_never_reach_the_store() {
    let fixture = Fixture::new();
    fixture.edited().await;
    let good = fs::read(fixture.backup("old")).unwrap();
    let bad = fixture.backup("bad");
    let store = files(&fixture.store);

    let mut snapshots = Vec::new();
    for (sql, expected) in [
        ("PRAGMA user_version = 1", StorageError::UnsupportedSchema),
        ("PRAGMA user_version = 2", StorageError::UnsupportedSchema),
        ("PRAGMA user_version = 4", StorageError::UnsupportedSchema),
        ("PRAGMA application_id = 7", StorageError::UnsupportedSchema),
        (
            "CREATE TRIGGER t AFTER INSERT ON memories BEGIN DELETE FROM memories; END",
            StorageError::UnsupportedSchema,
        ),
        (
            "UPDATE store_meta SET project_id = 'beta'",
            StorageError::GrantMismatch,
        ),
        (
            "UPDATE store_meta SET workspace_id = 'elsewhere'",
            StorageError::GrantMismatch,
        ),
        (
            "UPDATE store_meta SET generation = 'mine'",
            StorageError::Corrupt,
        ),
        ("UPDATE store_limits SET records = 0", StorageError::Corrupt),
        (
            "UPDATE memories SET revision = revision + 1",
            StorageError::Corrupt,
        ),
        (
            "UPDATE memories SET normalized_title = 'bad alias'",
            StorageError::Corrupt,
        ),
        (
            "UPDATE memories SET sources = 'not-json'",
            StorageError::Corrupt,
        ),
        (
            "UPDATE memories SET kind = 'unrecognized'",
            StorageError::Corrupt,
        ),
        // The search index still has the old text.
        ("UPDATE memories SET content = 'x'", StorageError::Corrupt),
        (
            "PRAGMA foreign_keys = 0;
             INSERT INTO memory_revisions
             SELECT 99, revision, last_editor, updated_at, accessed_at, kind, title, content, tags,
                    sources, importance, confidence, expires_at FROM memories;
             UPDATE store_limits SET revisions = revisions + 1",
            StorageError::Corrupt,
        ),
        (
            "INSERT INTO memory_fts (memory_fts, rank) VALUES ('secure-delete', 0)",
            StorageError::UnsafeConfiguration,
        ),
        (
            "PRAGMA journal_mode = DELETE",
            StorageError::UnsafeConfiguration,
        ),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let copy = scratch.path().join("copy.db");
        fs::write(&copy, &good).unwrap();
        Connection::open(&copy).unwrap().execute_batch(sql).unwrap();
        snapshots.push((sql, fs::read(&copy).unwrap(), expected));
    }
    let mut scribbled = good.clone();
    let middle = good.len() / 2 / 4096 * 4096;
    scribbled[middle..middle + 4096].fill(0xA5);
    let half = good[..good.len() / 2].to_vec();
    snapshots.extend([
        ("scribbled", scribbled, StorageError::Corrupt),
        ("truncated", half, StorageError::Corrupt),
        ("text", b"notes ".repeat(2_000), StorageError::Corrupt),
        ("empty", Vec::new(), StorageError::UnsupportedSchema),
    ]);

    for (what, bytes, expected) in snapshots {
        write_private(&bad, &bytes);
        assert_eq!(verify(bad.clone()).await, Err(expected), "{what}");
        let restored = fixture.restore("bad", "rollback").await;
        assert_eq!(restored, Err(expected), "{what}");
        assert!(files(&fixture.store) == store, "{what} changed the store");
        assert!(fs::read(&bad).unwrap() == bytes, "{what} was changed");
        // Neither staging nor a rollback file remains.
        assert_eq!(names(&fixture.root.join("backups")), ["bad", "old"]);
    }
}

#[tokio::test]
async fn unsuitable_destinations_are_refused_and_left_alone() {
    let fixture = Fixture::new();
    fixture.edited().await;
    let before = files(&fixture.root);
    let attempt = |directory: &Path, grant: Grant| {
        SqliteStorage::restore(
            directory.to_owned(),
            grant,
            fixture.backup("old"),
            fixture.backup("rollback"),
        )
    };

    let mut denied = grant("alpha");
    denied.allow_permanent_delete = false;
    let denied = attempt(&fixture.store, denied).await;
    assert_eq!(denied, Err(StorageError::DeletionNotGranted));
    let foreign = attempt(&fixture.store, grant("beta")).await;
    assert_eq!(foreign, Err(StorageError::GrantMismatch));
    let missing = fixture.root.join("missing");
    let absent = attempt(&missing, grant("alpha")).await;
    assert_eq!(absent, Err(StorageError::NotInitialized));
    assert!(!missing.exists());
    assert!(files(&fixture.root) == before);

    // Another project's store does not accept this one's snapshot.
    let beta = fixture.root.join("beta");
    let store = SqliteStorage::init(beta.clone(), grant("beta")).await;
    store.unwrap().close().await;
    let contents = files(&beta);
    let crossed = attempt(&beta, grant("beta")).await;
    assert_eq!(crossed, Err(StorageError::GrantMismatch));
    assert!(files(&beta) == contents);

    let conn = Connection::open(fixture.store.join("memory.db")).unwrap();
    conn.execute_batch("UPDATE store_limits SET records = 7")
        .unwrap();
    drop(conn);
    let damaged = files(&fixture.store);
    let result = attempt(&fixture.store, grant("alpha")).await;
    assert_eq!(result, Err(StorageError::Corrupt));
    assert!(files(&fixture.store) == damaged);
    assert_eq!(names(&fixture.root.join("backups")), ["old"]);
}

#[tokio::test]
async fn a_leftover_journal_blocks_restore_until_the_store_is_recovered() {
    let fixture = Fixture::new();
    fixture.edited().await;
    let unsafe_path = Err(StorageError::UnsafePath);
    for name in SIDECARS {
        write_private(&fixture.store.join(name), "");
        let before = files(&fixture.store);
        assert_eq!(fixture.restore("old", "rollback").await, unsafe_path);
        assert!(files(&fixture.store) == before, "{name}");
        fs::remove_file(fixture.store.join(name)).unwrap();
    }

    // The files of a process that died before its commit left the log.
    let store = fixture.open().await.unwrap();
    store.save(draft("Late", "only in the log")).await.unwrap();
    let crashed = files(&fixture.store);
    store.close().await;
    for (path, bytes) in &crashed {
        write_private(path, bytes);
    }
    assert_eq!(fixture.restore("old", "rollback").await, unsafe_path);
    assert!(files(&fixture.store) == crashed);
    assert!(!fixture.backup("rollback").exists());

    fixture.open().await.unwrap().close().await;
    fixture.restore("old", "rollback").await.unwrap();
    let count = "SELECT COUNT(*) FROM memories";
    assert_eq!(query::<i64>(&fixture.backup("rollback"), count), 2);
    assert_eq!(query::<i64>(&fixture.store.join("memory.db"), count), 1);
}

#[tokio::test]
async fn an_idle_client_blocks_restore_and_a_restore_blocks_clients() {
    let fixture = Fixture::new();
    let saved = fixture.edited().await;
    let idle = fixture.open().await.unwrap();
    let busy = Err(StorageError::Busy);
    assert_eq!(fixture.restore("old", "rollback").await, busy);
    assert_eq!(names(&fixture.root.join("backups")), ["old"]);
    assert_eq!(idle.stats().await.unwrap().total, 1);
    idle.close().await;

    // Stands in for a restore in another process.
    let lock = fs::File::open(fixture.store.join("memory.lock")).unwrap();
    lock.lock().unwrap();
    assert_eq!(fixture.open().await.map(drop), busy);
    assert_eq!(fixture.restore("old", "rollback").await, busy);
    drop(lock);

    // Clients that keep coming see the old or the new store and nothing else.
    for round in 0..3 {
        let rollback = format!("rollback{round}");
        let restore = async {
            loop {
                match fixture.restore("old", &rollback).await {
                    Err(StorageError::Busy) => tokio::task::yield_now().await,
                    other => break other,
                }
            }
        };
        let clients = async {
            for _ in 0..30 {
                match fixture.open().await {
                    Ok(store) => {
                        let read = store.get(id(&saved)).await.unwrap();
                        let expected =
                            ["original", "edited"][read.fields().revision.get() as usize - 1];
                        assert_eq!(read.fields().draft.content, expected);
                        store.close().await;
                    }
                    Err(error) => assert_eq!(error, StorageError::Busy),
                }
                tokio::task::yield_now().await;
            }
        };
        let (restored, ()) = tokio::join!(restore, clients);
        restored.unwrap();
        verify(fixture.backup(&rollback)).await.unwrap();
        let store = fixture.open().await.unwrap();
        assert_eq!(
            store.get(id(&saved)).await.unwrap().fields().revision,
            Revision::FIRST
        );
        store.check_integrity().await.unwrap();
        store
            .update(id(&saved), Revision::FIRST, draft("Plan", "edited"))
            .await
            .unwrap();
        store.close().await;
    }
}

#[tokio::test]
async fn rivals_for_one_name_have_one_winner() {
    let fixture = Fixture::new();
    fixture.edited().await;
    for round in 0..5 {
        let first = fixture.open().await.unwrap();
        let second = fixture.open().await.unwrap();
        let output = fixture.backup(&format!("contested{round}"));
        let (a, b) = tokio::join!(first.backup(output.clone()), second.backup(output.clone()));
        let results = [a, b];
        assert!(results.contains(&Ok(())), "{results:?}");
        assert!(
            results.contains(&Err(StorageError::UnsafePath)),
            "{results:?}"
        );
        verify(output).await.unwrap();
        first.close().await;
        second.close().await;

        let rollback = format!("rollback{round}");
        let (a, b) = tokio::join!(
            fixture.restore("old", &rollback),
            fixture.restore("old", &rollback)
        );
        let results = [a, b];
        let winners = results.iter().filter(|result| result.is_ok()).count();
        assert_eq!(winners, 1, "{results:?}");
        // The loser met the lock, or came after the winner took the name.
        let lost = |error| results.contains(&Err(error));
        assert!(lost(StorageError::Busy) || lost(StorageError::UnsafePath));
        verify(fixture.backup(&rollback)).await.unwrap();
        fixture.open().await.unwrap().close().await;
    }
}

#[tokio::test]
async fn staging_left_by_a_dead_restore_is_kept_for_the_operator() {
    let fixture = Fixture::new();
    fixture.edited().await;
    let staging = fixture.store.join(".zam-restore");
    let elsewhere = fixture.root.join("elsewhere");
    private_dir(&elsewhere);
    write_private(&elsewhere.join("memory.db"), "theirs");
    let refused = Err(StorageError::UnsafePath);

    platform::link_dir(&elsewhere, &staging);
    let before = files(&fixture.root);
    assert_eq!(fixture.restore("old", "rollback").await, refused);
    assert!(files(&fixture.root) == before);
    platform::unlink(&staging);

    private_dir(&staging);
    write_private(&staging.join("memory.db"), "half");
    write_private(&staging.join("memory.db-wal"), "a copy");
    // The store itself is still usable.
    fixture.open().await.unwrap().close().await;
    let before = files(&fixture.root);
    assert_eq!(fixture.restore("old", "rollback").await, refused);
    assert!(files(&fixture.root) == before);

    fs::remove_dir_all(&staging).unwrap();
    fixture.restore("old", "rollback").await.unwrap();
    assert_eq!(names(&fixture.store), ["memory.db", "memory.lock"]);
}

#[tokio::test]
async fn an_abandoned_restore_still_finishes() {
    let fixture = Fixture::new();
    let saved = fixture.edited().await;
    let restore = SqliteStorage::restore(
        fixture.store.clone(),
        grant("alpha"),
        fixture.backup("old"),
        fixture.backup("rollback"),
    );
    let task = tokio::spawn(restore);
    // This thread also runs the task, so it gets here only if that never blocks.
    let staging = fixture.store.join(".zam-restore");
    while !staging.exists() && !task.is_finished() {
        tokio::task::yield_now().await;
    }
    task.abort();

    let store = loop {
        match fixture.open().await {
            Err(StorageError::Busy) => std::thread::sleep(Duration::from_millis(5)),
            other => break other.unwrap(),
        }
    };
    let read = store.get(id(&saved)).await.unwrap();
    assert_eq!(read.fields().revision, Revision::FIRST);
    store.check_integrity().await.unwrap();
    store.close().await;
    verify(fixture.backup("rollback")).await.unwrap();
    let live = generation(&fixture.store.join("memory.db"));
    assert!(live.starts_with("restored-"));
}

#[tokio::test]
async fn impossible_revision_chronology_invalidates_a_snapshot() {
    let fixture = Fixture::new();
    let memory = fixture.edited().await;
    let store = fixture.open().await.unwrap();
    store
        .update(
            id(&memory),
            Revision::new(2).unwrap(),
            draft("Plan", "third"),
        )
        .await
        .unwrap();
    let source = fixture.backup("timeline");
    store.backup(source.clone()).await.unwrap();
    store.close().await;
    verify(source.clone()).await.unwrap();
    let original = fs::read(&source).unwrap();
    for sql in [
        "UPDATE memory_revisions SET updated_at = updated_at + 10000 WHERE revision = 2",
        "UPDATE memory_revisions SET accessed_at = accessed_at + 10000 WHERE revision = 1",
    ] {
        fs::write(&source, &original).unwrap();
        Connection::open(&source)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        assert_eq!(verify(source.clone()).await, Err(StorageError::Corrupt));
        assert_eq!(
            fixture.restore("timeline", "rollback").await,
            Err(StorageError::Corrupt)
        );
        assert!(!fixture.backup("rollback").exists());
    }
    fixture
        .open()
        .await
        .unwrap()
        .check_integrity()
        .await
        .unwrap();
}
