"""First-run setup for the account that launched the default dashboard."""
from __future__ import annotations

import json
import os
from pathlib import Path
import secrets
import shlex
import stat
import sys
import time

import client_hooks
from backend import Backend, Problem, _lstat, _owned, _plain, _read_tail
from history_import import private_write, project_lock

HERE = Path(__file__).resolve().parent
CLIENTS = {"codex": (".codex", "hooks.json"), "claude": (".claude", "settings.json")}
EXE = "zeroagentmemory.exe" if os.name == "nt" else "zeroagentmemory"
SETTINGS_LIMIT = 4_194_304
DEFAULT = {"version": 1, "projects": "Developer", "clients": ["codex", "claude"]}


def location(account: Path) -> Path:
    if sys.platform == "darwin":
        return account / "Library/Application Support/ZeroAgentMemory"
    if os.name == "nt":
        return Path(os.environ.get("LOCALAPPDATA", account / "AppData/Local")) / "ZeroAgentMemory"
    return account / ".local/share/ZeroAgentMemory"


def portable(value: object) -> dict:
    if (not isinstance(value, dict) or set(value) != set(DEFAULT)
            or type(value["version"]) is not int or value["version"] != 1):
        raise Problem("Use a version 1 setup file with projects and clients.")
    folder, clients = value["projects"], value["clients"]
    if (not isinstance(folder, str) or not 1 <= len(folder) <= 500
            or any(ord(c) < 32 or c in '\\:*?"<>|' for c in folder)
            or any(not p or p.startswith((".", " ")) or p.endswith((" ", ".")) for p in folder.split("/"))):
        raise Problem("Choose a visible folder under your home, such as Developer or Work/Repos.")
    if (not isinstance(clients, list) or not all(isinstance(c, str) and c in CLIENTS for c in clients)
            or len(set(clients)) != len(clients)):
        raise Problem("Choose Codex, Claude Code, both or neither.")
    return {"version": 1, "projects": folder, "clients": [c for c in CLIENTS if c in clients]}


def project_root(account: Path, home: Path, config: dict) -> Path:
    root = account / config["projects"]
    if root.is_relative_to(home) or home.is_relative_to(root):
        raise Problem("Keep the projects folder separate from private application data.")
    path = account
    for part in root.relative_to(account).parts:
        path /= part
        info = _lstat(path)
        if info and not _plain(info, True):
            raise Problem("Choose a projects folder without links or file components.")
        if info and sys.platform == "darwin" and part not in os.listdir(path.parent):
            raise Problem("Use the existing folder name exactly as shown in Finder, including capitalization.")
    if root.resolve() != root:
        raise Problem("Use the real projects folder instead of an alias.")
    return root


def parse(raw: bytes) -> dict:
    try:
        return portable(client_hooks.read_settings(raw))
    except (ValueError, RecursionError):
        raise Problem("Invalid setup file. Check the example and remove duplicate keys.") from None


def read_file(path: Path, *, private=True, limit=SETTINGS_LIMIT) -> bytes | None:
    if _owned(path, False, 0o077 if private else 0o022) is None:
        return None
    if path.stat().st_size > limit:
        raise Problem("A setup file is too large to update safely.")
    with os.fdopen(os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
                           | getattr(os, "O_BINARY", 0) | getattr(os, "O_NONBLOCK", 0)), "rb") as stream:
        current = _owned(path, False, 0o077 if private else 0o022)
        if current is None or not os.path.samestat(os.fstat(stream.fileno()), current):
            raise Problem("A settings file changed while opening it.")
        content = stream.read(limit+1)
        if len(content) > limit:
            raise Problem("A setup file is too large to update safely.")
        return content


def saved(home: Path) -> dict | None:
    source = read_file(home / "setup.json", limit=8192)
    return parse(source) if source is not None else None


def encode(value: dict) -> bytes:
    return (json.dumps(value, ensure_ascii=True, indent=2, allow_nan=False) + "\n").encode()


