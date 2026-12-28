//! Exercises the public contract against real files with synthetic records.

mod platform;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use memory_core::{
    AgentId, Draft, Memory, MemoryId, MemoryKind, ProjectId, Revision, Scope, Timestamp,
    WorkspaceId,
};
use memory_storage::{
    Filter, Grant, InvalidLimits, Limits, LiteralQuery, Page, Results, SqliteStorage, Storage,
    StorageError, Summary, Usage,
};
use rusqlite::Connection;
use rusqlite::config::DbConfig;
use tempfile::TempDir;

struct Fixture {
    _root: TempDir,
    directory: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let directory = platform::private_root(root.path()).join("store");
        Self {
            _root: root,
            directory,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    async fn init(&self) -> SqliteStorage {
        SqliteStorage::init(self.directory.clone(), grant("alpha", "first"))
            .await
            .unwrap()
    }

    async fn limited(&self, records: u32, revisions: u32, db_bytes: u64) -> SqliteStorage {
        let limits = Limits::new(records, revisions, db_bytes).unwrap();
        SqliteStorage::init_with_limits(self.directory.clone(), grant("alpha", "first"), limits)
            .await
            .unwrap()
    }

    async fn open(&self, actor: &str) -> Result<SqliteStorage, StorageError> {
        SqliteStorage::open(self.directory.clone(), grant("alpha", actor)).await
    }

    /// Alters a closed store the way an outside tool could.
    fn tamper(&self, sql: &str) {
        let conn = Connection::open(self.file("memory.db")).unwrap();
        conn.execute_batch(sql).unwrap();
    }

    /// Leaves the files of a process that died in the store after `sql`.
    fn interrupted(&self, sql: &str) {
        let scratch = tempfile::tempdir().unwrap();
        let conn = Connection::open(scratch.path().join("memory.db")).unwrap();
        conn.execute_batch(sql).unwrap();
        platform::private_dir(&self.directory);
        fs::write(scratch.path().join("memory.lock"), "").unwrap();
        // The connection is still open, so nothing has been cleaned up.
        for entry in fs::read_dir(scratch.path()).unwrap() {
            let entry = entry.unwrap();
            // Locks on Windows also keep readers out, and a writer holds one
            // here. SQLite rebuilds this index from the log.
            if cfg!(windows) && entry.file_name() == "memory.db-shm" {
                continue;
            }
            let copy = self.directory.join(entry.file_name());
            fs::copy(entry.path(), &copy).unwrap();
            platform::make_private(&copy);
        }
        drop(conn);
    }
}

fn grant(project: &str, actor: &str) -> Grant {
    Grant {
        scope: Scope {
            workspace: WorkspaceId::new("work").unwrap(),
            project: ProjectId::new(project).unwrap(),
        },
        actor: AgentId::new(actor).unwrap(),
        allow_permanent_delete: true,
    }
}

fn draft(title: &str, content: &str) -> Draft {
    Draft {
        kind: MemoryKind::ProjectConvention,
        title: title.into(),
        content: content.into(),
        tags: vec!["shared".into()],
        sources: vec!["docs/notes.md".into()],
        importance: 50,
        confidence: 80,
        expires_at: None,
    }
}

fn id(memory: &Memory) -> MemoryId {
    memory.fields().id.clone()
}

fn titles(results: &Results<Summary>) -> Vec<&str> {
    results
        .items
        .iter()
        .map(|item| item.title.as_str())
        .collect()
}

async fn find(store: &SqliteStorage, text: &str) -> Vec<String> {
    let query = LiteralQuery::parse(text).unwrap();
    let results = store
        .search(query, Filter::default(), Page::default())
        .await
        .unwrap();
    titles(&results).into_iter().map(Into::into).collect()
}

#[tokio::test]
async fn records_survive_reopening_with_history_and_private_files() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let saved = store.save(draft("Naming", "Use snake case")).await.unwrap();
    assert_eq!(saved.fields().revision, Revision::FIRST);
    assert_eq!(saved.fields().author.as_str(), "first");
    let [database, log, index, lock] =
        ["memory.db", "memory.db-wal", "memory.db-shm", "memory.lock"].map(|n| fixture.file(n));
    platform::assert_private(&[&fixture.directory, &database, &log, &index, &lock]);
    store.close().await;

    let store = fixture.open("second").await.unwrap();
    assert!(store.get(id(&saved)).await.unwrap() == saved);
    let edited = store
        .update(
            id(&saved),
            Revision::FIRST,
            draft("Naming", "Use kebab case"),
        )
        .await
        .unwrap();
    assert_eq!(edited.fields().revision.get(), 2);
    assert_eq!(edited.fields().author.as_str(), "first");
    assert_eq!(edited.fields().last_editor.as_str(), "second");
    let history = store.history(id(&saved), Page::default()).await.unwrap();
    assert!(history.items == [saved]);
    store.check_integrity().await.unwrap();
}

#[tokio::test]
async fn one_of_two_workers_wins_the_same_revision() {
    let fixture = Fixture::new();
    let first = fixture.init().await;
    let second = fixture.open("second").await.unwrap();
    let mut current = first.save(draft("Race", "start")).await.unwrap();
    for round in 0..20 {
        let expected = current.fields().revision;
        let (a, b) = tokio::join!(
            first.update(id(&current), expected, draft("Race", &format!("a{round}"))),
            second.update(id(&current), expected, draft("Race", &format!("b{round}"))),
        );
        let (winner, loser, lost) = match (a, b) {
            (Ok(winner), Err(error)) => (winner, error, format!("b{round}")),
            (Err(error), Ok(winner)) => (winner, error, format!("a{round}")),
            other => panic!("expected one winner, got {other:?}"),
        };
        assert_eq!(loser, StorageError::RevisionConflict);
        assert!(second.get(id(&current)).await.unwrap() == winner);
        assert_eq!(find(&first, &winner.fields().draft.content).await, ["Race"]);
        assert!(find(&first, &lost).await.is_empty());
        current = winner;
    }
    let page = Page::new(100, 0).unwrap();
    let history = first.history(id(&current), page).await.unwrap();
    let revisions: Vec<_> = history
        .items
        .iter()
        .map(|memory| memory.fields().revision.get())
        .collect();
    assert_eq!(revisions, (1..=20).rev().collect::<Vec<_>>());
    first.check_integrity().await.unwrap();
}

