//! Whole operator workflows on Windows through the real executable, in a
//! private NTFS directory of the current account. All values are synthetic.
#![cfg(windows)]

#[path = "../../memory-storage/tests/platform.rs"]
mod platform;

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio},
};

use serde_json::{Value, json};
use tempfile::TempDir;

struct Project {
    _root: TempDir,
    directory: PathBuf,
}

impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        // Spaces and letters outside the code page must not matter anywhere.
        let directory = platform::private_root(root.path()).join("Größe π メモ");
        platform::private_dir(&directory);
        Self {
            _root: root,
            directory,
        }
    }

    fn path(&self, name: &str) -> String {
        self.directory.join(name).to_str().unwrap().to_owned()
    }

    fn command(&self, store: &str, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zeroagentmemory"));
        command
            .args(["--dir", store, "--workspace", "team"])
            .args(["--project", "notes", "--agent", "writer"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, store: &str, args: &[&str], input: &str) -> Output {
        let mut child = self.command(store, args).spawn().unwrap();
        // The process may refuse before reading, which closes the pipe.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str], input: &str) -> Value {
        let args = [args, &["--json"]].concat();
        let output = self.run(&self.path("store"), &args, input);
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{args:?}: {error}");
        assert_eq!(error, "");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// The code of a command that must fail without naming any path.
    fn fails_at(&self, store: &str, args: &[&str], input: &str) -> String {
        let output = self.run(store, args, input);
        assert!(!output.status.success(), "{store} {args:?}");
        assert!(output.stdout.is_empty());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        let message = error["message"].as_str().unwrap();
        assert!(!message.contains("Größe"), "{message}");
        error["code"].as_str().unwrap().to_owned()
    }

    fn fails(&self, args: &[&str], input: &str) -> String {
        self.fails_at(&self.path("store"), args, input)
    }

    fn save(&self, content: &str) -> String {
        let saved = self.ok(&["save"], &draft(content));
        saved["id"].as_str().unwrap().to_owned()
    }

    fn token(&self) -> String {
        let status = self.ok(&["status"], "");
        status["store_generation"].as_str().unwrap().to_owned()
    }

    fn total(&self) -> Value {
        self.ok(&["status"], "")["stats"]["total"].clone()
    }

    fn serve(&self) -> Server {
        let mut child = self
            .command(&self.path("store"), &["serve"])
            .spawn()
            .unwrap();
        Server {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            last_id: 0,
        }
    }
}

/// An MCP session in a process of its own, which keeps the store open.
struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    last_id: u64,
}

impl Server {
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.last_id += 1;
        let request = json!({
            "jsonrpc": "2.0", "id": self.last_id, "method": "tools/call",
            "params": {
                "name": tool, "arguments": arguments,
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "0" },
                    "io.modelcontextprotocol/clientCapabilities": {}
                }
            }
        });
        writeln!(self.input, "{request}").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["result"]["isError"], json!(false), "{response}");
        response["result"]["structuredContent"].clone()
    }

    /// Ends the input, after which the server must stop cleanly.
    fn finish(mut self) {
        drop(self.input);
        assert!(self.child.wait().unwrap().success());
    }

    /// Ends the process at once, as the task manager does.
    fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

fn draft(content: &str) -> String {
    json!({
        "type": "testing_result", "title": "Result", "content": content, "tags": ["demo"],
        "sources": [], "importance": 50, "confidence": 50, "expires_at": null
    })
    .to_string()
}

fn delete_project(token: &str) -> [&str; 6] {
    [
        "delete-project",
        "--confirm-project",
        "notes",
        "--permanent",
        "--expected-generation",
        token,
    ]
}