def _write(path: Path, data: bytes, mode: int) -> None:
    tmp = path.parent / (".zam-install-" + secrets.token_hex(14))
    with os.fdopen(os.open(tmp, os.O_CREAT | os.O_EXCL | os.O_WRONLY
                           | getattr(os, "O_BINARY", 0), mode), "wb") as stream:
        try:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        except OSError:
            stream.close()
            tmp.unlink(missing_ok=True)
            raise
    try:
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


class Setup:
    def __init__(self, backend: Backend, *, force=False):
        self.b = backend
        self.home = backend.home
        self.account = backend.account
        if not self.account or backend._manual:
            raise Problem("Setup is available only in the default account dashboard.")
        self.force = force
        self.repair = False
        self.python = Path(sys.executable).absolute()
        self.runtime = self.home / "automation"
        self.installed_exe = self.home / "bin" / EXE

    def _client(self, name):
        folder, filename = CLIENTS[name]
        directory = self.account / folder
        path = directory / filename
        custom = os.getenv("CODEX_HOME" if name == "codex" else "CLAUDE_CONFIG_DIR")
        if custom and Path(custom).expanduser().absolute() != directory:
            raise Problem("Custom client configuration directories require manual integration.")
        if _owned(directory, True) is not None and directory.resolve() != directory:
            raise Problem("The client settings folder is linked.")
        raw = read_file(path, private=False)
        try:
            settings = client_hooks.read_settings(raw)
            command = client_hooks.command(name, self.python, self.runtime)
        except (ValueError, RecursionError):
            raise Problem("Check the client's settings JSON and installation paths.") from None
        return path, raw, settings, command

    def _previous_command(self, name):
        if os.name == "nt":
            interpreter = read_file(self.home / "hook-python", limit=8192)
            if interpreter:
                return client_hooks.command(name, Path(interpreter.decode("utf-8")), self.runtime)
        return None

    def recording(self):
        base = self.b._folder("archives", mask=0o077)
        if base:
            if _read_tail(base / "default-enabled", 1) == (b"1", False):
                return True
            for key in base.iterdir():
                if key.name == "zeroagentmemory" or key.name.startswith("p-"):
                    folder = self.b._folder("archives", key.name, mask=0o077)
                    if folder and _read_tail(folder / "enabled", 1) == (b"1", False):
                        return True
        return False

    def status(self):
        config = saved(self.home)
        current, blocked = [], []
        for name in CLIENTS:
            try:
                _, _, obj, command = self._client(name)
                if client_hooks.installed(obj, self._previous_command(name) or command):
                    current.append(name)
            except (OSError, ValueError, Problem):
                blocked.append(name)
        return dict(available=True, first=self.force or (config is None and not current),
                    config=config or {**DEFAULT, "clients": current or [c for c in CLIENTS if c not in blocked]},
                    installed=current, blocked=blocked, recording=self.recording())

    def _client_edits(self, config, previous):
        edits = {}
        for name in CLIENTS:
            enabled = name in config["clients"]
            try:
                path, before, obj, command = self._client(name)
                if not enabled and before is None:
                    continue
                new = client_hooks.reconcile(obj, command, enabled=enabled,
                                             previous=self._previous_command(name))
            except (OSError, ValueError, Problem, RecursionError):
                if not enabled and name not in previous:
                    continue
                raise Problem(f"Cannot safely update {name} settings. Check the JSON, hooks and permissions.") from None
            if new != obj:
                encoded = encode(new)
                if len(encoded) > SETTINGS_LIMIT:
                    raise Problem(f"Updated {name} settings would exceed the supported file size.")
                edits[path] = (before, encoded, 0o600)
        return edits

    def apply(self, value, *, acknowledge=False):
        config = portable(value)
        root = project_root(self.account, self.home, config)
        with project_lock(self.b, "setup-v1"):
            prior = saved(self.home)
            if not self.repair and self.b.developer != self.account / (prior or DEFAULT)["projects"]:
                raise Problem("Another setup changed your projects folder. Restart the dashboard.")
            if config["clients"] and self.recording() and not acknowledge:
                raise Problem("Confirm that existing recording preferences will stay active.")
            changes = self._client_edits(config, prior["clients"] if prior else [])
            edits = {}
            def stage(path, data, mode=0o600):
                before = read_file(path, private=False, limit=256*1024*1024)
                if before != data or mode == 0o700 and not os.access(path, os.X_OK):
                    edits[path] = (before, data, mode)
            self.b._make_folder("bin")
            _owned(self.installed_exe.parent, True, 0o077)
            if self.b.binary != self.installed_exe:
                stage(self.installed_exe, self.b.binary.read_bytes(), 0o700)
            elif _owned(self.installed_exe, False) is None:
                raise Problem("Select an installed ZeroAgentMemory binary.")
            if config["clients"]:
                self.b._make_folder("automation")
                _owned(self.runtime, True, 0o077)
                for name in ("project.py", "archive.py", "memory.py", "summaries.py", "summary_filter.py"):
                    source = HERE / name if name == "summary_filter.py" else HERE / "automation" / name
                    data = source.read_bytes()
                    compile(data, name, "exec")
                    stage(self.runtime / name, data)
                if os.name == "nt":
                    stage(self.home / "hook-python", str(self.python).encode("utf-8"))
                else:
                    launcher = "#!/bin/sh\nset -eu\numask 077\nexec " + shlex.join(
                        [str(self.python), "-I", "-B", "-S", str(self.runtime / "memory.py")]) + ' "$@"\n'
                    stage(self.runtime / "memory.sh", launcher.encode(), 0o700)
            moved = config["projects"] != (prior or DEFAULT)["projects"]
            if moved and self.b._folder("archives", mask=0o077):
                flag = self.home / "archives/default-enabled"
                if read_file(flag) is not None:
                    stage(flag, b"0")
            stage(self.home / "setup.json", encode(config))
            edits.update(changes)
            root.mkdir(mode=0o700, parents=True, exist_ok=True)
            if root != project_root(self.account, self.home, config):
                raise Problem("The projects folder changed.")
            for path in changes:
                path.parent.mkdir(mode=0o700, exist_ok=True)
                _owned(path.parent, True)
            self._commit(edits)
            self.force = self.repair = False
            self.b.developer = root
            self.b._targets.clear()
            self.b._import_plan = None
            self.b.binary = self.installed_exe
        return {"config": config, "updated": len(edits), "moved": moved}

    def _commit(self, edits):
        # Preflight before publication. Leave complete private backups on upgrades.
        backup = None
        modified = []
        for path, (old, _, _) in edits.items():
            if old is not None:
                if backup is None:
                    backup = self.b._make_folder("setup-backups", str(time.time_ns())+"-"+secrets.token_hex(4))
                private_write(backup / (path.parent.name + "-" + path.name), old)
        try:
            for path, (old, new, mode) in edits.items():
                _owned(path.parent, True)
                if read_file(path, private=False, limit=256*1024*1024) != old:
                    raise Problem("Settings changed during setup. Close the other editor and retry.")
                previous = stat.S_IMODE(path.stat().st_mode) if old is not None else None
                _write(path, new, mode)
                modified.append((path, previous))
                if read_file(path, private=False, limit=256*1024*1024) != new:
                    raise Problem("Could not verify an installed file.")
        except (OSError, Problem):
            incomplete = False
            for path, mode in reversed(modified):
                before, after, _ = edits[path]
                try:
                    if read_file(path, private=False, limit=256*1024*1024) != after:
                        incomplete = True
                    elif before is None:
                        path.unlink()
                    else:
                        _write(path, before, mode)
                except (OSError, Problem):
                    incomplete = True
            if incomplete:
                raise Problem("A concurrent change prevented rollback. Check the private setup backups.") from None
            raise
