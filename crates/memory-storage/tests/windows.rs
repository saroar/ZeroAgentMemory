//! What only Windows has: access lists that files inherit, junctions, other
//! spellings of one path, and handles that keep a file in its place. The other
//! suites run on Windows too and cover everything else.
#![cfg(windows)]

mod platform;

use std::fs;
use std::path::{Path, PathBuf};

use memory_core::{
    AgentId, Draft, Memory, MemoryId, MemoryKind, ProjectId, Revision, Scope, WorkspaceId,
};
use memory_storage::{ExportFormat, Grant, SqliteStorage, Storage, StorageError};
use platform::{AUTHENTICATED, EVERYONE, USERS};
use rusqlite::Connection;
use tempfile::TempDir;

const UNSAFE: StorageError = StorageError::UnsafePath;

struct Fixture {
    _root: TempDir,
    root: PathBuf,
    store: PathBuf,
}

impl Fixture {
    /// A closed store with one record at revision 2, and a snapshot called
    /// `old` that still has revision 1.
    async fn new() -> (Self, MemoryId) {
        let temporary = tempfile::tempdir().unwrap();
        let root = platform::private_root(temporary.path());
        platform::private_dir(&root.join("backups"));
        let fixture = Self {
            _root: temporary,
            store: root.join("store"),
            root,
        };
        let store = SqliteStorage::init(fixture.store.clone(), grant())
            .await
            .unwrap();
        let id = id(&store.save(draft("original")).await.unwrap());
        store.backup(fixture.backup("old")).await.unwrap();
        store
            .update(id.clone(), Revision::FIRST, draft("edited"))
            .await
            .unwrap();
        store.close().await;
        (fixture, id)
    }

    fn backup(&self, name: &str) -> PathBuf {
        self.root.join("backups").join(name)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.store.join(name)
    }

    /// The error of opening the store, if any. A store that does open is closed
    /// again before this returns. Merely dropping it would let its thread remove
    /// the log at any later moment.
    async fn refusal(&self) -> Option<StorageError> {
        match open(&self.store).await {
            Ok(store) => {
                store.close().await;
                None
            }
            Err(error) => Some(error),
        }
    }

    async fn restore(&self, rollback: &str) -> Result<(), StorageError> {
        let (source, rollback) = (self.backup("old"), self.backup(rollback));
        SqliteStorage::restore(self.store.clone(), grant(), source, rollback).await
    }

    /// The revision of the only record, in a store that must be intact.
    async fn revision(&self, id: &MemoryId) -> i64 {
        let store = open(&self.store).await.unwrap();
        store.check_integrity().await.unwrap();
        let memory = store.get(id.clone()).await.unwrap();
        store.close().await;
        memory.fields().revision.get()
    }
}

fn grant() -> Grant {
    Grant {
        scope: Scope {
            workspace: WorkspaceId::new("work").unwrap(),
            project: ProjectId::new("alpha").unwrap(),
        },
        actor: AgentId::new("tester").unwrap(),
        allow_permanent_delete: true,
    }
}

fn draft(content: &str) -> Draft {
    Draft {
        kind: MemoryKind::TestingResult,
        title: "Result".into(),
        content: content.into(),
        tags: Vec::new(),
        sources: Vec::new(),
        importance: 50,
        confidence: 50,
        expires_at: None,
    }
}

fn id(memory: &Memory) -> MemoryId {
    memory.fields().id.clone()
}

async fn open(directory: &Path) -> Result<SqliteStorage, StorageError> {
    SqliteStorage::open(directory.to_owned(), grant()).await
}

async fn verify(path: PathBuf) -> Result<(), StorageError> {
    SqliteStorage::verify_backup(path, grant().scope).await
}

async fn delete(directory: &Path, generation: &str) -> Result<(), StorageError> {
    SqliteStorage::delete_project(directory.to_owned(), grant(), generation.to_owned()).await
}

async fn generation(directory: &Path) -> String {
    let store = open(directory).await.unwrap();
    let generation = store.store_generation().await.unwrap();
    store.close().await;
    generation
}

