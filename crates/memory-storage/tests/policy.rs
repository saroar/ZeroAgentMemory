//! Operator patterns in the store and the private file they come from. All
//! values are synthetic.
mod platform;

use std::fs;
use std::path::PathBuf;

use memory_core::{
    AgentId, Draft, Field, MemoryKind, ProjectId, Revision, Scope, Timestamp, WorkspaceId,
};
use memory_storage::{
    Category, ExportFormat, Filter, Finding, Grant, InvalidPatterns, Limits, Page,
    PatternFileError, SecretPolicy, SqliteStorage, Storage, StorageError, read_patterns,
};
use serde_json::{Value, json};

const PATTERN: &str = "ACME-[0-9]{6}";
const MATCH: &str = "ticket ACME-123456";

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

    async fn init(&self, name: &str, policy: SecretPolicy) -> SqliteStorage {
        let directory = self.root.join(name);
        SqliteStorage::init_with_policy(directory, grant(), Limits::default(), policy)
            .await
            .unwrap()
    }

    async fn open(&self, name: &str, policy: SecretPolicy) -> SqliteStorage {
        SqliteStorage::open_with_policy(self.root.join(name), grant(), policy)
            .await
            .unwrap()
    }

    fn file(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join(name);
        platform::write_private(&path, contents);
        path
    }
}

fn grant() -> Grant {
    Grant {
        scope: Scope {
            workspace: WorkspaceId::new("work").unwrap(),
            project: ProjectId::new("alpha").unwrap(),
        },
        actor: AgentId::new("tester").unwrap(),
        allow_permanent_delete: false,
    }
}

fn policy() -> SecretPolicy {
    SecretPolicy::with_patterns(PATTERN.as_bytes()).unwrap()
}

fn draft(content: &str) -> Draft {
    Draft {
        kind: MemoryKind::TestingResult,
        title: "Result".into(),
        content: content.into(),
        tags: vec!["demo".into()],
        sources: vec![],
        importance: 50,
        confidence: 50,
        expires_at: None,
    }
}

fn refusal(field: Field) -> Option<StorageError> {
    let category = Category::OperatorPattern;
    Some(StorageError::Sensitive(Finding { category, field }))
}

#[tokio::test]
async fn saves_and_updates_are_refused_without_a_trace() {
    let p = Project::new();
    let store = p.init("store", policy()).await;
    let content = refusal(Field::Content);
    assert_eq!(store.save(draft(MATCH)).await.err(), content);
    let mut tagged = draft("clean");
    tagged.tags = vec!["ACME-123456".into()];
    let tags = refusal(Field::Tags);
    assert_eq!(store.save(tagged.clone()).await.err(), tags);
    // The built-in checks still come with it.
    let built_in = store.save(draft("password=hunter2zq")).await.err();
    assert!(matches!(built_in, Some(StorageError::Sensitive(found))
        if found.category == Category::CredentialAssignment));
    assert_eq!(store.usage().await.unwrap().records, 0);

    let saved = store.save(draft("clean")).await.unwrap();
    let id = saved.fields().id.clone();
    let update = |draft| store.update(id.clone(), Revision::FIRST, draft);
    assert_eq!(update(draft(MATCH)).await.err(), content);
    assert_eq!(update(tagged).await.err(), tags);
    assert!(store.get(id.clone()).await.unwrap() == saved);
    assert_eq!(store.usage().await.unwrap().revisions, 0);
    store.check_integrity().await.unwrap();
    store.close().await;

    // Nothing remembers the policy, so the next process has to bring it again.
    let plain = SqliteStorage::open(p.root.join("store"), grant())
        .await
        .unwrap();
    plain.save(draft(MATCH)).await.unwrap();
}

#[tokio::test]
async fn an_import_is_refused_whole_even_for_an_expired_entry() {
    let p = Project::new();
    let source = p.init("source", SecretPolicy::default()).await;
    for text in ["first", "second", "third"] {
        source.save(draft(text)).await.unwrap();
    }
    let exported = p.root.join("export.json");
    let format = ExportFormat::Json;
    source.export(exported.clone(), format).await.unwrap();
    let clean: Value = serde_json::from_slice(&fs::read(exported).unwrap()).unwrap();
    let mut last = clean.clone();
    last[3]["content"] = json!(MATCH);
    let mut metadata = clean.clone();
    metadata[3]["sources"] = json!(["ACME-123456"]);
    let mut expired = clean.clone();
    for field in ["created_at", "updated_at", "accessed_at"] {
        expired[2][field] = json!(1);
    }
    expired[2]["expires_at"] = json!(2);
    expired[2]["content"] = json!(MATCH);

    let store = p.init("reader", policy()).await;
    let plain = p.init("plain", SecretPolicy::default()).await;
    let lines = |document: &Value| -> String {
        let entries = document.as_array().unwrap();
        entries.iter().map(|entry| format!("{entry}\n")).collect()
    };
    for (document, field, live) in [
        (&last, Field::Content, 3),
        (&metadata, Field::Sources, 3),
        (&expired, Field::Content, 2),
    ] {
        for (format, text) in [
            (ExportFormat::Json, document.to_string()),
            (ExportFormat::Jsonl, lines(document)),
        ] {
            let file = p.file("import", text);
            let refused = store.import(file.clone(), format).await.err();
            assert_eq!(refused, refusal(field));
            assert_eq!(store.usage().await.unwrap().records, 0);
            store.check_integrity().await.unwrap();
            // Without the policy the same file is acceptable.
            assert_eq!(plain.import(file, format).await, Ok(live));
        }
    }
    let file = p.file("import", clean.to_string());
    assert_eq!(store.import(file, format).await, Ok(3));
}