#[test]
fn records_and_the_whole_project_live_and_end_in_a_private_directory() {
    let p = Project::new();
    assert_eq!(p.fails(&["status"], ""), "not_initialized");
    p.ok(&["init"], "");
    assert_eq!(p.fails(&["init"], ""), "already_initialized");
    let store = p.directory.join("store");
    let (database, lock) = (store.join("memory.db"), store.join("memory.lock"));
    platform::assert_private(&[&store, &database, &lock]);

    let id = p.save("first µ");
    assert_eq!(p.ok(&["inspect", &id], "")["content"], "first µ");
    let update = ["update", &id, "--expected-revision", "1"];
    assert_eq!(p.ok(&update, &draft("second"))["revision"], 2);
    assert_eq!(p.fails(&update, &draft("third")), "conflict");
    assert_eq!(p.ok(&["search", "second"], "")["items"][0]["id"], id);
    let history = p.ok(&["history", &id], "");
    assert_eq!(history["items"][0]["content"], "first µ");
    let delete = ["delete", &id, "--expected-revision", "2", "--permanent"];
    p.ok(&delete, "");
    assert_eq!(p.fails(&["inspect", &id], ""), "not_found");
    assert_eq!(p.ok(&["doctor"], "")["integrity"], "ok");
    platform::assert_private(&[&store, &database, &lock]);

    let kept = p.path("kept.db");
    p.ok(&["backup", &kept], "");
    let token = p.token();
    assert_eq!(p.fails(&delete_project("stale"), ""), "store_changed");
    p.ok(&delete_project(&token), "");
    let entries = fs::read_dir(&p.directory).unwrap();
    let names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(names, ["kept.db"]);
}

#[test]
fn snapshots_and_exports_are_private_and_bring_records_back() {
    let p = Project::new();
    p.ok(&["init"], "");
    let id = p.save("original");
    let (snapshot, rollback) = (p.path("snapshot.db"), p.path("rollback.db"));
    p.ok(&["backup", &snapshot], "");
    p.ok(&["verify-backup", &snapshot], "");
    assert_eq!(p.fails(&["backup", &snapshot], ""), "unsafe_path");
    let update = ["update", &id, "--expected-revision", "1"];
    p.ok(&update, &draft("edited"));

    let restore = ["restore", &snapshot, "--rollback", &rollback, "--replace"];
    p.ok(&restore, "");
    assert_eq!(p.ok(&["inspect", &id], "")["content"], "original");
    p.ok(&["verify-backup", &rollback], "");
    let database = p.path("store/memory.db");
    platform::assert_private(&[&snapshot, &rollback, &database].map(Path::new));

    for format in ["json", "jsonl", "markdown"] {
        let output = p.path(&format!("export.{format}"));
        let export = ["export", &output, "--format", format];
        assert_eq!(p.ok(&export, "")["records"], 1);
        platform::assert_private(&[Path::new(&output)]);
        // The same bytes as on every other system.
        assert!(!fs::read(&output).unwrap().contains(&b'\r'));
        assert_eq!(p.fails(&export, ""), "unsafe_path");
        if format == "markdown" {
            continue;
        }
        let other = Project::new();
        other.ok(&["init"], "");
        let import = ["import", &output, "--format", format, "--confirm"];
        assert_eq!(other.ok(&import, "")["records"], 1);
        assert_eq!(other.total(), 1);
    }
}