#[tokio::test]
async fn secrets_and_invalid_drafts_leave_no_trace() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let saved = store.save(draft("Safe", "Plain text")).await.unwrap();
    let marker = "hunter2zq";
    let secret = format!("password={marker}");
    let mut drafts = vec![draft(&secret, "x"), draft("x", &secret)];
    for change in [
        |draft: &mut Draft, secret: String| draft.tags = vec![secret],
        |draft: &mut Draft, secret: String| draft.sources = vec![secret],
    ] {
        let mut tainted = draft("x", "x");
        change(&mut tainted, secret.clone());
        drafts.push(tainted);
    }
    for tainted in drafts {
        let on_save = store.save(tainted.clone()).await.unwrap_err();
        let on_update = store
            .update(id(&saved), Revision::FIRST, tainted)
            .await
            .unwrap_err();
        for error in [on_save, on_update] {
            assert!(matches!(error, StorageError::Sensitive(_)), "{error:?}");
            assert!(!format!("{error} {error:?}").contains(marker));
        }
    }
    let invalid = store.save(draft(" ", "x")).await.unwrap_err();
    assert!(matches!(invalid, StorageError::Invalid(_)));

    assert_eq!(store.stats().await.unwrap().total, 1);
    assert!(store.get(id(&saved)).await.unwrap() == saved);
    let history = store.history(id(&saved), Page::default()).await.unwrap();
    assert!(history.items.is_empty());
    store.close().await;
    let bytes = fs::read(fixture.file("memory.db")).unwrap();
    assert!(!contains(&bytes, marker));
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|window| window == text.as_bytes())
}

#[tokio::test]
async fn refused_verifier_closes_an_empty_wal_left_by_an_overlapping_reader() {
    // Reproduce the point at which the last verifier finds a WAL opened
    // for reading, with no pending writes. SQLite owns both sidecars.
    let fixture = Fixture::new();
    fixture.init().await.close().await;
    let database = fixture.file("memory.db");
    let before = fs::read(&database).unwrap();
    let reader = Connection::open(&database).unwrap();
    reader
        .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .unwrap();
    reader
        .execute_batch("SELECT * FROM memories LIMIT 1")
        .unwrap();
    drop(reader);
    let wal = fixture.file("memory.db-wal");
    assert_eq!(fs::metadata(&wal).unwrap().len(), 0);

    let refused = SqliteStorage::open(fixture.directory.clone(), grant("beta", "second")).await;
    assert_eq!(refused.err(), Some(StorageError::GrantMismatch));
    assert!(!wal.exists());
    assert!(!fixture.file("memory.db-shm").exists());
    assert!(fs::read(database).unwrap() == before);
}

#[tokio::test]
async fn another_project_is_refused_without_changing_the_file() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    store.save(draft("Private", "alpha only")).await.unwrap();
    store.close().await;
    let before = fs::read(fixture.file("memory.db")).unwrap();

    let other = SqliteStorage::open(fixture.directory.clone(), grant("beta", "first")).await;
    assert_eq!(other.err(), Some(StorageError::GrantMismatch));
    let mut workspace = grant("alpha", "first");
    workspace.scope.workspace = WorkspaceId::new("elsewhere").unwrap();
    let other = SqliteStorage::open(fixture.directory.clone(), workspace).await;
    assert_eq!(other.err(), Some(StorageError::GrantMismatch));
    assert!(fs::read(fixture.file("memory.db")).unwrap() == before);
    for name in ["memory.db-wal", "memory.db-shm"] {
        assert!(
            !fixture.file(name).exists(),
            "left {name} after refused open"
        );
    }

    let again = SqliteStorage::init(fixture.directory.clone(), grant("beta", "first")).await;
    assert_eq!(again.err(), Some(StorageError::AlreadyInitialized));
    assert!(fixture.open("first").await.is_ok());

    // An ID from one project means nothing in another.
    let elsewhere = Fixture::new();
    let beta = SqliteStorage::init(elsewhere.directory.clone(), grant("beta", "first"))
        .await
        .unwrap();
    let store = fixture.open("first").await.unwrap();
    let listed = store
        .list(Filter::default(), Page::default())
        .await
        .unwrap();
    let foreign = listed.items[0].id.clone();
    let missing = Err(StorageError::NotFound);
    assert_eq!(beta.get(foreign.clone()).await.map(drop), missing);
    let update = beta.update(foreign.clone(), Revision::FIRST, draft("x", "x"));
    assert_eq!(update.await.map(drop), missing);
    let history = beta.history(foreign.clone(), Page::default()).await;
    assert_eq!(history.map(drop), missing);
    assert_eq!(
        beta.delete_permanently(foreign, Revision::FIRST).await,
        missing
    );
    assert!(find(&beta, "alpha").await.is_empty());
    assert_eq!(beta.stats().await.unwrap().total, 0);
}

