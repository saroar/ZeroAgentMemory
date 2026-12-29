"""Exercise setup and installed hooks in a disposable account, with no client login."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from backend import Backend, Problem
import setup_manager as setup

HERE = Path(__file__).resolve().parent
CONFIG = {**setup.DEFAULT, "projects": "Work/My projects"}
ANSWER = "Fixed the stale cache bug in the local index."


class SetupTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.account = Path(temp.name).resolve() / "Home folder"
        self.account.mkdir(mode=0o700)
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
