//! Titles are read at one instant, up to a fixed number.

mod platform;

use std::{collections::HashSet, path::PathBuf};

use memory_core::{
    AgentId, Draft, Memory, MemoryId, MemoryKind, ProjectId, Revision, Scope, WorkspaceId,
};
use memory_storage::{
    Filter, Grant, LiteralQuery, MAX_TITLES, Page, Results, SqliteStorage, Stats, Storage,
    StorageError, Summary, Titles,
};
use rusqlite::Connection;
use tempfile::TempDir;

fn grant() -> Grant {
    Grant {
        scope: Scope {
            workspace: WorkspaceId::new("work").unwrap(),
            project: ProjectId::new("titles").unwrap(),
        },
        actor: AgentId::new("tester").unwrap(),
        allow_permanent_delete: false,
    }
}

fn draft(title: &str) -> Draft {
    Draft {
        kind: MemoryKind::TestingResult,
        title: title.into(),
        content: "text".into(),
        tags: vec!["shared".into()],
        sources: vec![],
        importance: 0,
        confidence: 0,
        expires_at: None,
    }
}

/// A closed store of `records` live records in one commit. Record `n` is
/// `copy{n}` and was edited `n` seconds before the first.
async fn filled(records: u32) -> (TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let directory = platform::private_root(root.path()).join("store");
    let store = SqliteStorage::init(directory.clone(), grant())
        .await
        .unwrap();
    store.save(draft("Title 1")).await.unwrap();
    store.close().await;
    tamper(
        &directory,
        &format!(
            "BEGIN;
             UPDATE memories SET id = 'copy1';
             WITH RECURSIVE copies (n) AS (
                 VALUES (2) UNION ALL SELECT n + 1 FROM copies WHERE n < {records}
             )
             INSERT INTO memories
             SELECT n, 'copy' || n, visibility, author, created_at - n, last_editor,
                    updated_at - n, accessed_at, revision, kind, 'Title ' || n, 'title ' || n,
                    content, tags, sources, importance, confidence, expires_at
             FROM copies JOIN memories ON row_id = 1;
             INSERT INTO memory_fts (rowid, title, content, tags)
             SELECT row_id, title, content, tags FROM memories WHERE row_id > 1;
             UPDATE store_limits SET records = {records};
             COMMIT;"
        ),
    );
    (root, directory)
}

/// Alters a closed store the way an outside tool could.
fn tamper(directory: &std::path::Path, sql: &str) {
    let conn = Connection::open(directory.join("memory.db")).unwrap();
    conn.execute_batch(sql).unwrap();
}

async fn open(directory: &std::path::Path) -> SqliteStorage {
    SqliteStorage::open(directory.to_owned(), grant())
        .await
        .unwrap()
}

fn ids(titles: &Titles) -> HashSet<&str> {
    titles.items.iter().map(|item| item.id.as_str()).collect()
}

#[tokio::test]
async fn the_most_recent_titles_are_returned_up_to_the_cap() {
    let (_root, directory) = filled(MAX_TITLES).await;
    let store = open(&directory).await;
    store.check_integrity().await.unwrap();
    let all = store.titles(Filter::default()).await.unwrap();
    assert!(all.complete);
    assert_eq!(ids(&all).len(), MAX_TITLES as usize);
    let last = format!("copy{MAX_TITLES}");
    for (item, number) in all.items.iter().zip(1..) {
        assert_eq!(item.id.as_str(), format!("copy{number}"));
        assert_eq!(item.title, format!("Title {number}"));
    }
    assert!(!format!("{all:?}").contains("Title 1"));

    // One more, and the oldest no longer fits.
    let mut newest = draft("Newest");
    newest.kind = MemoryKind::BugDiscovery;
    newest.tags.push("new".into());
    store.save(newest).await.unwrap();
    let most = store.titles(Filter::default()).await.unwrap();
    assert!(!most.complete);
    assert_eq!(ids(&most).len(), MAX_TITLES as usize);
    assert!(!ids(&most).contains(last.as_str()));

    // The cap counts matches, not records.
    let kinds = Filter {
        kinds: vec![MemoryKind::BugDiscovery],
        ..Filter::default()
    };
    let tags = Filter {
        tags: vec!["shared".into(), "new".into()],
        ..Filter::default()
    };
    for filter in [kinds, tags] {
        let found = store.titles(filter).await.unwrap();
        assert!(found.complete);
        assert_eq!(found.items.len(), 1);
        assert_eq!(found.items[0].title, "Newest");
    }
    let oversized = Filter {
        tags: vec!["x".into(); 17],
        ..Filter::default()
    };
    let refused = store.titles(oversized).await;
    assert_eq!(refused.err(), Some(StorageError::InvalidFilter));
    store.close().await;
}