#[tokio::test]
async fn altered_newer_or_damaged_stores_are_refused() {
    for (sql, expected) in [
        ("PRAGMA user_version = 4", StorageError::UnsupportedSchema),
        ("PRAGMA user_version = 1", StorageError::UnsupportedSchema),
        ("PRAGMA user_version = 0", StorageError::UnsupportedSchema),
        ("DELETE FROM store_limits", StorageError::Corrupt),
        ("PRAGMA application_id = 7", StorageError::UnsupportedSchema),
        (
            "DROP INDEX memories_by_update",
            StorageError::UnsupportedSchema,
        ),
        (
            "CREATE TRIGGER t AFTER INSERT ON memories BEGIN DELETE FROM memories; END",
            StorageError::UnsupportedSchema,
        ),
        (
            "CREATE VIEW v AS SELECT * FROM memories",
            StorageError::UnsupportedSchema,
        ),
        (
            "PRAGMA journal_mode = DELETE",
            StorageError::UnsafeConfiguration,
        ),
        ("DELETE FROM store_meta", StorageError::Corrupt),
        (
            "UPDATE store_meta SET generation = 'not-a-token'",
            StorageError::Corrupt,
        ),
        (
            "PRAGMA user_version = 2; UPDATE store_meta SET generation = 'restored-'",
            StorageError::Corrupt,
        ),
        (
            "UPDATE store_meta SET generation = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'",
            StorageError::Corrupt,
        ),
    ] {
        let fixture = Fixture::new();
        fixture.init().await.close().await;
        fixture.tamper(sql);
        let before = fs::read(fixture.file("memory.db")).unwrap();
        assert_eq!(fixture.open("first").await.err(), Some(expected), "{sql}");
        let after = fs::read(fixture.file("memory.db")).unwrap();
        assert!(before == after, "{sql} changed the file");
    }

    let fixture = Fixture::new();
    fixture.init().await.close().await;
    fs::write(fixture.file("memory.db"), "not a database ".repeat(400)).unwrap();
    assert_eq!(
        fixture.open("first").await.err(),
        Some(StorageError::Corrupt)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn group_writable_parent_refuses_creation_and_reopen() {
    use platform::set_mode;
    let fixture = Fixture::new();
    let parent = fixture.directory.parent().unwrap();
    set_mode(parent, 0o770);
    let initial = SqliteStorage::init(fixture.directory.clone(), grant("alpha", "first")).await;
    assert_eq!(initial.err(), Some(StorageError::UnsafePath));
    assert!(!fixture.directory.exists());
    set_mode(parent, 0o700);
    fixture.init().await.close().await;
    set_mode(parent, 0o775);
    assert_eq!(
        fixture.open("first").await.err(),
        Some(StorageError::UnsafePath)
    );
    set_mode(parent, 0o700);
    fixture.open("first").await.unwrap().close().await;
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn only_protective_macos_acls_are_accepted() {
    use exacl::{AclEntry, Perm, setfacl};
    use platform::mode;
    let fixture = Fixture::new();
    let parent = fixture.directory.parent().unwrap();
    let protective = AclEntry::deny_group("everyone", Perm::DELETE, None);
    setfacl(&[parent], &[protective], None).unwrap();
    fixture.init().await.close().await;
    setfacl(&[parent], &[], None).unwrap();

    let database = fixture.file("memory.db");
    for path in [parent, fixture.directory.as_path(), &database] {
        let before = mode(path);
        let grant = AclEntry::allow_group("everyone", Perm::READ, None);
        setfacl(&[path], &[grant], None).unwrap();
        assert_eq!(mode(path), before);
        assert_eq!(
            fixture.open("first").await.err(),
            Some(StorageError::UnsafePath)
        );
        setfacl(&[path], &[], None).unwrap();
    }
    fixture.open("first").await.unwrap().close().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn linux_rejects_masked_access_and_inherited_default_acls() {
    use platform::mode;
    use rustix::fs::{XattrFlags, lremovexattr, lsetxattr};
    let fixture = Fixture::new();
    fixture.init().await.close().await;
    let database = fixture.file("memory.db");
    let parent = fixture.directory.parent().unwrap();
    for (path, name) in [
        (parent, "system.posix_acl_default"),
        (fixture.directory.as_path(), "system.posix_acl_access"),
        (database.as_path(), "system.posix_acl_access"),
    ] {
        let before = mode(path);
        // Linux POSIX ACL xattr v2. A named user has read access but the
        // mask is zero so that the ordinary private mode bits do not change.
        let mut bytes = 2_u32.to_le_bytes().to_vec();
        let owner = if path.is_dir() { 7_u16 } else { 6 };
        for (tag, bits, id) in [
            (1_u16, owner, u32::MAX),
            (2, 4, 65534),
            (4, 0, u32::MAX),
            (16, 0, u32::MAX),
            (32, 0, u32::MAX),
        ] {
            bytes.extend_from_slice(&tag.to_le_bytes());
            bytes.extend_from_slice(&bits.to_le_bytes());
            bytes.extend_from_slice(&id.to_le_bytes());
        }
        lsetxattr(path, name, &bytes, XattrFlags::CREATE).unwrap();
        assert_eq!(mode(path), before);
        assert_eq!(
            fixture.open("first").await.err(),
            Some(StorageError::UnsafePath)
        );
        lremovexattr(path, name).unwrap();
    }
    fixture.open("first").await.unwrap().close().await;
}

#[tokio::test]
async fn unsafe_paths_are_refused() {
    let open = |path: PathBuf| SqliteStorage::open(path, grant("alpha", "first"));
    let init = |path: PathBuf| SqliteStorage::init(path, grant("alpha", "first"));
    let unsafe_path = Some(StorageError::UnsafePath);

    let fixture = Fixture::new();
    let missing = open(fixture.directory.clone()).await;
    assert_eq!(missing.err(), Some(StorageError::NotInitialized));
    assert!(!fixture.directory.exists());
    assert_eq!(init("relative/store".into()).await.err(), unsafe_path);
    fixture.init().await.close().await;
    let parent = fixture.directory.parent().unwrap();

    let dotted = parent.join("store/../store");
    assert_eq!(open(dotted).await.err(), unsafe_path);
    let link = parent.join("link");
    platform::link_dir(&fixture.directory, &link);
    assert_eq!(open(link.clone()).await.err(), unsafe_path);
    assert_eq!(init(link.join("nested")).await.err(), unsafe_path);

    platform::share(&fixture.directory, 0o750);
    assert_eq!(open(fixture.directory.clone()).await.err(), unsafe_path);
    platform::make_private(&fixture.directory);
    platform::share(&fixture.file("memory.db"), 0o640);
    assert_eq!(open(fixture.directory.clone()).await.err(), unsafe_path);
    platform::make_private(&fixture.file("memory.db"));

    let hard = parent.join("hard");
    fs::hard_link(fixture.file("memory.db"), &hard).unwrap();
    assert_eq!(open(fixture.directory.clone()).await.err(), unsafe_path);
    fs::remove_file(&hard).unwrap();

    for name in ["memory.db-wal", "memory.db-shm", "memory.db-journal"] {
        platform::link(&hard, &fixture.file(name));
        let result = open(fixture.directory.clone()).await;
        assert_eq!(result.err(), unsafe_path, "{name}");
        platform::unlink(&fixture.file(name));
    }
    assert!(open(fixture.directory.clone()).await.is_ok());

    // A leftover journal must not be attached to a new database.
    let stale = Fixture::new();
    platform::private_dir(&stale.directory);
    fs::write(stale.file("memory.db-wal"), "old").unwrap();
    assert_eq!(init(stale.directory.clone()).await.err(), unsafe_path);
    assert!(!stale.file("memory.db").exists());
}

#[tokio::test]
async fn deletion_needs_a_grant_and_the_current_revision() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let marker = "zyxwmarker";
    let saved = store.save(draft("Gone", marker)).await.unwrap();
    let edited = store
        .update(id(&saved), Revision::FIRST, draft("Gone", "replacement"))
        .await
        .unwrap();
    let current = edited.fields().revision;

    let mut denied = grant("alpha", "second");
    denied.allow_permanent_delete = false;
    let denied = SqliteStorage::open(fixture.directory.clone(), denied)
        .await
        .unwrap();
    assert_eq!(
        denied.delete_permanently(id(&saved), current).await,
        Err(StorageError::DeletionNotGranted)
    );
    denied.close().await;
    assert_eq!(
        store.delete_permanently(id(&saved), Revision::FIRST).await,
        Err(StorageError::RevisionConflict)
    );
    assert_eq!(find(&store, "replacement").await, ["Gone"]);

    store.delete_permanently(id(&saved), current).await.unwrap();
    let missing = Err(StorageError::NotFound);
    assert_eq!(store.get(id(&saved)).await.map(drop), missing);
    let history = store.history(id(&saved), Page::default()).await;
    assert_eq!(history.map(drop), missing);
    assert!(find(&store, "replacement").await.is_empty());
    store.check_integrity().await.unwrap();
    store.close().await;
    for entry in fs::read_dir(&fixture.directory).unwrap() {
        let path = entry.unwrap().path();
        assert!(!contains(&fs::read(&path).unwrap(), marker), "{path:?}");
    }
}

#[tokio::test]
async fn search_is_literal_and_follows_updates() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let saved = store.save(draft("Caching", "Prefer Redis")).await.unwrap();
    store
        .save(draft("Other", "redis OR nothing"))
        .await
        .unwrap();
    assert_eq!(find(&store, "REDIS nothing").await, ["Other"]);
    assert_eq!(find(&store, "OR").await, ["Other"]);
    for hostile in ["title:Caching*", "\"", "red*", "NEAR(redis", "' OR 1=1 --"] {
        if let Ok(query) = LiteralQuery::parse(hostile) {
            let found = store
                .search(query, Filter::default(), Page::default())
                .await;
            assert!(found.unwrap().items.is_empty(), "{hostile}");
        }
    }
    store
        .update(
            id(&saved),
            Revision::FIRST,
            draft("Caching", "Prefer memory"),
        )
        .await
        .unwrap();
    assert_eq!(find(&store, "redis").await, ["Other"]);
    assert_eq!(find(&store, "memory").await, ["Caching"]);
    // An exact title outranks a record that repeats the word more often.
    store
        .save(draft("Caching caching caching", "caching caching"))
        .await
        .unwrap();
    assert_eq!(find(&store, "caching").await[0], "Caching");
}

#[tokio::test]
async fn filters_and_pages_are_exact_and_stable() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let mut last = None;
    for number in 0..5 {
        let mut item = draft(&format!("Item {number}"), "common words");
        item.importance = number * 10;
        if number % 2 == 0 {
            item.kind = MemoryKind::BugDiscovery;
            item.tags.push("even".into());
        }
        last = Some(store.save(item).await.unwrap());
    }
    let list = |filter: Filter| async {
        let results = store.list(filter, Page::default()).await.unwrap();
        results.items.len()
    };
    let tags = |tags: &[&str]| Filter {
        tags: tags.iter().map(ToString::to_string).collect(),
        ..Filter::default()
    };
    assert_eq!(list(tags(&["shared"])).await, 5);
    assert_eq!(list(tags(&["shared", "even"])).await, 3);
    assert_eq!(list(tags(&["Even"])).await, 0);
    let bugs = Filter {
        kinds: vec![MemoryKind::BugDiscovery],
        ..Filter::default()
    };
    assert_eq!(list(bugs).await, 3);
    let updated = last.unwrap().fields().updated_at;
    let past = Filter {
        updated_before: Some(Timestamp::from_unix_seconds(updated.unix_seconds() - 60).unwrap()),
        ..Filter::default()
    };
    assert_eq!(list(past).await, 0);
    let oversized = store.list(tags(&["x"; 17]), Page::default()).await;
    assert_eq!(oversized.err(), Some(StorageError::InvalidFilter));

    let query = LiteralQuery::parse("common").unwrap();
    let whole = store
        .search(query.clone(), Filter::default(), Page::default())
        .await
        .unwrap();
    assert_eq!(whole.items.len(), 5);
    assert_eq!(whole.next_offset, None);
    let mut paged = Vec::new();
    let mut offset = Some(0);
    while let Some(start) = offset {
        let page = Page::new(2, start).unwrap();
        let results = store
            .search(query.clone(), Filter::default(), page)
            .await
            .unwrap();
        paged.extend(results.items);
        offset = results.next_offset;
    }
    assert!(paged == whole.items);
    let beyond = Page::new(100, 500).unwrap();
    let beyond = store.search(query, Filter::default(), beyond).await;
    assert!(matches!(beyond, Err(StorageError::Search(_))));

    let stats = store.stats().await.unwrap();
    assert_eq!(stats.total, 5);
    assert_eq!(
        stats.by_kind,
        [
            (MemoryKind::ProjectConvention, 2),
            (MemoryKind::BugDiscovery, 3)
        ]
    );
}

#[tokio::test]
async fn exact_titles_and_the_last_page_survive_the_candidate_limit() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let repeated = "größe émile größe émile";
    store.save(draft(repeated, repeated)).await.unwrap();
    store.close().await;
    // Copies of one record, so that 505 better BM25 matches cost one commit.
    let copies: String = (2..=505)
        .map(|row| {
            format!(
                "UPDATE copy SET row_id = {row}, id = 'copy{row}';
                 INSERT INTO memories SELECT * FROM copy;"
            )
        })
        .collect();
    fixture.tamper(&format!(
        "BEGIN; CREATE TEMP TABLE copy AS SELECT * FROM memories; {copies}
         INSERT INTO memory_fts (rowid, title, content, tags)
         SELECT row_id, title, content, tags FROM memories WHERE row_id > 1;
         UPDATE store_limits SET records = 505; COMMIT;"
    ));

    let store = fixture.open("first").await.unwrap();
    let exact = "  GRÖßE \t Émile ";
    let filler = "filler ".repeat(300);
    store.save(draft(exact, &filler)).await.unwrap();
    let renamed = store.save(draft("Before", &filler)).await.unwrap();
    store
        .update(id(&renamed), Revision::FIRST, draft(exact, &filler))
        .await
        .unwrap();
    store.check_integrity().await.unwrap();

    let query = LiteralQuery::parse("Größe émile").unwrap();
    let mut found: Vec<Summary> = Vec::new();
    let mut sizes = Vec::new();
    let mut offset = Some(0);
    while let Some(start) = offset {
        assert_eq!(start as usize, found.len());
        let page = Page::new(30, start).unwrap();
        let results = store
            .search(query.clone(), Filter::default(), page)
            .await
            .unwrap();
        assert!(!results.truncated);
        sizes.push(results.items.len());
        found.extend(results.items);
        offset = results.next_offset;
    }
    assert_eq!(found.len(), 500);
    assert_eq!(sizes.last(), Some(&20));
    let first: Vec<_> = found.iter().take(3).map(|item| &item.title).collect();
    assert_eq!(first, [exact, exact, repeated]);
    found.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    found.dedup_by(|a, b| a.id == b.id);
    assert_eq!(found.len(), 500);
}

