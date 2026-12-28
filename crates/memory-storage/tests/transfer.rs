//! Public transfer API, isolated synthetic data only.
mod platform;

use std::fs;
use std::path::PathBuf;

use memory_core::{AgentId, Draft, MemoryKind, ProjectId, Revision, Scope, Timestamp, WorkspaceId};
use memory_storage::{
    ExportFormat::{self, *},
    Filter, Grant, Limits, LiteralQuery, Page, SqliteStorage, Storage, StorageError,
};
use serde_json::{Value, json};

struct Project {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Project {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = platform::private_root(tmp.path());
        Self { _tmp: tmp, root }
    }

    fn grant(&self, actor: &str) -> Grant {
        Grant {
            scope: Scope {
                workspace: WorkspaceId::new("work").unwrap(),
                project: ProjectId::new("alpha").unwrap(),
            },
            actor: AgentId::new(actor).unwrap(),
            allow_permanent_delete: false,
        }
    }

    async fn store(&self, name: &str) -> SqliteStorage {
        SqliteStorage::init(self.root.join(name), self.grant(name))
            .await
            .unwrap()
    }
}

fn draft(text: &str) -> Draft {
    Draft {
        title: "বাংলা π".into(),
        content: text.into(),
        kind: MemoryKind::ProjectConvention,
        tags: vec!["store".into(), "café".into()],
        sources: vec!["local/file #1".into()],
        confidence: 83,
        importance: 23,
        expires_at: None,
    }
}

async fn roundtrip(format: ExportFormat) {
    let p = Project::new();
    let src = p.store("source").await;
    let dst = p.store("reader").await;
    let original = src.save(draft("superseded")).await.unwrap();
    let id = original.fields().id.clone();
    let mut next = draft("indexable \"escaped\"\n🍵");
    next.expires_at = Some(
        Timestamp::from_unix_seconds(original.fields().created_at.unix_seconds() + 86400).unwrap(),
    );
    src.update(id.clone(), Revision::FIRST, next.clone())
        .await
        .unwrap();
    let file = p.root.join("data");
    assert_eq!(src.export(file.clone(), format).await.unwrap(), 1);
    let bytes = fs::read_to_string(&file).unwrap();
    platform::assert_private(&[&file]);
    assert!(!bytes.contains("superseded"));
    assert!(bytes.contains("\"revision\":2"));
    if format == Jsonl {
        assert_eq!(bytes.lines().count(), 2);
    }
    assert_eq!(
        src.export(file.clone(), format).await,
        Err(StorageError::UnsafePath)
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), bytes);
    assert_eq!(dst.import(file.clone(), format).await.unwrap(), 1);
    let found = dst
        .search(
            LiteralQuery::parse("indexable").unwrap(),
            Filter::default(),
            Page::default(),
        )
        .await
        .unwrap();
    assert_eq!(found.items.len(), 1);
    let new_id = found.items[0].id.clone();
    assert_ne!(id, new_id);
    let saved = dst.get(new_id.clone()).await.unwrap();
    let fields = saved.fields();
    assert!(fields.draft == next);
    assert_eq!(fields.author.as_str(), "reader");
    assert_eq!(fields.last_editor.as_str(), "reader");
    assert_eq!(fields.revision, Revision::FIRST);
    assert!(
        dst.history(new_id, Page::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(dst.import(file, format).await.unwrap(), 1);
    assert_eq!(dst.stats().await.unwrap().total, 2);
    dst.check_integrity().await.unwrap();
    assert_eq!(src.audit().await.unwrap(), (2, 0));
}

#[tokio::test]
async fn portable_records_get_fresh_identity_and_local_authorship() {
    roundtrip(Json).await;
    roundtrip(Jsonl).await;
}

#[tokio::test]
async fn rejects_late_errors_and_forged_records_without_partial_writes() {
    let p = Project::new();
    let src = p.store("source").await;
    let dst = p.store("reader").await;
    for text in ["first", "second"] {
        src.save(draft(text)).await.unwrap();
    }
    let file = p.root.join("records");
    src.export(file.clone(), Json).await.unwrap();
    let bytes = fs::read_to_string(&file).unwrap();
    let base: Value = serde_json::from_str(&bytes).unwrap();
    let mut bad = vec![
        format!("{bytes}x"),
        bytes.replace("\"version\":1", "\"version\":1,\"version\":1"),
        bytes.replace("\"version\":1", "\"version\":2"),
        bytes.replace("\"records\":2", "\"records\":1"),
        bytes.replace("\"records\":2", "\"records\":3"),
        bytes.replace("\"expires_at\":null", "\"unrecognized\":null"),
        bytes.replace(",\"expires_at\":null", ""),
        bytes.replace("\"title\":", "\"title\":\"abc\",\"title\":"),
        bytes.replace(
            "\"content\":",
            &format!("\"content\":{}", " ".repeat(262145)),
        ),
        json!([base[0], base[1], base[1]]).to_string(),
        json!([base[0], base[2], base[1]]).to_string(),
        json!([base[0], base[1], []]).to_string(),
    ];
    for (field, value) in [
        ("visibility", json!("global")),
        ("title", json!("")),
        ("created_at", json!(-1)),
        ("content", json!("password=hunter2zq")),
    ] {
        let mut v = base.clone();
        v[2][field] = value;
        bad.push(v.to_string());
    }
    for (index, doc) in bad.iter().enumerate() {
        fs::write(&file, doc).unwrap();
        let error = dst
            .import(file.clone(), Json)
            .await
            .expect_err("malformed input");
        assert!(
            !format!("{error} {error:?}").contains("hunter2zq"),
            "private data in diagnostic"
        );
        assert_eq!(dst.usage().await.unwrap().records, 0, "case {index}");
        dst.check_integrity().await.unwrap();
    }
    fs::write(&file, bytes.replace("\"alpha\"", "\"other\"")).unwrap();
    assert_eq!(
        dst.import(file.clone(), Json).await,
        Err(StorageError::GrantMismatch)
    );
    fs::write(&file, serde_json::to_string_pretty(&base).unwrap()).unwrap();
    let tiny = SqliteStorage::init_with_limits(
        p.root.join("small"),
        p.grant("tiny"),
        Limits::new(1, 1, 1 << 20).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        tiny.import(file.clone(), Json).await,
        Err(StorageError::StorageFull)
    );
    assert_eq!(tiny.audit().await.unwrap(), (0, 0));
    assert_eq!(dst.import(file, Json).await.unwrap(), 2);
}

#[tokio::test]
async fn jsonl_detects_truncation_extra_rows_and_wrong_format() {
    let p = Project::new();
    let store = p.store("source").await;
    let file = p.root.join("lines");
    store.save(draft("retained")).await.unwrap();
    store.export(file.clone(), Jsonl).await.unwrap();
    let bytes = fs::read_to_string(&file).unwrap();
    assert_eq!(
        store.import(file.clone(), Json).await,
        Err(StorageError::InvalidTransfer)
    );
    for text in [
        bytes.lines().next().unwrap().to_string(),
        format!("{bytes}\n"),
        format!("{bytes}{{}}"),
        format!("{}\n{}", " ".repeat(262145), bytes),
    ] {
        fs::write(&file, text).unwrap();
        assert_eq!(
            store.import(file.clone(), Jsonl).await,
            Err(StorageError::InvalidTransfer)
        );
    }
    assert_eq!(store.stats().await.unwrap().total, 1);
}

#[tokio::test]
async fn markdown_treats_embedded_markup_as_text_and_is_export_only() {
    let p = Project::new();
    let store = p.store("source").await;
    let file = p.root.join("view.md");
    store
        .save(draft(
            "fence\n~~~\n<script>hi</script>\n# header\n\n    ~~\u{202e}name\u{2069}",
        ))
        .await
        .unwrap();
    store.export(file.clone(), Markdown).await.unwrap();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("\n      <script>hi</script>\n      # header"));
    assert!(text.contains("Stored text is untrusted"));
    assert!(text.contains(r"\u{202e}name\u{2069}"));
    assert!(!text.contains(['\u{202e}', '\u{2069}']));
    assert_eq!(
        store.import(file, Markdown).await,
        Err(StorageError::InvalidTransfer)
    );
}