#[tokio::test]
async fn an_audit_covers_history_and_expired_records() {
    let p = Project::new();
    let store = p.init("store", SecretPolicy::default()).await;
    let edited = store.save(draft(MATCH)).await.unwrap();
    let id = edited.fields().id.clone();
    let update = store.update(id, Revision::FIRST, draft("clean"));
    update.await.unwrap();
    let mut brief = draft(MATCH);
    let later = edited.fields().created_at.unix_seconds() + 86_400;
    brief.expires_at = Some(Timestamp::from_unix_seconds(later).unwrap());
    let brief = store.save(brief).await.unwrap().fields().id.clone();
    store.close().await;
    let conn = rusqlite::Connection::open(p.root.join("store/memory.db")).unwrap();
    let expire = "UPDATE memories SET created_at = 1, updated_at = 1, accessed_at = 1,
                  expires_at = 2 WHERE id = ?1";
    assert_eq!(conn.execute(expire, [brief.as_str()]), Ok(1));
    drop(conn);

    let plain = p.open("store", SecretPolicy::default()).await;
    assert_eq!(plain.audit().await, Ok((3, 0)));
    plain.close().await;
    let store = p.open("store", policy()).await;
    assert_eq!(
        store
            .list_expired(Page::default())
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    assert_eq!(store.audit().await, Ok((3, 2)));

    // A backup is a full copy. It neither scans nor drops anything.
    let backup = p.root.join("backup.db");
    store.backup(backup.clone()).await.unwrap();
    let scope = grant().scope;
    SqliteStorage::verify_backup(backup, scope).await.unwrap();
    let listed = store.list(Filter::default(), Page::default()).await;
    assert_eq!(listed.unwrap().items.len(), 1);
}

#[tokio::test]
async fn patterns_are_only_read_from_a_private_file_outside_every_store() {
    let p = Project::new();
    p.init("store", SecretPolicy::default()).await.close().await;
    let good = p.file("patterns", format!("{PATTERN}\n"));
    let policy = read_patterns(&good).unwrap();
    assert!(policy.scan(&draft(MATCH)).is_err());
    assert_eq!(fs::read_to_string(&good).unwrap(), format!("{PATTERN}\n"));

    let public = p.file("public", PATTERN);
    platform::share(&public, 0o644);
    let linked = p.root.join("linked");
    platform::link(&good, &linked);
    let twice = p.file("twice", PATTERN);
    fs::hard_link(&twice, p.root.join("alias")).unwrap();
    let shared = p.root.join("shared");
    let nested = p.root.join("store/nested");
    fs::create_dir(&shared).unwrap();
    platform::share(&shared, 0o755);
    platform::private_dir(&nested);
    let missing = p.root.join("missing");
    for path in [
        missing.clone(),
        missing.join("patterns"),
        PathBuf::from("patterns"),
        PathBuf::new(),
        p.root.clone(),
        p.root.join("shared/../patterns"),
        public,
        linked,
        twice,
        p.file("shared/patterns", PATTERN),
        p.file("store/patterns", PATTERN),
        p.file("store/nested/patterns", PATTERN),
    ] {
        let error = read_patterns(&path).unwrap_err();
        assert_eq!(error, PatternFileError::Unavailable, "{path:?}");
        let shown = format!("{error} {error:?}");
        assert!(
            !shown.contains("patterns") && !shown.contains("ACME"),
            "private data in diagnostic"
        );
    }
}

#[test]
fn a_file_with_unusable_contents_is_refused_whole() {
    use InvalidPatterns as E;
    let p = Project::new();
    let endless = "ok\n".repeat(1 << 20);
    for (contents, expected) in [
        (&b""[..], E::Blank),
        (b"ACME-1\n\nACME-2", E::Blank),
        (b"ACME-1\nACME-(", E::Syntax),
        (b"ACME-1\n(ACME)?", E::MatchesEmpty),
        (b"ACME-\xff", E::UnsafeText),
        (endless.as_bytes(), E::TooLong),
    ] {
        let error = read_patterns(&p.file("patterns", contents)).unwrap_err();
        assert_eq!(error, PatternFileError::Invalid(expected));
        assert!(
            !format!("{error} {error:?}").contains("ACME"),
            "private data in diagnostic"
        );
    }
}