#[tokio::test]
async fn importance_counts_before_the_candidate_limit() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let important = store.save(draft("Subject", "common")).await.unwrap();
    store.close().await;
    // 500 equally relevant copies, each one second newer but unimportant.
    fixture.tamper(
        "BEGIN; CREATE TEMP TABLE copy AS SELECT * FROM memories;
         UPDATE copy SET importance = 0;
         UPDATE memories SET importance = 100, created_at = created_at - 1,
                updated_at = updated_at - 1, accessed_at = accessed_at - 1;
         WITH RECURSIVE n (row) AS (SELECT 2 UNION ALL SELECT row + 1 FROM n WHERE row < 501)
         INSERT INTO memories
         SELECT n.row, 'copy' || n.row, visibility, author, created_at, last_editor, updated_at,
                accessed_at, revision, kind, title, normalized_title, content, tags, sources,
                importance, confidence, expires_at
         FROM n, copy;
         INSERT INTO memory_fts (rowid, title, content, tags)
         SELECT row_id, title, content, tags FROM memories WHERE row_id > 1;
         UPDATE store_limits SET records = 501; COMMIT;",
    );

    let store = fixture.open("first").await.unwrap();
    store.check_integrity().await.unwrap();
    let query = LiteralQuery::parse("common").unwrap();
    let found = store
        .search(query, Filter::default(), Page::default())
        .await
        .unwrap();
    assert_eq!(found.items[0].id, id(&important));
    assert_eq!(found.next_offset, Some(20));
}

