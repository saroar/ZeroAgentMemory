//! Permanent deletion operates only on a closed, matching disposable store.

mod platform;

use std::{
    fs,
    path::{Path, PathBuf},
};

use memory_core::{AgentId, Draft, MemoryKind, ProjectId, Scope, WorkspaceId};
use memory_storage::{Grant, SqliteStorage, Storage, StorageError};
use tempfile::TempDir;

fn grant() -> Grant {
    Grant {
        scope: Scope {
            workspace: WorkspaceId::new("workspace").unwrap(),
            project: ProjectId::new("one").unwrap(),
        },
        actor: AgentId::new("operator").unwrap(),
        allow_permanent_delete: true,
    }
}

async fn fixture() -> (TempDir, PathBuf, String) {
    let root = tempfile::tempdir().unwrap();
    let dir = platform::private_root(root.path()).join("store");
    let store = SqliteStorage::init(dir.clone(), grant()).await.unwrap();
    let record = store
        .save(Draft {
            kind: MemoryKind::TestingResult,
            title: "Test".into(),
            content: "Before".into(),
            tags: vec![],
            sources: vec![],
            importance: 50,
            confidence: 90,
            expires_at: None,
        })
        .await
        .unwrap()
        .into_fields();
    let mut draft = record.draft;
    draft.content = "After".into();
    store
        .update(record.id, record.revision, draft)
        .await
        .unwrap();
    let generation = store.store_generation().await.unwrap();
    store.close().await;
    (root, dir, generation)
}

async fn delete(dir: &Path, token: &str) -> Result<(), StorageError> {
    SqliteStorage::delete_project(dir.to_owned(), grant(), token.to_owned()).await
}

#[tokio::test]
async fn requires_exclusive_access_and_removes_only_the_selected_store() {
    let (parent, dir, token) = fixture().await;
    let sibling = dir.with_file_name("other");
    let mut other = grant();
    other.scope.project = ProjectId::new("two").unwrap();
    let neighbor = SqliteStorage::init(sibling.clone(), other).await.unwrap();
    let copy = dir.with_file_name("outside.db");
    fs::copy(dir.join("memory.db"), &copy).unwrap();
    let original = fs::read(&copy).unwrap();

    let active = SqliteStorage::open(dir.clone(), grant()).await.unwrap();
    assert_eq!(delete(&dir, &token).await, Err(StorageError::Busy));
    let counts = active.usage().await.unwrap();
    assert_eq!((counts.records, counts.revisions), (1, 1));
    active.close().await;

    delete(&dir, &token).await.unwrap();
    assert!(!dir.exists());
    assert_eq!(
        delete(&dir, &token).await,
        Err(StorageError::NotInitialized)
    );
    assert_eq!(fs::read(&copy).unwrap(), original);
    assert_eq!(neighbor.stats().await.unwrap().total, 0);
    neighbor.close().await;
    assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 2);

    let new = SqliteStorage::init(dir.clone(), grant()).await.unwrap();
    assert_eq!(new.usage().await.unwrap().records, 0);
    let current = new.store_generation().await.unwrap();
    assert_ne!(token, current);
    new.close().await;
    assert_eq!(delete(&dir, &token).await, Err(StorageError::StoreChanged));
    assert!(dir.join("memory.db").is_file());
    delete(&dir, &current).await.unwrap();
}

// Windows cannot lock a directory.
#[cfg(unix)]
#[tokio::test]
async fn retirement_and_directory_ownership_checks_exclude_each_other() {
    let (_parent, dir, token) = fixture().await;
    let checking = fs::File::open(&dir).unwrap();
    checking.try_lock_shared().unwrap();
    assert_eq!(delete(&dir, &token).await, Err(StorageError::Busy));
    assert!(dir.join("memory.db").is_file());
    checking.unlock().unwrap();

    // Simulate retirement holding the directory lock before rename.
    checking.try_lock().unwrap();
    assert!(matches!(
        SqliteStorage::open(dir.clone(), grant()).await,
        Err(StorageError::Busy)
    ));
    assert!(matches!(
        SqliteStorage::init(dir.clone(), grant()).await,
        Err(StorageError::Busy)
    ));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    drop(checking);
    delete(&dir, &token).await.unwrap();
    assert!(!dir.exists());
}