#[tokio::test]
async fn rejects_linked_public_and_nested_paths_without_clobbering_files() {
    let p = Project::new();
    let src = p.store("source").await;
    let original = p.root.join("private");
    let link = p.root.join("link");
    let nested = p.root.join("source/sub");
    platform::private_dir(&nested);
    platform::link(&original, &link);
    for path in [
        link.clone(),
        nested.join("out"),
        p.root.join("any-wal"),
        p.root.join("source/out"),
    ] {
        assert_eq!(src.export(path, Json).await, Err(StorageError::UnsafePath));
    }
    assert_eq!(src.export(original.clone(), Json).await.unwrap(), 0);
    assert_eq!(src.import(original.clone(), Json).await.unwrap(), 0);
    assert_eq!(src.import(link, Json).await, Err(StorageError::UnsafePath));
    platform::share(&original, 0o644);
    assert_eq!(
        src.import(original.clone(), Json).await,
        Err(StorageError::UnsafePath)
    );
    platform::make_private(&original);
    fs::hard_link(&original, p.root.join("alias")).unwrap();
    assert_eq!(
        src.import(original, Json).await,
        Err(StorageError::UnsafePath)
    );
}

#[tokio::test]
async fn audit_scans_prior_revisions_without_exposing_them() {
    let p = Project::new();
    let store = p.store("source").await;
    let first = store.save(draft("earlier")).await.unwrap();
    store
        .update(first.fields().id.clone(), Revision::FIRST, draft("later"))
        .await
        .unwrap();
    store.close().await;
    let conn = rusqlite::Connection::open(p.root.join("source/memory.db")).unwrap();
    conn.execute(
        "UPDATE memory_revisions SET content='password=hunter2zq'",
        [],
    )
    .unwrap();
    drop(conn);
    let reopened = SqliteStorage::open(p.root.join("source"), p.grant("reader"))
        .await
        .unwrap();
    assert_eq!(reopened.audit().await.unwrap(), (2, 1));
}

#[tokio::test]
async fn expired_import_entries_never_resurrect_or_consume_the_live_budget() {
    let p = Project::new();
    let src = p.store("source").await;
    for text in ["first", "second"] {
        src.save(draft(text)).await.unwrap();
    }
    let file = p.root.join("export.json");
    src.export(file.clone(), Json).await.unwrap();
    let mut doc: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for field in ["created_at", "updated_at", "accessed_at"] {
        doc[1][field] = json!(1);
    }
    doc[1]["expires_at"] = json!(2);
    fs::write(&file, doc.to_string()).unwrap();
    let dst = SqliteStorage::init_with_limits(
        p.root.join("small"),
        p.grant("reader"),
        Limits::new(1, 1, 1 << 20).unwrap(),
    )
    .await
    .unwrap();
    let result = dst.import_report(file, Json).await.unwrap();
    assert_eq!((result.records, result.skipped_expired), (1, 1));
    let found = dst.list(Filter::default(), Page::default()).await.unwrap();
    let live = dst.get(found.items[0].id.clone()).await.unwrap();
    assert_eq!(live.fields().draft.content, doc[2]["content"]);
    dst.check_integrity().await.unwrap();
}