#[tokio::test]
async fn rows_past_the_largest_offset_are_reported() {
    const LAST: u32 = memory_search::MAX_LIST_OFFSET;
    const COUNT: u32 = LAST + 2;
    let fixture = Fixture::new();
    let store = fixture.limited(COUNT, COUNT, 1 << 30).await;
    let saved = id(&store.save(draft("Copied", "text")).await.unwrap());
    store.close().await;
    // As many live records as earlier revisions of the first one.
    fixture.tamper(&format!(
        "BEGIN; CREATE TEMP TABLE copy AS SELECT * FROM memories;
         CREATE TEMP TABLE n AS WITH RECURSIVE n (row) AS
             (SELECT 1 UNION ALL SELECT row + 1 FROM n WHERE row < {COUNT}) SELECT row FROM n;
         INSERT INTO memories
         SELECT n.row, 'copy' || n.row, visibility, author, created_at, last_editor, updated_at,
                accessed_at, revision, kind, title, normalized_title, content, tags, sources,
                importance, confidence, expires_at
         FROM n, copy WHERE n.row > 1;
         INSERT INTO memory_revisions
         SELECT row_id, n.row, last_editor, updated_at, accessed_at, kind, title, content, tags,
                sources, importance, confidence, expires_at
         FROM n, copy;
         UPDATE memories SET revision = {COUNT} + 1 WHERE row_id = 1;
         UPDATE store_limits SET records = {COUNT}, revisions = {COUNT}; COMMIT;"
    ));

    let store = fixture.open("first").await.unwrap();
    for (limit, offset, shown, next_offset, truncated) in [
        (1, LAST - 1, 1, Some(LAST), false),
        // One more row follows, but the next page would start past the bound.
        (2, LAST - 1, 2, None, true),
        (1, LAST, 1, None, true),
        // Nothing follows.
        (3, LAST - 1, 3, None, false),
        (2, LAST, 2, None, false),
        (100, LAST, 2, None, false),
    ] {
        let page = Page::new(limit, offset).unwrap();
        let expected = (shown, next_offset, truncated);
        let listed = store.list(Filter::default(), page).await.unwrap();
        let found = (listed.items.len(), listed.next_offset, listed.truncated);
        assert_eq!(found, expected, "list {page:?}");
        let earlier = store.history(saved.clone(), page).await.unwrap();
        let found = (earlier.items.len(), earlier.next_offset, earlier.truncated);
        assert_eq!(found, expected, "history {page:?}");
    }
}

