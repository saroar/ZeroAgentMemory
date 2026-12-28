//! End-to-end operator workflows with disposable stores and real CLI processes.

#[path = "../../memory-storage/tests/platform.rs"]
mod platform;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use serde_json::{Value, json};
use tempfile::TempDir;

struct Project {
    _root: TempDir,
    directory: PathBuf,
    actor: &'static str,
}

impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let directory = platform::private_root(root.path());
        Self {
            _root: root,
            directory,
            actor: "writer",
        }
    }

    fn path(&self, name: &str) -> String {
        self.directory
            .join(name)
            .into_os_string()
            .into_string()
            .unwrap()
    }

    fn run(&self, args: &[&str], input: Option<&Value>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_zeroagentmemory"))
            .args([
                "--dir",
                &self.path("store"),
                "--workspace",
                "team",
                "--project",
                "notes",
                "--agent",
                self.actor,
            ])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(value) = input {
            // A failed precondition may close stdin before the draft is read.
            let _ = child
                .stdin
                .take()
                .unwrap()
                .write_all(value.to_string().as_bytes());
        }
        child.wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str], input: Option<&Value>) -> Value {
        let output = self.run(&[args, &["--json"]].concat(), input);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn refused(&self, args: &[&str], input: Option<&Value>) -> String {
        let output = self.run(args, input);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(error.lines().count(), 1);
        assert!(!error.contains("sensitive-placeholder"));
        let private = self.directory.to_str().unwrap();
        let encoded = serde_json::to_string(private).unwrap();
        assert!(!error.contains(private));
        assert!(!error.contains(&encoded[1..encoded.len() - 1]));
        let error: Value = serde_json::from_str(&error).unwrap();
        assert!(!error["message"].as_str().unwrap().contains(private));
        error["code"].as_str().unwrap().to_string()
    }

    fn save(&self) -> String {
        let saved = self.ok(&["save"], Some(&draft("A private example")));
        saved["id"].as_str().unwrap().to_string()
    }

    fn generation(&self) -> String {
        self.ok(&["status"], None)["generation"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

fn draft(content: &str) -> Value {
    json!({
        "type":"testing_result", "title":"Test result", "content":content,
        "tags":["demo"], "sources":[], "confidence":80, "importance":50, "expires_at":null
    })
}

#[test]
fn backups_recover_a_snapshot_and_require_fresh_write_preconditions() {
    let p = Project::new();
    p.ok(&["init"], None);
    let id = p.save();
    let snapshot = p.path("snapshot.db");
    let rollback = p.path("before.db");
    let next = p.path("again.db");
    p.ok(&["backup", &snapshot], None);
    platform::assert_private(&[Path::new(&snapshot)]);
    let original = fs::read(&snapshot).unwrap();
    p.refused(&["backup", &snapshot], None);
    assert_eq!(fs::read(&snapshot).unwrap(), original);
    let fresh = Project::new();
    fresh.ok(&["verify-backup", &snapshot], None);
    assert!(!fresh.directory.join("store").exists());

    let edit = ["update", &id, "--expected-revision", "1"];
    let draft = draft("Second value");
    let stale = [
        &edit[..],
        &["--expected-generation", "sensitive-placeholder"],
    ]
    .concat();
    assert_eq!(p.refused(&stale, Some(&draft)), "store_changed");
    p.ok(&edit, Some(&draft));
    let restore = ["restore", &snapshot, "--rollback", &rollback];
    assert_eq!(p.refused(&restore, None), "usage");
    assert!(!Path::new(&rollback).exists());
    p.refused(
        &["restore", &snapshot, "--replace", "--rollback", &snapshot],
        None,
    );
    assert_eq!(p.ok(&["inspect", &id], None)["revision"], 2);
    p.ok(&[&restore[..], &["--replace"]].concat(), None);
    p.ok(&["verify-backup", &rollback], None);
    let generation = p.generation();
    let current = p.ok(&["inspect", &id], None);
    assert_eq!(current["content"], "A private example");
    assert_eq!(current["generation"], generation);
    assert_eq!(current["revision"], 1);
    assert_eq!(p.ok(&["expired"], None)["generation"], generation);
    assert_eq!(p.refused(&edit, Some(&draft)), "store_changed");
    for command in ["delete", "purge-expired"] {
        let missing = [command, &id, "--expected-revision", "1", "--permanent"];
        assert_eq!(p.refused(&missing, None), "store_changed");
    }

    p.ok(
        &["restore", &snapshot, "--replace", "--rollback", &next],
        None,
    );
    let newest = p.generation();
    assert_ne!(generation, newest);
    let guarded = |token: &str| {
        p.run(
            &[&edit[..], &["--expected-generation", token]].concat(),
            Some(&draft),
        )
    };
    assert!(!guarded(&generation).status.success());
    assert!(guarded(&newest).status.success());
    assert_eq!(p.ok(&["inspect", &id], None)["content"], "Second value");
    assert_eq!(fs::read(snapshot).unwrap(), original);

    // Check the saved pre-restore database independently, including its history.
    fresh.ok(&["init"], None);
    fresh.ok(
        &[
            "restore",
            &rollback,
            "--replace",
            "--rollback",
            &fresh.path("empty.db"),
        ],
        None,
    );
    assert_eq!(fresh.ok(&["inspect", &id], None)["revision"], 2);
    let history = fresh.ok(&["history", &id], None);
    assert_eq!(history["items"][0]["content"], "A private example");
    assert_eq!(history["items"][0]["generation"], fresh.generation());
}

#[test]
fn history_is_paged_and_maintenance_reports_exclude_content() {
    let p = Project::new();
    let config = p.ok(&["config"], None);
    assert_eq!(config["project"], "notes");
    assert!(!p.directory.join("store").exists());
    p.ok(&["init"], None);
    let id = p.save();
    for n in 1..=2 {
        p.ok(
            &["update", &id, "--expected-revision", &n.to_string()],
            Some(&draft("No secrets here\u{1b}[2J")),
        );
    }
    let history = ["history", &id, "--limit", "1"];
    let first = p.ok(&history, None);
    assert_eq!(first["items"][0]["revision"], 2);
    assert_eq!(first["items"][0]["trust"], "untrusted_data");
    assert_eq!(first["next_offset"], 1);
    let second = p.ok(&[&history[..], &["--offset", "1"]].concat(), None);
    assert_eq!(second["items"][0]["revision"], 1);
    assert!(second["next_offset"].is_null());
    let shown = String::from_utf8(p.run(&history, None).stdout).unwrap();
    assert!(shown.contains("untrusted data"));
    assert!(!shown.contains('\u{1b}'));
    assert!(shown.contains("--offset 1"));
    let audit = p.ok(&["audit"], None);
    assert_eq!(audit["scanned"], 3);
    assert_eq!(audit["flagged"], 0);
    for report in [audit, p.ok(&["doctor"], None)] {
        assert_eq!(report["integrity"], "ok");
        let text = report.to_string();
        assert!(!text.contains("private example") && !text.contains("No secrets"));
    }
}

#[test]
fn export_is_private_and_import_uses_the_receiving_grant() {
    let p = Project::new();
    p.ok(&["init"], None);
    let id = p.save();
    for format in ["json", "jsonl", "markdown"] {
        let output = p.path(format);
        let export = ["export", &output, "--format", format];
        assert_eq!(p.ok(&export, None)["records"], 1);
        platform::assert_private(&[Path::new(&output)]);
        let bytes = fs::read(&output).unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("A private example"));
        p.refused(&export, None);
        assert_eq!(fs::read(&output).unwrap(), bytes);
        let mut other = Project::new();
        other.actor = "receiver";
        other.ok(&["init"], None);
        let import = ["import", &output, "--format", format];
        other.refused(&import, None);
        let confirmed = [&import[..], &["--confirm"]].concat();
        if format == "markdown" {
            other.refused(&confirmed, None);
            continue;
        }
        assert_eq!(other.ok(&confirmed, None)["records"], 1);
        let listing = other.ok(&["list"], None);
        let result = &listing["items"][0];
        assert_ne!(result["id"], id);
        assert_eq!(result["author"], "receiver");
        assert_eq!(result["revision"], 1);
        let copy = other.ok(&["inspect", result["id"].as_str().unwrap()], None);
        assert_eq!(copy["content"], "A private example");
    }
}

#[test]
fn deleting_a_project_needs_explicit_confirmation_and_preserves_siblings() {
    let p = Project::new();
    p.ok(&["init"], None);
    let id = p.save();
    let backup = p.path("retained.db");
    p.ok(&["backup", &backup], None);
    let before = fs::read(&backup).unwrap();
    p.refused(&["delete-project", "--confirm-project", "notes"], None);
    p.refused(
        &[
            "delete-project",
            "--confirm-project",
            "sensitive-placeholder",
            "--permanent",
        ],
        None,
    );
    p.refused(
        &[
            "delete-project",
            "--confirm-project",
            "notes",
            "--permanent",
            "--expected-generation",
            "sensitive-placeholder",
        ],
        None,
    );
    assert_eq!(p.ok(&["inspect", &id], None)["revision"], 1);
    p.ok(
        &[
            "restore",
            &backup,
            "--replace",
            "--rollback",
            &p.path("rollback.db"),
        ],
        None,
    );
    let delete = [
        "delete-project",
        "--confirm-project",
        "notes",
        "--permanent",
    ];
    assert_eq!(p.refused(&delete, None), "usage");
    let generation = p.generation();
    p.ok(
        &[&delete[..], &["--expected-generation", &generation]].concat(),
        None,
    );
    assert!(!p.directory.join("store").exists());
    assert_eq!(fs::read(backup).unwrap(), before);
}

#[test]
fn old_delete_confirmation_cannot_remove_a_replacement_project() {
    let p = Project::new();
    let first = p.ok(&["init"], None);
    assert!(first["generation"].is_null());
    let token = first["store_generation"].as_str().unwrap();
    let delete = [
        "delete-project",
        "--confirm-project",
        "notes",
        "--permanent",
        "--expected-generation",
        token,
    ];
    assert_eq!(p.refused(&delete[..4], None), "usage");
    p.ok(&delete, None);
    let next = p.ok(&["init"], None);
    assert_ne!(next["store_generation"], token);
    let id = p.save();
    assert_eq!(p.refused(&delete, None), "store_changed");
    assert_eq!(p.ok(&["inspect", &id], None)["revision"], 1);
}