#[tokio::test]
async fn edits_by_another_process_never_hide_a_title() {
    const RECORDS: u32 = 250;
    let (_root, directory) = filled(RECORDS).await;
    let (reader, writer) = (open(&directory).await, open(&directory).await);
    // Each edit moves the oldest record to the front, past any page boundary.
    let edits = async {
        for number in (RECORDS - 40..=RECORDS).rev() {
            let id = MemoryId::new(&format!("copy{number}")).unwrap();
            let edited = draft(&format!("Edited {number}"));
            writer.update(id, Revision::FIRST, edited).await.unwrap();
        }
    };
    let reads = async {
        for _ in 0..200 {
            let titles = reader.titles(Filter::default()).await.unwrap();
            assert!(titles.complete);
            assert_eq!(titles.items.len(), RECORDS as usize);
            assert_eq!(ids(&titles).len(), RECORDS as usize);
        }
    };
    tokio::join!(edits, reads);
    let titles = reader.titles(Filter::default()).await.unwrap();
    let edited = |title: &&str| title.starts_with("Edited ");
    let found = titles.items.iter().map(|item| item.title.as_str());
    assert_eq!(found.filter(edited).count(), 41);
    reader.close().await;
    writer.close().await;
}

#[tokio::test]
async fn expired_titles_are_left_out_and_oversized_ones_are_damage() {
    let (_root, directory) = filled(3).await;
    tamper(
        &directory,
        "UPDATE memories SET expires_at = updated_at + 1 WHERE row_id = 3;
         UPDATE memories SET updated_at = 1, created_at = 1, expires_at = 2 WHERE row_id = 3;",
    );
    let store = open(&directory).await;
    let live = store.titles(Filter::default()).await.unwrap();
    assert!(live.complete);
    assert_eq!(ids(&live), HashSet::from(["copy1", "copy2"]));
    store.close().await;

    for column in ["title", "id"] {
        let (_root, directory) = filled(2).await;
        tamper(
            &directory,
            &format!("UPDATE memories SET {column} = printf('%.*c', 257, 'x') WHERE row_id = 2;"),
        );
        let store = open(&directory).await;
        let damaged = store.titles(Filter::default()).await;
        assert_eq!(damaged.err(), Some(StorageError::Corrupt));
        store.close().await;
    }
}

#[tokio::test]
async fn matching_titles_are_found_at_any_age_up_to_the_cap() {
    const RECORDS: u32 = MAX_TITLES + 1;
    let (_root, directory) = filled(RECORDS).await;
    let store = open(&directory).await;
    let oldest = format!(" TITLE\u{a0} {RECORDS}");
    let found = store.titles_matching(Filter::default(), oldest).await;
    let found = found.unwrap();
    assert!(found.complete);
    assert_eq!(ids(&found), HashSet::from(["copy2001"]));
    let part = store.titles_matching(Filter::default(), "Title".into());
    let part = part.await.unwrap();
    assert!(part.complete && part.items.is_empty());
    store.close().await;

    // The cap counts matches, so one fewer makes the result complete.
    tamper(
        &directory,
        "UPDATE memories SET title = 'Same', normalized_title = 'same'",
    );
    for complete in [false, true] {
        let store = open(&directory).await;
        let found = store.titles_matching(Filter::default(), "SAME".into());
        let found = found.await.unwrap();
        assert_eq!(found.complete, complete);
        assert_eq!(ids(&found).len(), MAX_TITLES as usize);
        let kinds = Filter {
            kinds: vec![MemoryKind::BugDiscovery],
            ..Filter::default()
        };
        let other = store.titles_matching(kinds, "Same".into()).await.unwrap();
        assert!(other.complete && other.items.is_empty());
        store.close().await;
        tamper(
            &directory,
            "UPDATE memories SET title = 'Other', normalized_title = 'other' WHERE row_id = 1",
        );
    }
}