#[tokio::test]
async fn every_expired_record_is_reachable_without_purging() {
    const COUNT: usize = 100_150;
    let fixture = Fixture::new();
    let store = fixture.limited(200_000, 1, 1 << 30).await;
    store.save(draft("Kept", "text")).await.unwrap();
    store.close().await;
    // Several records share each expiry, so the ID has to break ties.
    fixture.tamper(&format!(
        "BEGIN;
         WITH RECURSIVE n (row) AS (SELECT 1 UNION ALL SELECT row + 1 FROM n WHERE row < {COUNT})
         INSERT INTO memories
         SELECT n.row + 1, printf('old%06d', n.row), visibility, author, 1, last_editor, 1, 1,
                revision, kind, title, normalized_title, content, tags, sources, importance,
                confidence, 1000 + n.row / 7
         FROM n, memories WHERE row_id = 1;
         UPDATE store_limits SET records = {COUNT} + 1; COMMIT;"
    ));

    let store = fixture.open("first").await.unwrap();
    let last = Page::new(100, 100_000).unwrap();
    let mut found = store.list_expired_from(None, last).await.unwrap();
    assert_eq!(found.items[0].id.as_str(), "old100001");
    assert_eq!(found.next_offset, None);
    let plain = store.list_expired(last).await.unwrap();
    assert_eq!(
        (plain.items, plain.next_offset),
        (found.items.clone(), None)
    );
    assert!(plain.truncated && found.next_after.is_some());

    let mut ids: Vec<_> = found.items.into_iter().map(|item| item.id).collect();
    let page = Page::new(20, 0).unwrap();
    while let Some(after) = found.next_after {
        found = store.list_expired_from(Some(after), page).await.unwrap();
        assert!(!found.items.is_empty());
        ids.extend(found.items.into_iter().map(|item| item.id));
    }
    let ids: Vec<_> = ids.iter().map(MemoryId::as_str).collect();
    let expected: Vec<_> = (100_001..=COUNT)
        .map(|row| format!("old{row:06}"))
        .collect();
    assert_eq!(ids, expected);
}

#[tokio::test]
async fn an_interrupted_init_can_be_repeated() {
    for sql in [
        "",
        "BEGIN IMMEDIATE; CREATE TABLE half (a);",
        "PRAGMA journal_mode = wal;",
        // A tiny cache forces uncommitted pages into the log.
        "PRAGMA journal_mode = wal; PRAGMA cache_size = 1;
         BEGIN IMMEDIATE; CREATE TABLE half (a);
         INSERT INTO half SELECT randomblob(4000) FROM json_each('[1,2,3,4,5,6,7,8,9]');",
    ] {
        let fixture = Fixture::new();
        fixture.interrupted(sql);
        let store = SqliteStorage::init(fixture.directory.clone(), grant("alpha", "first"))
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
        let saved = store.save(draft("Kept", "text")).await.unwrap();
        store.close().await;
        let store = fixture.open("second").await.unwrap();
        assert!(store.get(id(&saved)).await.unwrap() == saved);
        store.check_integrity().await.unwrap();
    }
}

#[tokio::test]
async fn repeating_init_never_touches_a_file_with_contents() {
    let init =
        |fixture: &Fixture| SqliteStorage::init(fixture.directory.clone(), grant("alpha", "first"));
    for (sql, expected) in [
        ("PRAGMA user_version = 7;", StorageError::AlreadyInitialized),
        // Committed, but so far only to the log.
        (
            "PRAGMA journal_mode = wal; CREATE TABLE kept (a);",
            StorageError::AlreadyInitialized,
        ),
    ] {
        let fixture = Fixture::new();
        fixture.interrupted(sql);
        let read = || ["memory.db", "memory.db-wal"].map(|name| fs::read(fixture.file(name)).ok());
        let before = read();
        assert_eq!(init(&fixture).await.err(), Some(expected), "{sql}");
        assert!(read() == before, "{sql} changed the files");
    }

    let fixture = Fixture::new();
    fixture.interrupted("");
    fs::write(fixture.file("memory.db"), "notes").unwrap();
    assert_eq!(init(&fixture).await.err(), Some(StorageError::Corrupt));
    assert_eq!(fs::read(fixture.file("memory.db")).unwrap(), b"notes");

    // SQLite would delete the log of an empty database.
    let fixture = Fixture::new();
    fixture.interrupted("");
    let log = fixture.file("memory.db-wal");
    platform::write_private(&log, "old");
    assert_eq!(init(&fixture).await.err(), Some(StorageError::UnsafePath));
    assert_eq!(fs::read(&log).unwrap(), b"old");
    fs::remove_file(&log).unwrap();

    // Another process may still be creating the store.
    let lock = fs::File::open(fixture.file("memory.lock")).unwrap();
    lock.lock().unwrap();
    let busy = init(&fixture).await;
    assert_eq!(busy.err(), Some(StorageError::AlreadyInitialized));
    lock.unlock().unwrap();
    assert!(init(&fixture).await.is_ok());
}

