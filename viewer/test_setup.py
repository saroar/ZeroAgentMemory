"""Exercise setup and installed hooks in a disposable account, with no client login."""
import json
import os
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

from backend import Backend, Problem, private_mkdir
from test_support import scratch
import setup_manager as setup
from summary_filter import reversed_outcome

HERE = Path(__file__).resolve().parent
CONFIG = {**setup.DEFAULT, "projects": "Work/My projects"}
ANSWER = "Fixed the stale cache bug in the local index."


class SetupTests(unittest.TestCase):
    def setUp(self):
        self.account = self.enterContext(scratch("v-")) / "A B"
        private_mkdir(self.account)
        env = patch.dict(os.environ, HOME=str(self.account), USERPROFILE=str(self.account),
                         LOCALAPPDATA=str(self.account / "AppData/Local"))
        env.start()
        self.addCleanup(env.stop)
        for key in ("CODEX_HOME", "CLAUDE_CONFIG_DIR", "CLAUDE_PROJECT_DIR"):
            os.environ.pop(key, None)
        self.assertEqual(self.account, Path.home().resolve())
        self.base = setup.location(self.account)
        self.binary = Path(os.environ["ZAM_BINARY"])
        self.b = Backend(self.binary, self.base, self.account / "Developer", account=self.account)
        self.s = self.b.setup = setup.Setup(self.b)
        self.codex = self.account / ".codex/hooks.json"
        self.claude = self.account / ".claude/settings.json"
        self.root = self.account / CONFIG["projects"]

    def cli(self, *args):
        return subprocess.run([sys.executable, "-I", "-B", "-S", str(HERE / "dashboard.py"), *args],
                              capture_output=True, check=True, timeout=30).stdout.decode()

    def event(self, client, path, name, sid="first", **kwargs):
        event = dict(session_id=sid, cwd=str(path), hook_event_name=name, **kwargs)
        cmd = ([sys.executable, "-I", "-B", "-S", str(self.s.runtime / "memory.py")] if os.name == "nt"
               else [str(self.s.runtime / "memory.sh")])
        process = subprocess.run([*cmd, client], cwd=path, input=setup.encode(event),
                                 capture_output=True, check=True, timeout=20)
        result = json.loads(process.stdout)
        if "systemMessage" in result:
            # Replay only the failing synthetic fixture without the client error boundary.
            replay = ("import runpy,sys,json; "
                      "bridge=runpy.run_path(sys.argv[1]); "
                      "bridge['process'](sys.argv[2],json.load(sys.stdin))")
            diagnostic = subprocess.run([sys.executable, "-I", "-B", "-S", "-c", replay,
                                         str(self.s.runtime / "memory.py"), client],
                                        cwd=path, input=setup.encode(event), capture_output=True, timeout=20)
            self.fail(f"{client} {name} skipped a synthetic event. "
                      + diagnostic.stderr.decode("utf-8", "replace")[-1400:])
        return result

    def test_preview_install_and_export(self):
        path = self.account / "portable.json"
        path.write_bytes(setup.encode(CONFIG))
        self.assertIn("Preview only", self.cli("--config", str(path)))
        self.assertFalse(self.base.exists())
        self.assertTrue(self.s.status()["first"])
        self.cli("--config", str(path), "--binary", str(self.binary), "--apply")
        self.assertEqual(CONFIG, json.loads(self.cli("--show-config")))
        self.assertEqual(self.s.status()["installed"], ["codex", "claude"])
        self.assertFalse(self.s.status()["first"])
        self.assertTrue(self.root.is_dir())
        self.assertFalse(self.s.recording())
        self.assertRaises(Problem, self.s.apply, CONFIG)  # This dashboard predates the CLI change.
        self.assertIn("Updated 0 files", self.cli("--config", str(path), "--apply"))

    def test_regular_file_cannot_be_a_data_folder(self):
        path = self.account / "file"
        path.write_bytes(b"untouched")
        with self.assertRaises(subprocess.CalledProcessError) as failure:
            self.cli("--binary", str(self.binary), "--home", str(path), "--no-open")
        self.assertIn(b"private data directory", failure.exception.stderr)
        self.assertEqual(path.read_bytes(), b"untouched")

    def test_reject_unsafe_input(self):
        for config in ({**CONFIG, "recording": True}, {**CONFIG, "version": True},
                       {**CONFIG, "clients": ["codex"]*2}, {**CONFIG, "clients": ["shell"]}):
            self.assertRaises(Problem, self.s.apply, config)
        for path in (".codex", "Work/../Other", "/", "C:/Repo", "Work//Repos", "Repo."):
            self.assertRaises(Problem, self.s.apply, {**CONFIG, "projects": path})
        self.assertRaises(Problem, self.b.call, dict(op="setup-apply", config=CONFIG))
        other = Backend(self.binary, self.base, self.root)
        self.assertFalse(other.call(dict(op="setup-status"))["available"])
        self.assertRaises(Problem, other.call, dict(op="setup-apply", confirm="APPLY", config=CONFIG))
        self.assertFalse(self.base.exists())

    def test_backups_and_removal(self):
        self.claude.parent.mkdir(mode=0o700)
        original = b'{"language":"en","hooks":{"Stop":[{"hooks":[{"type":"command","command":"other"}]}]}}'
        self.claude.write_bytes(original)
        self.s.apply(CONFIG)
        backups = list((self.base / "setup-backups").glob("*/*"))
        self.assertEqual([p.read_bytes() for p in backups], [original])
        self.assertEqual(self.s.apply(CONFIG)["updated"], 0)
        self.s.apply({**CONFIG, "clients": []})
        self.assertEqual(json.loads(self.claude.read_bytes()), json.loads(original))
        self.assertEqual(json.loads(self.codex.read_bytes()), {})
        self.assertFalse(self.s.status()["installed"])
        self.assertTrue(self.s.installed_exe.exists())

    def test_explicit_folder_shows_effective_recording_without_controls(self):
        self.s.apply(CONFIG)
        project = self.root / "Sample"
        project.mkdir()
        self.b.call(dict(op="recording-default", enabled=True, confirm="RECORD ALL", folder=CONFIG["projects"]))
        # An explicit --developer path disables account actions, not the installed hooks.
        view = Backend(self.binary, self.base, self.root)
        projects = view.call(dict(op="projects"))
        self.assertFalse(projects["canImport"])
        row, = projects["projects"]
        self.assertIs(row["archive"], True)
        status = view.call(dict(op="status", key=row["key"]))
        self.assertIs(status["archive"], True)
        self.assertFalse(status["archiveAvailable"])
        nested = project / "Repo"
        (nested / ".git").mkdir(parents=True)
        team = Backend(self.binary, self.base, project)
        self.assertIs(team.call(dict(op="projects"))["projects"][0]["archive"], True)
        other = self.account / "Unrelated"
        (other / "Sample").mkdir(parents=True)
        unrelated = Backend(self.binary, self.base, other)
        self.assertIsNone(unrelated.call(dict(op="projects"))["projects"][0]["archive"])
        self.assertRaises(Problem, view.call, dict(op="archive", key=row["key"], enabled=False))
        self.event("codex", project, "SessionStart")
        self.event("codex", project, "UserPromptSubmit", prompt="Synthetic recording check.")
        self.assertTrue(list((self.base / "archives" / row["key"]).glob("*.jsonl")))
        self.b.call(dict(op="archive", key=row["key"], enabled=False))
        self.assertIs(view.call(dict(op="change", key=row["key"]))["archive"], False)

    def test_moving_projects_resets_only_default(self):
        self.s.apply(CONFIG)
        change = dict(op="recording-default", enabled=True, confirm="RECORD ALL", folder=CONFIG["projects"])
        self.b.call(change)
        self.assertTrue(self.s.recording())
        self.s.apply({**CONFIG, "projects": "Workspace"}, acknowledge=True)
        self.assertRaises(Problem, self.b.call, change)
        self.assertFalse(self.s.recording())

    def test_abort_and_rollback(self):
        self.claude.parent.mkdir(mode=0o700)
        self.claude.write_bytes(b'{"x":1,"x":2}')
        self.assertRaises(Problem, self.s.apply, CONFIG)
        self.assertFalse(self.codex.exists())
        self.claude.write_bytes(b'{}')
        write = setup._write
        def fail(path, *args):
            if path == self.claude:
                raise OSError("test failure")
            write(path, *args)
        with patch.object(setup, "_write", fail):
            self.assertRaises(OSError, self.s.apply, CONFIG)
        self.assertFalse(self.codex.exists())
        self.assertIsNone(setup.saved(self.base))
        self.assertEqual(self.claude.read_bytes(), b'{}')

    @unittest.skipIf(os.name == "nt", "Creating links may require elevation")
    def test_linked_settings_rejected(self):
        self.claude.parent.mkdir(mode=0o700)
        other = self.account / "untouched"
        other.write_bytes(b'{}')
        self.claude.symlink_to(other)
        self.assertRaises(Problem, self.s.apply, CONFIG)
        self.assertEqual(other.read_bytes(), b'{}')
        self.assertFalse(self.codex.exists())

    def test_reversal_wording(self):
        cases = {
            True: ("Reverted the cache fix because offline sync broke.",
                   "The cache fix was rolled back after offline sync broke.",
                   "The cache fix has since been reverted.",
                   "The cache fix was tried and reverted.",
                   "The cache fix did not work, so I reverted it.",
                   "The cache fix broke sync when offline, so we reverted it.",
                   "The cache fix did not work and we reverted it.",
                   "Yesterday we reverted the cache fix.",
                   "After the tests failed we reverted the cache fix.",
                   "When the tests failed, we reverted the index migration.",
                   "Tested the cache fix and rolled it back.",
                   "I've since reverted the cache fix.",
                   "I had to revert the cache fix."),
            False: ("Implemented transaction rollback so failed writes restore the previous state.",
                    "The cache fix will be reverted if offline sync breaks.",
                    "The cache fix should have been reverted.",
                    "The cache fix has not been reverted.",
                    "Did not revert the cache fix.",
                    "Nothing was reverted.",
                    "Failed transactions were rolled back in the new tests.",
                    "Added tests confirming failed imports were rolled back.",
                    "Settings are validated and rolled back on failure.",
                    "Fixed a bug where settings were reverted on reload.",
                    "Reverted changes are now hidden from recall.",
                    "Not done: rolled back migrations"),
        }
        for expected, facts in cases.items():
            for fact in facts:
                with self.subTest(fact=fact):
                    self.assertIs(reversed_outcome(fact), expected)

    def test_only_a_completed_reversal_suppresses_recall(self):
        self.s.apply(CONFIG)
        project = self.root / "Alpha"
        project.mkdir()
        self.event("codex", project, "SessionStart")
        for text in (ANSWER, "Implemented transaction rollback for failed imports.",
                     "We did not revert the index migration.", "We will revert the index migration.",
                     "The cache is cleared if the migration is reverted."):
            self.event("codex", project, "Stop", last_assistant_message=text)
        key = self.b.call({"op": "projects"})["projects"][0]["key"]
        query = dict(op="list", key=key, tag="explicit-reversal")
        self.assertEqual(self.b.call(query)["items"], [])
        self.assertIn(ANSWER, str(self.event("claude", project, "SessionStart", sid="before")))
        # Put the fix last in the old session so a later refresh would recall it.
        self.event("codex", project, "Stop", last_assistant_message=ANSWER)
        correction = "We reverted the index migration."
        report = ("Chose SQLite because it works offline. Fixed the parser bug to keep 3 formats. "
                  "All 12 tests passed. " + correction)
        self.event("claude", project, "Stop", sid="before", last_assistant_message=report)
        self.assertEqual(len(self.b.call(query)["items"]), 1)
        # A newer false marker written by earlier hooks must not hide the correction.
        self.b._cli(self.b._target(key), "save", agent="codex", payload={
            "title": "Reversal noted", "type": "task_progress",
            "content": "Implemented transaction rollback for failed imports.",
            "tags": ["zam-auto-v1", "explicit-reversal"], "importance": 55,
            "confidence": 60, "sources": [], "expires_at": None,
        })
        recalled = str(self.event("claude", project, "SessionStart", sid="after"))
        self.assertIn(correction, recalled)
        self.assertNotIn(ANSWER, recalled)
        self.event("codex", project, "Stop", last_assistant_message="Added a progress indicator.")
        refreshed = str(self.event("claude", project, "SessionStart", sid="refreshed"))
        self.assertIn("Added a progress indicator.", refreshed)
        self.assertNotIn(ANSWER, refreshed)

    def test_both_clients_selective_private_and_bound(self):
        self.s.apply(CONFIG)
        a, b = self.root / "Alpha", self.root / "Beta"
        a.mkdir()
        b.mkdir()
        for client in CONFIG["clients"]:
            self.event(client, a, "SessionStart")
            self.event(client, a, "UserPromptSubmit", prompt="Never archive this prompt.")
            self.event(client, a, "Stop", last_assistant_message=ANSWER)
            self.event(client, b, "Stop", last_assistant_message=ANSWER)
            self.event(client, self.account, "SessionStart", sid="outside")
            self.event(client, b, "SessionStart", sid="outside", source="resume")
            self.event(client, b, "Stop", sid="outside", last_assistant_message=ANSWER)
        rows = self.b.call({"op": "projects"})["projects"]
        self.assertEqual([r["name"] for r in rows if r["exists"]], ["Alpha"])
        key = rows[0]["key"]
        records = self.b.call(dict(op="list", key=key))["items"]
        self.assertEqual({r["author"] for r in records}, {"codex", "claude"})
        self.assertIn(ANSWER, str(self.event("claude", a, "SessionStart", sid="new")))
        self.assertFalse(self.s.recording())
        self.assertFalse(list(self.base.rglob("*.jsonl")))
        self.b.call(dict(op="archive", key=key, enabled=True, confirm="RECORD"))
        self.assertTrue(self.s.recording())
        self.assertRaises(Problem, self.s.apply, CONFIG)
        self.s.apply(CONFIG, acknowledge=True)
        for client in CONFIG["clients"]:
            self.event(client, a, "UserPromptSubmit", prompt="Local test question.")
            self.event(client, a, "Stop", last_assistant_message=ANSWER)
        files = list((self.base / "archives" / key).glob("*.jsonl"))
        self.assertEqual(len(files), 2)
        for file in files:
            lines = [json.loads(line) for line in file.read_bytes().splitlines()]
            self.assertEqual([line["text"] for line in lines], ["Local test question.", ANSWER])
        self.s.apply({**CONFIG, "clients": []})
        self.event("codex", a, "UserPromptSubmit", prompt="Disabled")
        self.assertFalse(any(b"Disabled" in file.read_bytes() for file in files))

    @unittest.skipIf(os.name == "nt", "Creating links may require elevation")
    def test_repair_after_folder_replaced_by_link(self):
        self.s.apply(CONFIG)
        moved = self.root.with_name("Moved")
        self.root.rename(moved)
        self.root.symlink_to(moved, target_is_directory=True)
        path = self.account / "portable.json"
        path.write_bytes(setup.encode({**CONFIG, "projects": "Work/Moved"}))
        self.cli("--config", str(path), "--apply")
        self.assertEqual(setup.saved(self.base)["projects"], "Work/Moved")

    def test_nested_target_cannot_change_parent_consent(self):
        self.s.apply(CONFIG)
        nested = self.root / "Parent" / "Nested"
        nested.mkdir(parents=True)
        process = subprocess.run([sys.executable, "-I", "-B", "-S", str(self.s.runtime / "memory.py"),
                                  "archive-on", str(nested)], capture_output=True, timeout=10)
        self.assertNotEqual(process.returncode, 0)
        self.assertFalse(self.s.recording())

    def test_expanded_settings_cannot_become_unmanageable(self):
        self.codex.parent.mkdir(mode=0o700)
        prior = json.dumps({"preference": "é" * 800_000}, ensure_ascii=False).encode()
        self.codex.write_bytes(prior)
        self.assertRaises(Problem, self.s.apply, CONFIG)
        self.assertEqual(self.codex.read_bytes(), prior)
        self.assertFalse(self.claude.exists())

    def test_replacement_project_does_not_inherit_hook_consent(self):
        self.s.apply(CONFIG)
        path = self.root / "Existing"
        path.mkdir()
        key = self.b.call(dict(op="projects"))["projects"][0]["key"]
        self.b.call(dict(op="archive", key=key, enabled=True, confirm="RECORD"))
        path.rename(self.root / "Old")
        path.mkdir()
        cmd = [sys.executable, "-I", "-B", "-S", str(self.s.runtime / "memory.py"), "codex"]
        for name in ("SessionStart", "UserPromptSubmit"):
            event = dict(hook_event_name=name, session_id="unrelated", cwd=str(path), prompt="Private")
            result = subprocess.run(cmd, input=setup.encode(event), capture_output=True, check=True, timeout=10)
            self.assertEqual(set(json.loads(result.stdout)), {"systemMessage"})
        self.assertFalse(list(self.base.rglob("*.jsonl")))