#[tokio::test]
async fn authorization_scope_and_generation_are_independent_preconditions() {
    let (_parent, dir, token) = fixture().await;
    let db = dir.join("memory.db");
    let mut denied = grant();
    denied.allow_permanent_delete = false;
    let mut wrong_project = grant();
    wrong_project.scope.project = ProjectId::new("two").unwrap();
    let mut wrong_workspace = grant();
    wrong_workspace.scope.workspace = WorkspaceId::new("elsewhere").unwrap();
    let original = fs::read(&db).unwrap();
    for (request, error) in [
        (denied, StorageError::DeletionNotGranted),
        (wrong_project, StorageError::GrantMismatch),
        (wrong_workspace, StorageError::GrantMismatch),
    ] {
        let result = SqliteStorage::delete_project(dir.clone(), request, token.clone()).await;
        assert_eq!(result, Err(error));
        assert_eq!(fs::read(&db).unwrap(), original);
    }

    // Give the disposable fixture the epoch of a previously restored store.
    let epoch = format!("restored-{}", uuid::Uuid::new_v4().simple());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("UPDATE store_meta SET generation = ?1", [&epoch])
        .unwrap();
    assert_eq!(delete(&dir, &token).await, Err(StorageError::StoreChanged));
    let stale = format!("restored-{}", uuid::Uuid::new_v4().simple());
    let refused = SqliteStorage::delete_project(dir.clone(), grant(), stale).await;
    assert_eq!(refused, Err(StorageError::StoreChanged));
    SqliteStorage::delete_project(dir.clone(), grant(), epoch)
        .await
        .unwrap();
    assert!(!dir.exists());
}

#[tokio::test]
async fn refuses_a_database_with_an_unrelated_table_even_when_scope_matches() {
    let (_parent, dir, token) = fixture().await;
    let db = dir.join("memory.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("CREATE TABLE unrelated (value TEXT)", [])
        .unwrap();
    let original = fs::read(&db).unwrap();
    assert_eq!(
        delete(&dir, &token).await,
        Err(StorageError::UnsupportedSchema)
    );
    assert_eq!(fs::read(&db).unwrap(), original);
}

#[tokio::test]
async fn unrelated_files_links_and_unrecovered_journals_stay_untouched() {
    for name in [
        "personal.txt",
        "memory.lock",
        "memory.db-wal",
        "memory.db-shm",
        "memory.db-journal",
        "subdirectory",
        "alias",
    ] {
        let (_parent, dir, token) = fixture().await;
        let extra = dir.join(name);
        let db = dir.join("memory.db");
        let before = fs::read(&db).unwrap();
        match name {
            "subdirectory" => fs::create_dir(&extra).unwrap(),
            "alias" => platform::link(&db, &extra),
            _ => platform::write_private(&extra, b"keep"),
        }
        assert_eq!(
            delete(&dir, &token).await,
            Err(StorageError::UnsafePath),
            "{name}"
        );
        assert_eq!(fs::read(&db).unwrap(), before);
        match name {
            "subdirectory" => assert!(extra.is_dir()),
            "alias" => assert!(extra.is_symlink()),
            _ => assert_eq!(fs::read(extra).unwrap(), b"keep"),
        }
    }
}

#[tokio::test]
async fn rejects_unsafe_directory_and_shared_database() {
    let (_parent, dir, token) = fixture().await;
    let alias = dir.with_file_name("link");
    platform::link_dir(&dir, &alias);
    assert_eq!(delete(&alias, &token).await, Err(StorageError::UnsafePath));
    platform::share(&dir, 0o755);
    assert_eq!(delete(&dir, &token).await, Err(StorageError::UnsafePath));
    platform::make_private(&dir);
    fs::hard_link(dir.join("memory.db"), dir.with_file_name("linked")).unwrap();
    assert_eq!(delete(&dir, &token).await, Err(StorageError::UnsafePath));
    assert!(dir.join("memory.db").is_file());
}