#[tokio::test]
async fn the_log_of_a_truncated_store_is_never_deleted() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    store.save(draft("Survivor", "only copy")).await.unwrap();
    // Copied while open, so the log still holds the record.
    let log = fs::read(fixture.file("memory.db-wal")).unwrap();
    store.close().await;
    assert!(contains(&log, "only copy"));
    fs::write(fixture.file("memory.db"), "").unwrap();
    platform::write_private(&fixture.file("memory.db-wal"), &log);

    let init = SqliteStorage::init(fixture.directory.clone(), grant("alpha", "first"));
    for refused in [
        fixture.open("first").await,
        init.await,
        fixture.open("first").await,
    ] {
        assert_eq!(refused.err(), Some(StorageError::UnsafePath));
        assert!(fs::read(fixture.file("memory.db-wal")).unwrap() == log);
        assert!(fs::read(fixture.file("memory.db")).unwrap().is_empty());
    }
}

#[tokio::test]
async fn expired_records_disappear_from_every_operation() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let probe = store.save(draft("Kept", "lasting")).await.unwrap();
    let mut brief = draft("Brief", "fleeting");
    let expiry = probe.fields().created_at.unix_seconds() + 2;
    brief.expires_at = Some(Timestamp::from_unix_seconds(expiry).unwrap());
    let brief = store.save(brief).await.unwrap();
    assert_eq!(find(&store, "fleeting").await, ["Brief"]);

    std::thread::sleep(Duration::from_millis(2100));
    let missing = Err(StorageError::NotFound);
    assert_eq!(store.get(id(&brief)).await.map(drop), missing);
    let update = store.update(id(&brief), Revision::FIRST, draft("x", "x"));
    assert_eq!(update.await.map(drop), missing);
    assert_eq!(
        store.delete_permanently(id(&brief), Revision::FIRST).await,
        missing
    );
    let history = store.history(id(&brief), Page::default()).await;
    assert_eq!(history.map(drop), missing);
    assert!(find(&store, "fleeting").await.is_empty());
    let listed = store
        .list(Filter::default(), Page::default())
        .await
        .unwrap();
    assert_eq!(titles(&listed), ["Kept"]);
    assert_eq!(store.stats().await.unwrap().total, 1);
}

#[tokio::test]
async fn count_limits_bind_every_process_and_survive_reopening() {
    for (records, db_bytes) in [
        (0, Limits::MIN_DB_BYTES),
        (1, Limits::MIN_DB_BYTES - 1),
        (1, Limits::MAX_DB_BYTES + 1),
    ] {
        assert_eq!(Limits::new(records, 1, db_bytes), Err(InvalidLimits));
    }

    let full = Some(StorageError::StorageFull);
    let fixture = Fixture::new();
    let first = fixture.limited(3, 1, Limits::MIN_DB_BYTES).await;
    let second = fixture.open("second").await.unwrap();
    let kept = first.save(draft("Kept", "original")).await.unwrap();
    first.save(draft("Other", "text")).await.unwrap();
    // One place is left for two processes.
    let (a, b) = tokio::join!(
        first.save(draft("Last", "first")),
        second.save(draft("Last", "second")),
    );
    let (last, refused) = match (a, b) {
        (Ok(saved), Err(error)) | (Err(error), Ok(saved)) => (saved, error),
        other => panic!("expected one winner, got {other:?}"),
    };
    assert_eq!(Some(refused), full);

    let edited = second
        .update(id(&kept), Revision::FIRST, draft("Kept", "edited"))
        .await
        .unwrap();
    let refused = first
        .update(id(&last), Revision::FIRST, draft("Last", "overflow"))
        .await;
    assert_eq!(refused.err(), full);
    assert!(first.get(id(&last)).await.unwrap() == last);
    assert!(find(&first, "overflow").await.is_empty());
    first.close().await;
    second.close().await;

    let store = fixture.open("third").await.unwrap();
    let usage = store.usage().await.unwrap();
    assert_eq!((usage.records, usage.revisions), (3, 1));
    assert_eq!(usage.limits.records(), 3);
    assert_eq!(store.save(draft("New", "text")).await.err(), full);
    store.check_integrity().await.unwrap();

    // A deletion gives back the record and its history.
    store
        .delete_permanently(id(&kept), edited.fields().revision)
        .await
        .unwrap();
    store.save(draft("New", "text")).await.unwrap();
    store
        .update(id(&last), Revision::FIRST, draft("Last", "fits"))
        .await
        .unwrap();
    store.check_integrity().await.unwrap();
}

