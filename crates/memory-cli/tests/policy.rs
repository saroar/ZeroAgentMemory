//! Operator patterns and draft previews through the real executable. All values
//! are synthetic.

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

const PATTERN: &str = "ACME-[0-9]{6}";
const MATCH: &str = "ticket ACME-123456";
const BUILT_IN: &str = "password=hunter2zq";

struct Project {
    _root: TempDir,
    directory: PathBuf,
}

impl Project {
    /// A private directory holding a pattern file but no store.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let directory = platform::private_root(root.path());
        let project = Self {
            _root: root,
            directory,
        };
        project.write("rules", PATTERN);
        project
    }

    fn path(&self, name: &str) -> String {
        self.directory.join(name).to_str().unwrap().to_owned()
    }

    fn write(&self, name: &str, contents: impl AsRef<[u8]>) -> String {
        let path = self.path(name);
        platform::write_private(Path::new(&path), contents);
        path
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zeroagentmemory"));
        command
            .args(["--dir", &self.path("store"), "--workspace", "team"])
            .args(["--project", "notes", "--agent", "writer"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, args: &[&str], input: &str) -> Output {
        let mut child = self.command(args).spawn().unwrap();
        // The process may refuse before reading, which closes the pipe.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str], input: &str) -> Value {
        let output = self.run(&[&["--json"], args].concat(), input);
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{error}");
        assert_eq!(error, "");
        assert_private(&output.stdout, &self.directory);
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// Like [`Project::ok`] with the pattern file.
    fn guarded(&self, args: &[&str], input: &str) -> Value {
        let rules = self.path("rules");
        self.ok(&[&["--sensitive-patterns", &rules], args].concat(), input)
    }

    fn fails(&self, args: &[&str], input: &str) -> String {
        let output = self.run(args, input);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_private(&output.stderr, &self.directory);
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        error["code"].as_str().unwrap().to_owned()
    }

    fn guarded_fails(&self, args: &[&str], input: &str) -> String {
        let rules = self.path("rules");
        self.fails(&[&["--sensitive-patterns", &rules], args].concat(), input)
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.directory).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// Output must hold neither a path, a pattern nor any matched text.
#[track_caller]
fn assert_private(output: &[u8], directory: &Path) {
    let text = std::str::from_utf8(output).unwrap();
    let path = directory.to_str().unwrap();
    // JSON doubles the backslashes of a Windows path.
    let escaped = path.replace('\\', r"\\");
    for private in [path, &escaped, "ACME", "123456", "hunter2"] {
        assert!(!text.contains(private));
    }
}

fn draft(content: &str) -> Value {
    json!({ "type": "testing_result", "title": "Result", "content": content })
}

fn replacement(content: &str) -> Value {
    json!({
        "type": "testing_result", "title": "Result", "content": content, "tags": [],
        "sources": [], "importance": 50, "confidence": 50, "expires_at": null
    })
}

#[test]
fn preview_reports_fields_and_categories_without_a_store() {
    let p = Project::new();
    let clean = json!({ "clean": true, "findings": [] });
    assert_eq!(p.ok(&["preview"], &draft("fine").to_string()), clean);
    assert_eq!(p.ok(&["preview"], &replacement("fine").to_string()), clean);
    // Only the pattern file makes the difference.
    assert_eq!(p.ok(&["preview"], &draft(MATCH).to_string()), clean);
    let mut both = draft(&format!("{MATCH} {BUILT_IN}"));
    both["tags"] = json!(["demo", "ACME-123456"]);
    let both = both.to_string();
    let built_in = json!({ "field": "content", "category": "credential assignment" });
    assert_eq!(
        p.ok(&["preview"], &both),
        json!({ "clean": false, "findings": [built_in] })
    );
    let supplied = |field| json!({ "field": field, "category": "operator pattern" });
    let findings = [built_in, supplied("content"), supplied("tags")];
    assert_eq!(
        p.guarded(&["preview"], &both),
        json!({ "clean": false, "findings": findings })
    );

    let rules = p.path("rules");
    let shown = p.run(&["--sensitive-patterns", &rules, "preview"], &both);
    assert!(shown.status.success());
    assert_private(&shown.stdout, &p.directory);
    assert_eq!(
        String::from_utf8(shown.stdout).unwrap(),
        "save would refuse this draft\ncontent  credential assignment\n\
         content  operator pattern\ntags     operator pattern\n"
    );
    let shown = p.run(&["preview"], &draft("fine").to_string());
    assert!(shown.stdout.starts_with(b"no sensitive data found"));
    assert_eq!(p.names(), ["rules"]);
}

#[test]
fn preview_leaves_whatever_is_in_the_store_directory_alone() {
    let p = Project::new();
    // Any attempt to open, migrate or create this would fail or change it.
    platform::private_dir(Path::new(&p.path("store")));
    let database = p.write("store/memory.db", "not a database");
    p.guarded(&["preview"], &draft(MATCH).to_string());
    assert_eq!(fs::read(database).unwrap(), b"not a database");
    let entries = fs::read_dir(p.path("store")).unwrap();
    assert_eq!(entries.count(), 1);
}

#[test]
fn preview_applies_the_limits_and_grant_checks_of_save() {
    let p = Project::new();
    let text = draft("fine").to_string();
    let exact = format!("{text}{}", " ".repeat(65_536 - text.len()));
    assert_eq!(p.ok(&["preview"], &exact)["clean"], true);
    let repeated = text.replace(
        r#""title":"Result""#,
        r#""title":"Result","\u0074itle":"ACME-123456""#,
    );
    assert_ne!(repeated, text);
    let mut unknown = draft("fine");
    unknown["ACME-123456"] = json!(1);
    let mut tags = draft("fine");
    tags["tags"] = json!(["a\nb"]);
    for input in [
        format!("{exact} "),
        repeated,
        unknown.to_string(),
        tags.to_string(),
        draft(" ").to_string(),
        draft(&"x".repeat(16_385)).to_string(),
        r#"["testing_result","ACME-123456","text"]"#.into(),
        format!("{text}{text}"),
        MATCH.into(),
        String::new(),
    ] {
        assert_eq!(p.guarded_fails(&["preview"], &input), "invalid_input");
    }

    for (option, value, code) in [
        ("--dir", "store", "unsafe_path"),
        ("--workspace", "no!", "invalid_input"),
        ("--project", "", "invalid_input"),
        ("--agent", "a b", "invalid_input"),
    ] {
        let store = p.path("store");
        let mut args = vec!["--dir", &store, "--workspace", "w", "--project", "p"];
        args.extend(["--agent", "a", "preview"]);
        let place = args.iter().position(|arg| *arg == option).unwrap();
        args[place + 1] = value;
        let output = Command::new(env!("CARGO_BIN_EXE_zeroagentmemory"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["code"], code, "{option}");
    }
    assert_eq!(p.names(), ["rules"]);
}

#[test]
fn writes_imports_and_audits_apply_the_patterns_of_their_own_launch() {
    let p = Project::new();
    p.guarded(&["init"], "");
    let (matching, clean) = (draft(MATCH).to_string(), draft("fine").to_string());
    assert_eq!(p.guarded_fails(&["save"], &matching), "sensitive_data");
    let built_in = draft(BUILT_IN).to_string();
    for save in [
        p.guarded_fails(&["save"], &built_in),
        p.fails(&["save"], &built_in),
    ] {
        assert_eq!(save, "sensitive_data");
    }
    let id = p.guarded(&["save"], &clean)["id"].clone();
    let update = ["update", id.as_str().unwrap(), "--expected-revision", "1"];
    let edit = replacement(MATCH).to_string();
    assert_eq!(p.guarded_fails(&update, &edit), "sensitive_data");
    assert_eq!(p.guarded(&["audit"], "")["flagged"], 0);

    // A launch without the option behaves as before and remembers nothing.
    p.ok(&update, &edit);
    let next = ["update", id.as_str().unwrap(), "--expected-revision", "2"];
    p.ok(&next, &replacement("fine").to_string());
    p.ok(&["save"], &matching);
    let audit = p.ok(&["audit"], "");
    assert_eq!(
        (&audit["scanned"], &audit["flagged"]),
        (&json!(4), &json!(0))
    );
    assert_eq!(p.guarded(&["audit"], "")["flagged"], 2);

    for format in ["json", "jsonl"] {
        let export = p.path(format);
        p.ok(&["export", &export, "--format", format], "");
        let other = Project::new();
        other.guarded(&["init"], "");
        let import = ["import", &export, "--format", format, "--confirm"];
        assert_eq!(other.guarded_fails(&import, ""), "sensitive_data");
        assert_eq!(other.ok(&["status"], "")["usage"]["records"], 0);
        assert_eq!(other.ok(&import, "")["records"], 2);
    }
}

#[test]
fn an_unusable_pattern_file_stops_every_launch_before_it_starts() {
    let p = Project::new();
    let public = p.write("public", PATTERN);
    platform::share(Path::new(&public), 0o644);
    let files = [
        p.path("missing"),
        public,
        "rules".into(),
        p.write("empty", ""),
        p.write("malformed", format!("{PATTERN}\nACME-(")),
        p.write("binary", b"ACME-\xff"),
        p.write("many", "ACME\n".repeat(65)),
        p.write("large", "a".repeat(40_000)),
    ];
    let clean = draft("fine").to_string();
    for file in &files {
        for command in ["init", "preview"] {
            let args = ["--sensitive-patterns", file, command];
            assert_eq!(p.fails(&args, &clean), "sensitive_patterns", "{file}");
        }
    }
    assert!(!Path::new(&p.path("store")).exists());

    p.ok(&["init"], "");
    for file in &files {
        for command in ["save", "serve", "audit", "list"] {
            let args = ["--sensitive-patterns", file, command];
            assert_eq!(p.fails(&args, &clean), "sensitive_patterns", "{file}");
        }
    }
    assert_eq!(p.ok(&["status"], "")["usage"]["records"], 0);
}

#[test]
fn patterns_cannot_live_where_a_store_is_about_to_be_created() {
    let p = Project::new();
    platform::private_dir(Path::new(&p.path("store")));
    let inside = p.write("store/rules", PATTERN);
    let init = ["--sensitive-patterns", &inside, "init"];
    assert_eq!(p.fails(&init, ""), "sensitive_patterns");
    assert!(!Path::new(&p.path("store/memory.db")).exists());
}

#[test]
fn the_option_is_refused_where_it_would_have_no_effect() {
    let p = Project::new();
    let status = p.ok(&["init"], "");
    let backup = p.path("backup.db");
    p.guarded(&["backup", &backup], "");
    let rollback = p.path("rollback.db");
    let restore = ["restore", &backup, "--rollback", &rollback, "--replace"];
    let token = status["store_generation"].as_str().unwrap();
    let mut delete = vec!["delete-project", "--confirm-project", "notes"];
    delete.extend(["--permanent", "--expected-generation", token]);
    for args in [
        &["config"][..],
        &["verify-backup", &backup],
        &restore,
        &delete,
    ] {
        assert_eq!(p.guarded_fails(args, ""), "invalid_input", "{args:?}");
    }
    assert!(!Path::new(&rollback).exists());
    let now = p.ok(&["status"], "");
    assert_eq!(now["store_generation"], status["store_generation"]);

    // It belongs to the launch, so it comes once and before the command.
    let rules = p.path("rules");
    let option = ["--sensitive-patterns", rules.as_str()];
    for args in [
        [&["save"], &option[..]].concat(),
        [&option[..], &option, &["save"]].concat(),
        vec!["--sensitive-patterns", "", "save"],
    ] {
        assert_eq!(p.fails(&args, &draft("fine").to_string()), "usage");
    }
    assert_eq!(p.ok(&["status"], "")["usage"]["records"], 0);
}

struct Session {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    last_id: u64,
}

impl Session {
    fn start(mut command: Command) -> Self {
        let mut child = command.spawn().unwrap();
        Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            last_id: 0,
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        // The server ends a session that reuses an ID too early.
        self.last_id += 1;
        let id = self.last_id;
        let meta = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "0" },
            "io.modelcontextprotocol/clientCapabilities": {}
        });
        let params = json!({ "_meta": meta, "name": tool, "arguments": arguments });
        let request =
            json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params });
        writeln!(self.input, "{request}").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], id);
        response["result"].clone()
    }

    fn refusal(&mut self, tool: &str, arguments: Value) -> String {
        let result = self.call(tool, arguments);
        assert_eq!(result["isError"], true);
        let text = result.to_string();
        assert!(!text.contains("ACME"), "private data in diagnostic");
        assert!(!text.contains("hunter2"), "private data in diagnostic");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

#[test]
fn mcp_writes_obey_the_patterns_compiled_at_launch() {
    let p = Project::new();
    p.ok(&["init"], "");
    let rules = p.path("rules");
    let mut session = Session::start(p.command(&["--sensitive-patterns", &rules, "serve"]));
    let saved = session.call("memory_save", draft("fine"));
    let id = &saved["structuredContent"]["id"];
    // Later changes to the file do not reach a running server.
    fs::remove_file(&rules).unwrap();

    let handover = |text: &str| {
        json!({
            "title": "Handover", "completed_work": ["fine"], "unresolved_issues": [],
            "decisions": [], "files": [], "next_steps": [text]
        })
    };
    let update = json!({ "id": id, "expected_revision": 1, "draft": replacement(MATCH) });
    for (tool, arguments) in [
        ("memory_save", draft(MATCH)),
        ("memory_update", update),
        ("memory_handover", handover(MATCH)),
    ] {
        assert_eq!(
            session.refusal(tool, arguments),
            "sensitive_data: content may contain sensitive data: operator pattern. \
             Remove it and try again"
        );
    }
    let built_in = session.refusal("memory_save", draft(BUILT_IN));
    assert!(built_in.contains("credential assignment"), "{built_in}");
    // No argument can name, change or switch off the policy.
    for name in ["sensitive_patterns", "policy", "patterns"] {
        let mut arguments = draft("fine");
        arguments[name] = json!(null);
        let refused = session.refusal("memory_save", arguments);
        assert!(refused.contains("unknown field"), "{refused}");
    }
    let handed = session.call("memory_handover", handover("fine"));
    assert_eq!(handed["isError"], false, "{handed}");
    let stats = session.call("memory_stats", json!({}));
    assert_eq!(stats["structuredContent"]["total"], 2);

    let Session {
        mut child, input, ..
    } = session;
    drop(input);
    assert!(child.wait().unwrap().success());
}