fn names(directory: &Path) -> Vec<String> {
    let entries = fs::read_dir(directory).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn an_entry_for_any_other_account_is_refused() {
    let (fixture, id) = Fixture::new().await;
    for path in [
        fixture.store.clone(),
        fixture.file("memory.db"),
        fixture.file("memory.lock"),
        fixture.file("memory.db-wal"),
    ] {
        for (account, rights) in [(EVERYONE, "(R)"), (USERS, "(W)"), (AUTHENTICATED, "(DE)")] {
            if !path.exists() {
                // The last close removed it. An empty log is harmless.
                platform::write_private(&path, "");
            }
            platform::grant(&path, account, rights);
            let refused = fixture.refusal().await;
            assert_eq!(refused, Some(UNSAFE), "{path:?} {account} {rights}");
            platform::make_private(&path);
            assert_eq!(fixture.refusal().await, None, "{path:?}");
        }
    }
    assert_eq!(fixture.revision(&id).await, 2);
}

#[tokio::test]
async fn a_directory_that_would_expose_new_files_is_refused() {
    let (fixture, _) = Fixture::new().await;
    // Applies to files made later, such as a log, but not to the directory.
    let later = "(OI)(CI)(IO)(R)";
    platform::grant(&fixture.store, EVERYONE, later);
    assert_eq!(fixture.refusal().await, Some(UNSAFE));
    platform::make_private(&fixture.store);

    let store = open(&fixture.store).await.unwrap();
    let backups = fixture.root.join("backups");
    platform::grant(&backups, EVERYONE, later);
    assert_eq!(store.backup(fixture.backup("new")).await, Err(UNSAFE));
    let export = store.export(fixture.backup("new"), ExportFormat::Json);
    assert_eq!(export.await, Err(UNSAFE));
    assert_eq!(names(&backups), ["old"]);
    platform::make_private(&backups);
    store.backup(fixture.backup("new")).await.unwrap();
    // An open file would keep the temporary directory from being removed.
    store.close().await;
    platform::assert_private(&[&backups, &fixture.backup("new")]);
}

#[tokio::test]
async fn inherited_denials_are_checked_against_the_current_account() {
    const GUESTS: &str = "*S-1-5-32-546";
    let temporary = tempfile::tempdir().unwrap();
    let root = platform::private_root(temporary.path());
    let denied = root.join("denied");
    platform::private_dir(&denied);
    platform::deny_child_reads(&denied, EVERYONE);
    let result = SqliteStorage::init(denied.clone(), grant()).await;
    assert_eq!(result.err(), Some(UNSAFE));
    assert!(names(&denied).is_empty());

    // The test runner is a regular user or administrator, outside Guests.
    let allowed = root.join("allowed");
    platform::private_dir(&allowed);
    platform::deny_child_reads(&allowed, GUESTS);
    let store = SqliteStorage::init(allowed.clone(), grant()).await.unwrap();
    store.save(draft("private")).await.unwrap();
    store.close().await;
    open(&allowed).await.unwrap().close().await;
}

#[tokio::test]
async fn a_directory_of_another_owner_is_refused() {
    let (fixture, _) = Fixture::new().await;
    if !platform::give_to_administrators(&fixture.store) {
        eprintln!("not checked, because only an elevated account can change the owner");
        return;
    }
    assert_eq!(fixture.refusal().await, Some(UNSAFE));
    platform::make_private(&fixture.store);
    assert_eq!(fixture.refusal().await, None);
}

#[tokio::test]
async fn junctions_are_refused_above_a_store_and_inside_it() {
    let (fixture, id) = Fixture::new().await;
    let token = generation(&fixture.store).await;
    let link = fixture.root.join("link");
    platform::link_dir(&fixture.root, &link);
    let store = link.join("store");
    assert_eq!(open(&store).await.err(), Some(UNSAFE));
    assert_eq!(delete(&store, &token).await, Err(UNSAFE));
    let created = SqliteStorage::init(link.join("new"), grant()).await;
    assert_eq!(created.err(), Some(UNSAFE));
    assert!(!fixture.root.join("new").exists());
    let through = link.join("backups");
    assert_eq!(verify(through.join("old")).await, Err(UNSAFE));
    let writer = open(&fixture.store).await.unwrap();
    assert_eq!(writer.backup(through.join("new")).await, Err(UNSAFE));
    writer.close().await;
    platform::unlink(&link);

    // At every name that the store would open.
    let elsewhere = fixture.root.join("elsewhere");
    platform::private_dir(&elsewhere);
    platform::write_private(&elsewhere.join("note"), "theirs");
    let aside = fixture.root.join("aside");
    for name in [
        "memory.db",
        "memory.lock",
        "memory.db-wal",
        "memory.db-shm",
        "memory.db-journal",
    ] {
        let path = fixture.file(name);
        let present = path.exists();
        if present {
            fs::rename(&path, &aside).unwrap();
        }
        platform::link_dir(&elsewhere, &path);
        assert_eq!(fixture.refusal().await, Some(UNSAFE), "{name}");
        assert_eq!(delete(&fixture.store, &token).await, Err(UNSAFE), "{name}");
        platform::unlink(&path);
        if present {
            fs::rename(&aside, &path).unwrap();
        }
    }
    assert_eq!(fs::read(elsewhere.join("note")).unwrap(), b"theirs");
    assert_eq!(names(&elsewhere), ["note"]);
    assert_eq!(fixture.revision(&id).await, 2);
}

#[tokio::test]
async fn only_a_plain_path_on_a_local_drive_is_accepted() {
    let (fixture, _) = Fixture::new().await;
    let plain = fixture.store.to_str().unwrap();
    let (drive, rest) = plain.split_once(':').unwrap();
    let before = names(&fixture.root);
    // Each of these reaches the same directory, or would on some drive.
    for spelling in [
        format!(r"\\localhost\{drive}${rest}"),
        format!(r"\\?\UNC\localhost\{drive}${rest}"),
        format!(r"\\.\{plain}"),
        format!("{plain}."),
        format!("{plain} "),
        format!("{plain}::$INDEX_ALLOCATION"),
        format!(r"{plain}\..\store"),
        format!("{drive}:store"),
        rest.to_owned(),
    ] {
        let path = PathBuf::from(&spelling);
        assert_eq!(open(&path).await.err(), Some(UNSAFE), "{spelling}");
        let created = SqliteStorage::init(path, grant()).await;
        assert_eq!(created.err(), Some(UNSAFE), "{spelling}");
    }
    assert_eq!(names(&fixture.root), before);

    // The form that Windows itself reports for a resolved path.
    let resolved = PathBuf::from(format!(r"\\?\{plain}"));
    let store = open(&resolved).await.unwrap();

    // Streams, devices and names that Windows would shorten.
    for name in ["new:hidden", "new::$DATA", "NUL", "com1.db", "new.", "new "] {
        let output = fixture.backup(name);
        assert_eq!(store.backup(output.clone()).await, Err(UNSAFE), "{name}");
        let export = store.export(output, ExportFormat::Json).await;
        assert_eq!(export, Err(UNSAFE), "{name}");
    }
    store.close().await;
    assert_eq!(names(&fixture.root.join("backups")), ["old"]);

    let good = fs::read(fixture.backup("old")).unwrap();
    platform::write_private(&fixture.backup("host"), "");
    fs::write(fixture.backup("host:hidden"), good).unwrap();
    assert_eq!(verify(fixture.backup("host:hidden")).await, Err(UNSAFE));
}

#[tokio::test]
async fn a_database_that_another_program_holds_open_is_kept() {
    let (fixture, id) = Fixture::new().await;
    let token = generation(&fixture.store).await;
    // SQLite does not let others remove or replace a file that it has open,
    // like most programs. It neither locks nor reads it before a statement.
    let holder = Connection::open(fixture.file("memory.db")).unwrap();
    assert!(fixture.restore("first").await.is_err());
    assert!(delete(&fixture.store, &token).await.is_err());
    drop(holder);

    assert_eq!(names(&fixture.store), ["memory.db", "memory.lock"]);
    assert_eq!(fixture.revision(&id).await, 2);
    assert_eq!(generation(&fixture.store).await, token);

    // Nothing that the failed attempts left behind is in the way.
    fixture.restore("second").await.unwrap();
    assert_eq!(fixture.revision(&id).await, 1);
    let token = generation(&fixture.store).await;
    delete(&fixture.store, &token).await.unwrap();
    assert!(!fixture.store.exists());
    verify(fixture.backup("second")).await.unwrap();
}

#[tokio::test]
async fn a_handle_without_delete_sharing_cannot_split_a_project() {
    use std::os::windows::fs::OpenOptionsExt;

    let (fixture, id) = Fixture::new().await;
    let token = generation(&fixture.store).await;
    let before = names(&fixture.root);
    for path in [fixture.file("memory.lock"), fixture.store.clone()] {
        let handle = fs::File::options()
            .read(true)
            .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS for directories
            .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE
            .open(&path)
            .unwrap();
        assert!(delete(&fixture.store, &token).await.is_err());
        drop(handle);
        assert_eq!(names(&fixture.root), before);
        assert_eq!(names(&fixture.store), ["memory.db", "memory.lock"]);
        assert_eq!(generation(&fixture.store).await, token);
        assert_eq!(fixture.revision(&id).await, 2);
    }
    delete(&fixture.store, &token).await.unwrap();
}

#[tokio::test]
async fn project_retirement_preserves_unrecognized_data_streams() {
    let (fixture, _) = Fixture::new().await;
    let token = generation(&fixture.store).await;
    let stream = fixture.file("memory.db:unrelated");
    fs::write(&stream, b"preserve me").unwrap();
    assert_eq!(fixture.refusal().await, Some(UNSAFE));
    assert_eq!(delete(&fixture.store, &token).await, Err(UNSAFE));
    assert_eq!(fs::read(&stream).unwrap(), b"preserve me");
    assert_eq!(names(&fixture.store), ["memory.db", "memory.lock"]);
}

#[tokio::test]
async fn project_retirement_preserves_data_streams_of_the_store_directory() {
    let (fixture, _) = Fixture::new().await;
    let token = generation(&fixture.store).await;
    // A directory has no unnamed stream, so this is the only one it lists.
    let stream = fixture.root.join("store:unrelated");
    fs::write(&stream, b"preserve me").unwrap();
    let siblings = names(&fixture.root);
    let database = fs::read(fixture.file("memory.db")).unwrap();

    assert_eq!(delete(&fixture.store, &token).await, Err(UNSAFE));
    assert_eq!(fs::read(&stream).unwrap(), b"preserve me");
    assert_eq!(names(&fixture.root), siblings);
    assert_eq!(names(&fixture.store), ["memory.db", "memory.lock"]);
    assert_eq!(fs::read(fixture.file("memory.db")).unwrap(), database);
}

#[tokio::test]
async fn only_a_lock_file_above_a_backup_blocks_it() {
    let (fixture, _) = Fixture::new().await;
    let store = open(&fixture.store).await.unwrap();
    let lock = fixture.root.join("memory.lock");

    // No store has a directory for its lock, so this one is unrelated.
    platform::private_dir(&lock);
    platform::write_private(&lock.join("note"), "theirs");
    store.backup(fixture.backup("new")).await.unwrap();
    verify(fixture.backup("new")).await.unwrap();
    assert_eq!(fs::read(lock.join("note")).unwrap(), b"theirs");
    fs::remove_dir_all(&lock).unwrap();

    platform::link_dir(&fixture.store, &lock);
    store.backup(fixture.backup("junction")).await.unwrap();
    verify(fixture.backup("junction")).await.unwrap();
    platform::unlink(&lock);

    platform::write_private(&lock, "");
    let refused = store.backup(fixture.backup("blocked")).await;
    // An open file would keep the temporary directory from being removed.
    store.close().await;
    assert_eq!(refused, Err(UNSAFE));
    assert!(lock.is_file());
    assert_eq!(
        names(&fixture.root.join("backups")),
        ["junction", "new", "old"]
    );
}

#[tokio::test]
async fn a_store_is_retired_to_a_path_beyond_the_legacy_limit() {
    /// `MAX_PATH`, in UTF-16 units and with the terminating NUL.
    const MAX_PATH: usize = 260;
    const MIN_STORE: usize = 228;
    fn units(path: &Path) -> usize {
        path.to_str().unwrap().encode_utf16().count()
    }

    let temporary = tempfile::tempdir().unwrap();
    let root = platform::private_root(temporary.path());
    let short = units(&root.join("store"));
    let parent = if short >= MIN_STORE {
        root
    } else {
        // Allow one separator and at least one character for the new component.
        let padding = (MIN_STORE - short).max(2) - 1;
        let parent = root.join("p".repeat(padding));
        platform::private_dir(&parent);
        parent
    };
    let directory = parent.join("store");
    assert!(units(&directory) >= MIN_STORE);
    // SQLite can open every file of the store by its ordinary path. Only the
    // longer name that a retired store gets is out of reach.
    assert!(
        units(&directory.join("memory.db-journal")) < MAX_PATH,
        "Use a shorter private TEMP directory for the legacy path boundary test"
    );
    let retired = parent.join(format!(".zam-retired-{}", "0".repeat(32)));
    assert!(units(&retired) > MAX_PATH);

    let store = SqliteStorage::init(directory.clone(), grant())
        .await
        .unwrap();
    let token = store.store_generation().await.unwrap();
    store.close().await;
    delete(&directory, &token).await.unwrap();
    assert!(!directory.exists());
    assert!(names(&parent).is_empty());
}