#[tokio::test]
async fn titles_match_by_the_same_rules_in_every_adapter() {
    let (_root, directory) = filled(1).await;
    let store = Listed(open(&directory).await);
    // Rust folds this Georgian capital, but the search index does not.
    let pairs = [
        ("\u{1c90}  Policy", "\u{10d0} policy"),
        ("GRÖẞE", "größe"),
        ("?!", " ?!"),
    ];
    for (one, two) in pairs {
        let mut saved = Vec::new();
        for title in [one, two] {
            let memory = store.save(draft(title)).await.unwrap();
            saved.push(memory.into_fields().id);
        }
        let expected = HashSet::from_iter(saved.iter().map(MemoryId::as_str));
        for title in [one, two] {
            let found = store.0.titles_matching(Filter::default(), title.into());
            let found = found.await.unwrap();
            assert!(found.complete);
            assert_eq!(ids(&found), expected, "{title}");
            let picked = store.titles_matching(Filter::default(), title.into());
            assert!(picked.await.unwrap() == found);
        }
    }
    store.0.close().await;
}

/// An adapter that knows nothing about titles.
struct Listed(SqliteStorage);

impl Storage for Listed {
    async fn save(&self, draft: Draft) -> Result<Memory, StorageError> {
        self.0.save(draft).await
    }

    async fn get(&self, id: MemoryId) -> Result<Memory, StorageError> {
        self.0.get(id).await
    }

    async fn update(
        &self,
        id: MemoryId,
        expected: Revision,
        draft: Draft,
    ) -> Result<Memory, StorageError> {
        self.0.update(id, expected, draft).await
    }

    async fn delete_permanently(
        &self,
        id: MemoryId,
        expected: Revision,
    ) -> Result<(), StorageError> {
        self.0.delete_permanently(id, expected).await
    }

    async fn list(&self, filter: Filter, page: Page) -> Result<Results<Summary>, StorageError> {
        self.0.list(filter, page).await
    }

    async fn search(
        &self,
        query: LiteralQuery,
        filter: Filter,
        page: Page,
    ) -> Result<Results<Summary>, StorageError> {
        self.0.search(query, filter, page).await
    }

    async fn history(&self, id: MemoryId, page: Page) -> Result<Results<Memory>, StorageError> {
        self.0.history(id, page).await
    }

    async fn stats(&self) -> Result<Stats, StorageError> {
        self.0.stats().await
    }
}

#[tokio::test]
async fn an_adapter_without_its_own_scan_admits_a_second_page() {
    let (_root, directory) = filled(100).await;
    let store = Listed(open(&directory).await);
    let whole = store.titles(Filter::default()).await.unwrap();
    assert!(whole.complete);
    assert!(whole == store.0.titles(Filter::default()).await.unwrap());

    store.save(draft("One more")).await.unwrap();
    let part = store.titles(Filter::default()).await.unwrap();
    assert!(!part.complete);
    assert_eq!(part.items.len(), 100);
    let whole = store.0.titles(Filter::default()).await.unwrap();
    assert!(whole.complete);
    assert_eq!(whole.items.len(), 101);

    // The oldest title is on the second page, which must not go unnoticed.
    let part = store.titles_matching(Filter::default(), "title 100".into());
    let part = part.await.unwrap();
    assert!(!part.complete && part.items.is_empty());
    let whole = store
        .0
        .titles_matching(Filter::default(), "title 100".into());
    let whole = whole.await.unwrap();
    assert!(whole.complete);
    assert_eq!(ids(&whole), HashSet::from(["copy100"]));
    store.0.close().await;
}