#[test]
fn links_shared_files_and_other_spellings_are_refused_by_every_command() {
    let p = Project::new();
    p.ok(&["init"], "");
    p.save("kept");
    let snapshot = p.path("snapshot.db");
    let export = p.path("export.json");
    p.ok(&["backup", &snapshot], "");
    p.ok(&["export", &export], "");
    let store = p.path("store");
    let token = p.token();
    let refused = |args: &[&str], store: &str| {
        assert_eq!(p.fails_at(store, args, ""), "unsafe_path", "{store}");
    };

    // Access for anyone else, to the store and to files from outside it.
    for path in [store.clone(), p.path("store/memory.db")] {
        platform::share(Path::new(&path), 0o644);
        refused(&["status"], &store);
        refused(&["serve"], &store);
        refused(&delete_project(&token), &store);
        platform::make_private(Path::new(&path));
    }
    let verify = ["verify-backup", &snapshot];
    let import = ["import", &export, "--confirm"];
    for (path, command) in [(&snapshot, &verify[..]), (&export, &import[..])] {
        let path = Path::new(path);
        platform::share(path, 0o644);
        refused(command, &store);
        platform::make_private(path);

        // A second name for the same file.
        let alias = p.directory.join("alias");
        fs::hard_link(path, &alias).unwrap();
        refused(command, &store);
        fs::remove_file(alias).unwrap();
    }
    let alias = p.directory.join("alias");
    fs::hard_link(p.path("store/memory.db"), &alias).unwrap();
    refused(&["status"], &store);
    fs::remove_file(alias).unwrap();

    // A junction to the store and one above it.
    let link = p.directory.join("link");
    platform::link_dir(Path::new(&store), &link);
    refused(&["status"], link.to_str().unwrap());
    refused(&delete_project(&token), link.to_str().unwrap());
    platform::unlink(&link);
    platform::link_dir(&p.directory, &link);
    refused(&["status"], link.join("store").to_str().unwrap());
    refused(&["init"], link.join("new").to_str().unwrap());
    refused(&["backup", &p.path("link/new.db")], &store);
    platform::unlink(&link);

    // A network share, a device path and a stream.
    let (drive, rest) = store.split_once(':').unwrap();
    for spelling in [
        format!(r"\\localhost\{drive}${rest}"),
        format!(r"\\.\{store}"),
        format!("{store}::$INDEX_ALLOCATION"),
        format!("{drive}:store"),
    ] {
        refused(&["status"], &spelling);
        refused(&["init"], &spelling);
    }
    refused(&["backup", &p.path("export.json:hidden")], &store);
    assert_eq!(p.total(), 1);
    p.ok(&verify, "");
}

#[test]
fn processes_share_a_store_but_not_while_it_is_replaced_or_removed() {
    let p = Project::new();
    p.ok(&["init"], "");
    let snapshot = p.path("snapshot.db");
    p.ok(&["backup", &snapshot], "");
    let token = p.token();
    let rollback = p.path("rollback.db");
    let restore = ["restore", &snapshot, "--rollback", &rollback, "--replace"];

    let mut server = p.serve();
    p.save("from another process");
    assert_eq!(server.call("memory_stats", json!({}))["total"], 1);
    let saved = json!({ "type": "testing_result", "title": "Result", "content": "from MCP" });
    server.call("memory_save", saved);
    assert_eq!(p.total(), 2);
    assert_eq!(p.fails(&restore, ""), "busy");
    assert_eq!(p.fails(&delete_project(&token), ""), "busy");
    assert_eq!(server.call("memory_stats", json!({}))["total"], 2);
    assert!(!Path::new(&rollback).exists());
    server.finish();

    p.ok(&restore, "");
    assert_eq!(p.total(), 0);
    p.ok(&delete_project(&p.token()), "");
    assert!(!Path::new(&p.path("store")).exists());
}

#[test]
fn what_a_killed_server_saved_is_recovered_from_the_log() {
    let p = Project::new();
    p.ok(&["init"], "");
    let snapshot = p.path("snapshot.db");
    p.ok(&["backup", &snapshot], "");
    let token = p.token();

    let mut server = p.serve();
    let saved = json!({ "type": "testing_result", "title": "Result", "content": "in the log" });
    let id = server.call("memory_save", saved)["id"].clone();
    server.kill();
    let log = PathBuf::from(p.path("store/memory.db-wal"));
    assert!(fs::metadata(&log).unwrap().len() > 0);

    // The log may be the only copy, so nothing may replace or remove it yet.
    let rollback = p.path("rollback.db");
    let restore = ["restore", &snapshot, "--rollback", &rollback, "--replace"];
    assert_eq!(p.fails(&restore, ""), "unsafe_path");
    assert_eq!(p.fails(&delete_project(&token), ""), "unsafe_path");
    assert!(fs::metadata(&log).unwrap().len() > 0);

    let found = p.ok(&["inspect", id.as_str().unwrap()], "");
    assert_eq!(found["content"], "in the log");
    assert!(!log.exists());
    p.ok(&["doctor"], "");
    p.ok(&restore, "");
    assert_eq!(p.total(), 0);
}