#[tokio::test]
async fn the_file_stays_within_its_budget_and_a_full_store_recovers() {
    let fixture = Fixture::new();
    let store = fixture.limited(1_000, 1_000, Limits::MIN_DB_BYTES).await;
    let large = |number: usize| {
        let content: String = (0..1_200)
            .map(|word| format!("w{number}x{word} "))
            .collect();
        draft(&format!("Large {number}"), &content)
    };
    let mut saved = Vec::new();
    let error = loop {
        match store.save(large(saved.len())).await {
            Ok(memory) => saved.push(memory),
            Err(error) => break error,
        }
        assert!(saved.len() < 100, "the budget was never enforced");
    };
    assert_eq!(error, StorageError::StorageFull);
    assert!(saved.len() > 1);
    // Refused saves leave nothing behind.
    let usage = store.usage().await.unwrap();
    assert_eq!(usage.records as usize, saved.len());
    assert!(usage.db_bytes <= Limits::MIN_DB_BYTES, "{usage:?}");
    let refused = format!("w{}x7", saved.len());
    assert!(find(&store, &refused).await.is_empty());
    store.check_integrity().await.unwrap();

    // Emptying a full store works, and its space can be used again every time.
    let count = saved.len();
    for round in 0..3 {
        for memory in saved.drain(..) {
            store
                .delete_permanently(id(&memory), Revision::FIRST)
                .await
                .unwrap();
        }
        while let Ok(memory) = store.save(large(saved.len())).await {
            saved.push(memory);
        }
        // The index may hold on to some blank pages, but not to ever more.
        assert!(saved.len() > count / 2, "round {round}: {}", saved.len());
        let usage = store.usage().await.unwrap();
        assert!(usage.db_bytes <= Limits::MIN_DB_BYTES, "{usage:?}");
    }
    store.check_integrity().await.unwrap();
    let Usage { db_bytes, .. } = store.usage().await.unwrap();
    store.close().await;
    let size = fs::metadata(fixture.file("memory.db")).unwrap().len();
    assert_eq!(size, db_bytes);
}

#[tokio::test]
async fn a_version_one_store_gains_limits_and_keeps_its_records() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let kept = store.save(draft("Kept", "before")).await.unwrap();
    store.save(draft("Other", "text")).await.unwrap();
    let kept = store
        .update(id(&kept), Revision::FIRST, draft("Kept", "after"))
        .await
        .unwrap();
    store.close().await;
    // Exactly the first schema. Opening compares every definition with it.
    fixture
        .tamper("DROP INDEX memories_by_expiry; DROP TABLE store_limits; PRAGMA user_version = 1;");

    let store = fixture.open("second").await.unwrap();
    assert!(store.get(id(&kept)).await.unwrap() == kept);
    let usage = store.usage().await.unwrap();
    assert_eq!((usage.records, usage.revisions), (2, 1));
    assert_eq!(usage.limits, Limits::default());
    store.save(draft("New", "text")).await.unwrap();
    store.check_integrity().await.unwrap();
    store.close().await;

    fixture.tamper("UPDATE store_limits SET records = 1");
    let store = fixture.open("second").await.unwrap();
    let mismatch = store.check_integrity().await;
    assert_eq!(mismatch, Err(StorageError::Corrupt));
}

#[tokio::test]
async fn a_version_one_store_without_secure_deletion_is_left_unchanged() {
    let fixture = Fixture::new();
    fixture.init().await.close().await;
    let conn = Connection::open(fixture.file("memory.db")).unwrap();
    // Leaves the changes in the log, where a refused handle must keep them.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .unwrap();
    conn.execute_batch(
        "DROP INDEX memories_by_expiry; DROP TABLE store_limits; PRAGMA user_version = 1;
         INSERT INTO memory_fts (memory_fts, rank) VALUES ('secure-delete', 0);",
    )
    .unwrap();
    drop(conn);
    let files = || ["memory.db", "memory.db-wal"].map(|name| fs::read(fixture.file(name)).unwrap());
    let before = files();
    assert!(before.iter().all(|bytes| !bytes.is_empty()));

    let other = SqliteStorage::open(fixture.directory.clone(), grant("beta", "second")).await;
    assert_eq!(other.err(), Some(StorageError::GrantMismatch));
    assert!(files() == before);

    let refused = fixture.open("second").await.err();
    assert_eq!(refused, Some(StorageError::UnsafeConfiguration));
    assert!(files() == before);
}

// Windows has no call that syncs a directory.
#[cfg(unix)]
#[tokio::test]
async fn init_fails_if_the_parent_directory_cannot_be_synced() {
    use platform::set_mode;
    // An interrupted creation may leave the directory without syncing its entry.
    for left_over in [false, true] {
        let fixture = Fixture::new();
        if left_over {
            platform::private_dir(&fixture.directory);
        }
        let parent = fixture.directory.parent().unwrap();
        // Entries can be created here, but opening it to sync them fails.
        set_mode(parent, 0o300);
        match fs::File::open(parent) {
            // A privileged account may be allowed to read any directory.
            Ok(_) => {
                set_mode(parent, 0o700);
                return;
            }
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied),
        }
        let result = SqliteStorage::init(fixture.directory.clone(), grant("alpha", "first")).await;
        set_mode(parent, 0o700);
        assert_eq!(result.err(), Some(StorageError::Io), "{left_over}");
        assert!(!fixture.file("memory.db").exists());
    }
}

#[tokio::test]
async fn a_held_write_lock_is_busy_and_does_not_block_reads() {
    let fixture = Fixture::new();
    let store = fixture.init().await;
    let saved = store.save(draft("Locked", "text")).await.unwrap();
    let blocker = Connection::open(fixture.file("memory.db")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let refused = store.save(draft("Second", "text")).await;
    assert_eq!(refused.err(), Some(StorageError::Busy));
    assert!(store.get(id(&saved)).await.unwrap() == saved);
    blocker.execute_batch("ROLLBACK").unwrap();
    store.save(draft("Second", "text")).await.unwrap();
    assert_eq!(store.stats().await.unwrap().total, 2);
}
