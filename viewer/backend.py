"""ZeroAgentMemory viewer backend: allowlisted project discovery plus a thin CLI bridge."""

from __future__ import annotations

import hashlib
import json
import os
import re
import secrets
import stat
import subprocess
import sys
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

WORKSPACE = "developer"
MAIN_KEY = "zeroagentmemory"
MAIN_NAME = "ZeroAgentMemory"
AUTO_TAG = "zam-auto-v1"
FIELDS = ("type", "title", "content", "tags", "sources", "importance", "confidence", "expires_at")
MAX_DRAFT_BYTES = 1024 * 1024
MAX_TAIL_BYTES = 512 * 1024
MAX_MESSAGES = 1000
MAX_CONVERSATIONS = 100
NAME_SURROGATE = 0x20000000  # Windows reparse-tag bit set for symlinks and junctions.

CHAT_ID = re.compile(r"[0-9a-f]{48}")
RECORD_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:-]{0,127}")
TOKEN = re.compile(r"[A-Za-z0-9_][A-Za-z0-9._:+/=-]{0,255}")
KIND = re.compile(r"[A-Za-z][A-Za-z0-9_-]{0,63}")

STALE = "This project is no longer available. Refresh the project list."
UNSAFE = "A storage path is a link, a special file or not private, so it was not opened."
CONFLICT = "This memory changed since you opened it. Reload it and try again."
EMPTY = "This project has no saved memories yet."
SENSITIVE = "This text may contain a secret or private value. Remove it and try again."
GENERIC = "The request could not be completed."

# Matched against the CLI error code only; CLI messages may echo user input.
CLI_ERRORS = (
    (("conflict", "revision", "generation", "stale", "mismatch"), CONFLICT),
    (("not_found", "notfound", "missing"), "That memory was not found. It may have been deleted."),
    (("unsafe_path",), UNSAFE),
    (("secret", "sensitive", "redact"), SENSITIVE),
    (("quota", "limit", "capacity", "full", "too_large"), "A memory storage limit was reached."),
    (("busy", "lock", "timeout"), "The memory store is busy. Try again in a moment."),
    (("corrupt", "integrity"), "The memory store failed an integrity check."),
    (("invalid", "validation", "usage", "argument"), "Some of the details are not valid. Check them and try again."),
)


class Problem(Exception):
    """A failure whose message is safe to show to the user."""


@dataclass(frozen=True)
class Target:
    key: str
    name: str
    root: Path | None  # None for a manually bound store.
    store: Path
    workspace: str
    project: str


def _lstat(path: Path) -> os.stat_result | None:
    try:
        return os.lstat(path)
    except (FileNotFoundError, NotADirectoryError):
        return None


def _plain(info: os.stat_result, directory: bool) -> bool:
    """True for a real directory or regular file, never a link, junction or device."""
    expected = stat.S_ISDIR if directory else stat.S_ISREG
    return expected(info.st_mode) and not getattr(info, "st_reparse_tag", 0) & NAME_SURROGATE


def _owned(path: Path, directory: bool, mask: int = 0o022) -> os.stat_result | None:
    """Return the stat of a trusted path, None if absent; raise if it is unsafe."""
    info = _lstat(path)
    if info is None:
        return None
    if not _plain(info, directory) or (not directory and info.st_nlink != 1):
        raise Problem(UNSAFE)
    if os.name != "nt" and (info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) & mask):
        raise Problem(UNSAFE)
    return info


def private_mkdir(path: Path) -> None:
    """Create the leaf directory `path`, private to the current user.

    On Windows the owner and protected ACL are set atomically at creation.
    An existing directory is left untouched. The caller rechecks links and type.
    """
    if os.name != "nt":
        path.mkdir(mode=0o700, exist_ok=True)
        return

    import ctypes
    import errno
    from ctypes import wintypes

    name = str(path)
    if "\0" in name:  # ctypes would silently truncate the path here.
        raise OSError(errno.EINVAL, "Path contains a null character", name)

    class SecurityAttributes(ctypes.Structure):
        _fields_ = [
            ("nLength", wintypes.DWORD),
            ("lpSecurityDescriptor", wintypes.LPVOID),
            ("bInheritHandle", wintypes.BOOL),
        ]

    advapi32 = ctypes.WinDLL("advapi32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

    get_token_info = advapi32.GetTokenInformation
    get_token_info.argtypes = [
        wintypes.HANDLE,
        ctypes.c_int,
        wintypes.LPVOID,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
    ]
    get_token_info.restype = wintypes.BOOL

    sid_to_string = advapi32.ConvertSidToStringSidW
    sid_to_string.argtypes = [wintypes.LPVOID, ctypes.POINTER(wintypes.LPWSTR)]
    sid_to_string.restype = wintypes.BOOL

    sddl_to_descriptor = advapi32.ConvertStringSecurityDescriptorToSecurityDescriptorW
    sddl_to_descriptor.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.LPVOID),
        ctypes.POINTER(wintypes.ULONG),
    ]
    sddl_to_descriptor.restype = wintypes.BOOL

    create_directory = kernel32.CreateDirectoryW
    create_directory.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(SecurityAttributes)]
    create_directory.restype = wintypes.BOOL

    local_free = kernel32.LocalFree
    local_free.argtypes = [wintypes.LPVOID]
    local_free.restype = wintypes.LPVOID

    def check(succeeded: int) -> None:
        if not succeeded:
            raise ctypes.WinError(ctypes.get_last_error())

    # Pointer-aligned storage for TOKEN_USER plus the largest possible SID.
    # Its first field is the SID pointer, which points into this same buffer.
    token_user = (wintypes.LPVOID * 32)()
    needed = wintypes.DWORD()
    sid_text = wintypes.LPWSTR()
    descriptor = wintypes.LPVOID()
    try:
        # -4 is GetCurrentProcessToken(), a pseudohandle that needs no closing.
        # 1 is TokenUser.
        check(
            get_token_info(
                wintypes.HANDLE(-4),
                1,
                token_user,
                ctypes.sizeof(token_user),
                ctypes.byref(needed),
            )
        )
        check(sid_to_string(token_user[0], ctypes.byref(sid_text)))
        user = sid_text.value
        sddl = f"O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
        # 1 is SDDL_REVISION_1.
        check(sddl_to_descriptor(sddl, 1, ctypes.byref(descriptor), None))
        attributes = SecurityAttributes(
            ctypes.sizeof(SecurityAttributes), descriptor, False
        )
        if not create_directory(name, ctypes.byref(attributes)):
            error = ctypes.WinError(ctypes.get_last_error())
            if error.winerror != 183 or not path.is_dir():
                raise error
    finally:
        # LocalFree accepts null, so partial failures need no special handling.
        local_free(descriptor)
        local_free(sid_text)


def create_data_home(path: Path) -> None:
    """Create missing ancestors with the same ownership as the data folder."""
    pending = []
    while _lstat(path) is None:
        if path.parent == path:
            raise Problem(UNSAFE)
        pending.append(path)
        path = path.parent
    for folder in reversed(pending):
        private_mkdir(folder)
        if _owned(folder, True) is None:
            raise Problem(UNSAFE)


def _subdirs(path: Path) -> list[Path]:
    """Visible, real, immediate subdirectories."""
    found = []
    try:
        with os.scandir(path) as entries:
            for entry in entries:
                if entry.name.startswith(".") or not entry.is_dir(follow_symlinks=False):
                    continue
                info = _lstat(path / entry.name)
                if info and _plain(info, True):
                    found.append(path / entry.name)
    except OSError:
        return []
    return found


def _is_repo(path: Path) -> bool:
    try:
        info = _lstat(path / ".git")
    except OSError:
        return False
    return bool(info) and (_plain(info, True) or _plain(info, False))


def _read_tail(path: Path, limit: int, end: int | None = None) -> tuple[bytes, bool] | None:
    """Read at most `limit` trailing bytes of a private file, starting on a line boundary."""
    before = _owned(path, False, 0o077)
    if before is None:
        return None
    flags = os.O_RDONLY
    for name in ("O_NOFOLLOW", "O_NONBLOCK", "O_CLOEXEC", "O_BINARY"):
        flags |= getattr(os, name, 0)
    with os.fdopen(os.open(path, flags), "rb") as handle:
        info = os.fstat(handle.fileno())
        if not stat.S_ISREG(info.st_mode) or not os.path.samestat(before, info):
            raise Problem(UNSAFE)
        stop = min(end, info.st_size) if end is not None else info.st_size
        start = max(0, stop - limit - 1)
        handle.seek(start)
        data = handle.read(stop - start)
    return (data.partition(b"\n")[2], True) if start else (data, False)


def _run(argv: list[str], payload: bytes | None, timeout: float) -> tuple[int, bytes, bytes]:
    source: dict[str, Any] = {"stdin": subprocess.DEVNULL} if payload is None else {"input": payload}
    try:
        done = subprocess.run(
            argv,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
            check=False,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            **source,
        )
    except subprocess.TimeoutExpired:
        raise Problem("The request took too long. Reload to see the current state before retrying.") from None
    except OSError:
        raise Problem("ZeroAgentMemory could not be started. Check that it is installed.") from None
    return done.returncode, done.stdout, done.stderr


def _explain(stderr: bytes) -> str:
    """Translate a CLI error code without repeating the CLI's own message."""
    text = stderr.decode("utf-8", "replace").strip()
    for candidate in (text, *reversed(text.splitlines())):
        try:
            error = json.loads(candidate)
        except ValueError:
            continue
        if isinstance(error, dict):
            code = str(error.get("code", "")).lower().replace("-", "_")
            for words, message in CLI_ERRORS:
                if any(word in code for word in words):
                    return message
            break
    return "The memory store could not complete that request."


def _match(value: Any, pattern: re.Pattern[str], label: str) -> str:
    if not isinstance(value, str) or not pattern.fullmatch(value):
        raise Problem(f"The {label} is not valid.")
    return value


def _integer(value: Any, label: str, low: int, high: int) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or not low <= value <= high:
        raise Problem(f"The {label} is not valid.")
    return value


def _text(value: Any, label: str, limit: int) -> str:
    """Optional single-line text used as a command argument."""
    if value is None:
        return ""
    if not isinstance(value, str) or len(value) > limit:
        raise Problem(f"The {label} is not valid.")
    value = value.strip()
    if any(ord(char) < 32 or ord(char) == 127 for char in value):
        raise Problem(f"The {label} contains unsupported characters.")
    return value


def _page(req: dict, default: int) -> list[str]:
    limit = _integer(req.get("limit", default), "page size", 1, 100)
    offset = _integer(req.get("offset", 0), "page offset", 0, 10_000_000)
    return ["--limit", str(limit), "--offset", str(offset)]


def _versioned(req: dict) -> tuple[str, int, list[str]]:
    record = _match(req.get("id"), RECORD_ID, "memory id")
    revision = _integer(req.get("revision"), "revision", 0, 2**53)
    args = ["--expected-revision", str(revision)]
    if req.get("generation") is not None:
        args += ["--expected-generation", _match(req["generation"], TOKEN, "generation")]
    return record, revision, args


def _draft(value: Any, partial: bool = False) -> dict:
    """Validate a draft. A partial draft contains only the fields being changed."""
    if not isinstance(value, dict) or set(value) - set(FIELDS):
        raise Problem("The memory details are not valid.")
    # Null means "not provided", except for expiry, where it means "never expires".
    draft = {key: item for key, item in value.items() if item is not None or key == "expires_at"}
    if not partial:
        draft = {"tags": [], "sources": [], **draft}
    for field in ("type", "title", "content"):
        if field not in draft and partial:
            continue
        if not isinstance(draft.get(field), str) or not draft[field].strip():
            raise Problem(f"Enter a {field} for this memory.")
    if "type" in draft:
        _match(draft["type"], KIND, "memory type")
    for field in ("tags", "sources"):
        if not isinstance(draft.get(field, []), list):
            raise Problem(f"The {field} are not valid.")
    if not all(isinstance(tag, str) for tag in draft.get("tags", [])):
        raise Problem("The tags are not valid.")
    if AUTO_TAG in draft.get("tags", []):
        raise Problem("That tag is reserved for automatic summaries.")
    for field in ("importance", "confidence"):
        number = draft.get(field, 0)
        if isinstance(number, bool) or not isinstance(number, (int, float)):
            raise Problem(f"The {field} is not valid.")
    expiry = draft.get("expires_at")
    if isinstance(expiry, bool) or not isinstance(expiry, (str, int, type(None))):
        raise Problem("The expiry date is not valid.")
    if len(json.dumps(draft)) > MAX_DRAFT_BYTES:
        raise Problem("This memory is too large to save.")
    return draft


class Backend:
    """Serves viewer requests. The caller must serialize calls."""

    def __init__(self, binary: Path, home: Path, developer: Path,
                 manual: tuple[Path, str, str] | None = None, *, account: Path | None = None) -> None:
        self.account = account
        self.setup = None
        self._import_plan = None
        self.binary = Path(binary).absolute()
        self.home = Path(home).resolve()
        self.developer = Path(developer).resolve()
        self._manual: Target | None = None
        if manual is not None:
            store, workspace, project = manual
            if (not store.is_absolute() or os.path.realpath(store) != str(store)
                    or not _lstat(store) or not _plain(store.lstat(), True)):
                raise Problem("Select an existing, non-linked store directory.")
            self._manual = Target("manual", project, None, Path(store), workspace, project)
        self._targets: dict[str, Target] = {}
        self._ops = {
            "change": self._change, "status": self._status, "list": self._list, "inspect": self._inspect,
            "history": self._history, "save": self._save, "update": self._update,
            "delete": self._delete, "backup": self._backup, "archive": self._archive,
            "conversations": self._conversations, "conversation": self._conversation,
        }

    def call(self, req: dict) -> dict:
        op = req.get("op") if isinstance(req, dict) else None
        try:
            if op == "setup-status":
                return self.setup.status() if self.setup else {"available": False}
            if op == "setup-apply":
                if self.setup is None or req.get("confirm") != "APPLY":
                    raise Problem("Review the client settings before applying setup.")
                return self.setup.apply(req.get("config"), acknowledge=req.get("keepRecording") is True)
            if self.setup and self.setup.repair and op != "theme":
                if op in ("projects", "catalog"):
                    return {"projects": [], "canImport": False}
                raise Problem("Choose a valid projects folder in setup first.")
            if op in ("catalog", "theme", "scan-history", "import-history"):
                from history_import import History, catalog, preferences
                if op == "catalog":
                    return catalog(self)
                if op == "theme":
                    return preferences(self, req)
                if op == "scan-history":
                    self._import_plan = History(self)
                    return self._import_plan.scan(req)
                if self._import_plan is None:
                    raise Problem("Scan local history first.")
                return self._import_plan.commit(req)
            if op == "projects":
                return self._projects()
            if op == "recording-default":
                return self._recording_default(req)
            handler = self._ops.get(op) if isinstance(op, str) else None
            if handler is None:
                raise Problem("That action is not supported.")
            return handler(self._target(req.get("key")), req)
        except (OSError, ValueError):
            # The original error can contain paths or input, so it is not chained.
            raise Problem(GENERIC) from None

    # Discovery and path safety

    def _discover(self) -> None:
        if self._manual:
            self._targets = {self._manual.key: self._manual}
            return
        found: dict[str, Target] = {}

        def add(key: str, name: str, root: Path | None) -> None:
            found[key] = Target(key, name, root, self.home / "projects" / key, WORKSPACE, key)

        for top in _subdirs(self.developer):
            nested = [child for child in _subdirs(top) if _is_repo(child)]
            for root in (top, *nested):
                try:
                    digest = hashlib.sha256(str(root).encode()).hexdigest()[:48]
                except UnicodeEncodeError:
                    continue
                main = root == Path.home() / "Developer" / MAIN_NAME
                add(MAIN_KEY if main else f"p-{digest}", root.relative_to(self.developer).as_posix(), root)
        # A hash alone cannot identify the discovery root that owns an orphan store.
        if self.account:
            from history_import import saved_roots
            for entry in saved_roots(self):
                found[entry.key] = entry
        self._targets = found

    def _target(self, key: Any) -> Target:
        if not self._targets:
            self._discover()
        target = self._targets.get(key) if isinstance(key, str) else None
        if target is None:
            raise Problem(STALE)
        if target.root is not None:
            info = _lstat(target.root)
            if (info is None or not _plain(info, True)
                    or os.path.realpath(target.root) != str(target.root)
                    or not (target.root.parent == self.developer or _is_repo(target.root))):
                raise Problem(STALE)
        return target

    def _folder(self, *parts: str, mask: int = 0o022) -> Path | None:
        """Return a folder under home once every component is verified, None if absent."""
        path = self.home
        if _owned(path, True) is None:
            return None
        for part in parts:
            path = path / part
            if _owned(path, True, mask) is None:
                return None
        return path

    def _make_folder(self, *parts: str) -> Path:
        path = self.home
        create_data_home(path)
        if _owned(path, True) is None:
            raise Problem(UNSAFE)
        for component in parts:
            path = path / component
            if _owned(path, True) is None:
                private_mkdir(path)
                if _owned(path, True) is None:
                    raise Problem(UNSAFE)
        return path

    def _has_store(self, target: Target) -> bool:
        if self._manual:
            info = _lstat(target.store)
            if info is not None and not _plain(info, True):
                raise Problem(UNSAFE)
            present = info is not None
        else:
            present = self._folder("projects", target.key) is not None
        if not present:
            return False
        files = [_lstat(target.store / f"memory.db{suffix}") for suffix in ("", "-wal", "-shm")]
        if any(info is not None and not _plain(info, False) for info in files):
            raise Problem(UNSAFE)
        return files[0] is not None

    def _require_store(self, target: Target) -> None:
        if not self._has_store(target):
            raise Problem(EMPTY)

    # CLI

    def _cli(self, target: Target, *args: str, payload: dict | None = None, timeout: float = 20,
             agent: str = "operator") -> dict:
        argv = [str(self.binary), "--dir", str(target.store), "--workspace", target.workspace,
                "--project", target.project, "--agent", agent, "--json", *args]
        data = None
        if payload is not None:
            data = json.dumps(payload, ensure_ascii=False, allow_nan=False).encode("utf-8")
        code, out, err = _run(argv, data, timeout)
        if code:
            raise Problem(_explain(err))
        try:
            result = json.loads(out) if out.strip() else {}
        except ValueError:
            result = None
        if not isinstance(result, dict):
            raise Problem("The memory store returned an unexpected response.")
        return result

    def _preview(self, target: Target, draft: dict) -> None:
        if self._cli(target, "preview", payload=draft).get("clean") is not True:
            raise Problem(SENSITIVE)

    # Memory operations

    def _projects(self) -> dict:
        self._discover()
        rows = []
        for target in self._targets.values():
            try:
                exists = self._has_store(target)
            except (Problem, OSError):
                exists = False  # Opening the project reports the reason.
            row = {"key": target.key, "name": target.name, "exists": exists,
                   "path": str(target.store if self._manual else target.root or ""),
                   "archive": self._archive_on(target)}
            rank = (not exists, target.name != MAIN_NAME, target.name.casefold())
            rows.append((rank, row))
        return {"projects": [row for _, row in sorted(rows, key=lambda item: item[0])],
                "canImport": bool(self.account and not self._manual)}

    def _change(self, target: Target, req: dict) -> dict:
        # Poll metadata only. Never open the database or launch a CLI on an idle refresh.
        token = []
        if self._has_store(target):
            for name in ("memory.db", "memory.db-wal"):
                info = _lstat(target.store / name)
                token.append(None if info is None else str((info.st_mtime_ns, info.st_size)))
        return {"version": token, "archive": self._archive_on(target)}

    def _status(self, target: Target, req: dict) -> dict:
        exists = self._has_store(target)
        if exists:
            result = self._cli(target, "status")
        else:
            usage = ("records", "max_records", "revisions", "max_revisions", "db_bytes", "max_db_bytes")
            result = {"workspace": target.workspace, "project": target.project,
                      "generation": None, "store_generation": None,
                      "stats": {"total": 0, "by_type": []}, "usage": dict.fromkeys(usage, 0)}
        return {**result, "exists": exists, "archive": self._archive_on(target),
                "archiveAvailable": self._automation(target) is not None}

    def _list(self, target: Target, req: dict) -> dict:
        query = _text(req.get("query"), "search", 1000)
        kind = _text(req.get("kind"), "type filter", 64)
        tag = _text(req.get("tag"), "tag filter", 200)
        args = _page(req, 50)
        if kind and kind != "all":
            args += ["--type", _match(kind, KIND, "type filter")]
        if tag:
            if tag.startswith("-"):
                raise Problem("The tag filter cannot start with a dash.")
            args += ["--tag", tag]
        if not self._has_store(target):
            return {"items": [], "next_offset": None, "truncated": False}
        if not query:
            return self._cli(target, "list", *args)
        return self._cli(target, "search", *args, "--", query)

    def _inspect(self, target: Target, req: dict) -> dict:
        record = _match(req.get("id"), RECORD_ID, "memory id")
        self._require_store(target)
        item = self._cli(target, "inspect", record)
        tags = item.get("tags", [])
        if not self._manual and "rolling-summary" in tags:
            sid = next((t[4:] for t in tags if t.startswith("sid-") and CHAT_ID.fullmatch(t[4:])), None)
            if sid:
                try:
                    folder = self._folder("archives", target.key, mask=0o077)
                    if folder and _owned(folder / (sid + ".jsonl"), False, 0o077):
                        item["archiveId"] = sid
                except (Problem, OSError):
                    pass
        return item

    def _history(self, target: Target, req: dict) -> dict:
        record = _match(req.get("id"), RECORD_ID, "memory id")
        args = _page(req, 20)
        self._require_store(target)
        return self._cli(target, "history", record, *args)

    def _save(self, target: Target, req: dict) -> dict:
        draft = _draft(req.get("draft"))
        exists = self._has_store(target)
        if not exists and target.root is None:
            raise Problem("This store is not set up, so nothing can be saved to it.")
        self._preview(target, draft)
        if not exists:
            # Let the engine set the project directory owner and inheritance at creation.
            self._make_folder("projects")
            self._cli(target, "init")
        return self._cli(target, "save", payload=draft)

    def _update(self, target: Target, req: dict) -> dict:
        record, revision, guard = _versioned(req)
        changes = _draft(req.get("draft"), partial=True)
        self._require_store(target)
        current = self._cli(target, "inspect", record)
        if AUTO_TAG in (current.get("tags") or []):
            raise Problem("Automatic summaries are read-only. You can delete this one instead.")
        if current.get("revision") != revision:
            raise Problem(CONFLICT)
        # Start from the stored record so fields the editor did not send are preserved.
        draft = {field: current[field] for field in FIELDS if field in current} | changes
        self._preview(target, draft)
        return self._cli(target, "update", record, *guard, payload=draft)

    def _delete(self, target: Target, req: dict) -> dict:
        if req.get("confirm") != "DELETE":
            raise Problem("Type DELETE to confirm permanent deletion.")
        record, _, guard = _versioned(req)
        self._require_store(target)
        return self._cli(target, "delete", record, *guard, "--permanent")

    def _backup(self, target: Target, req: dict) -> dict:
        self._require_store(target)
        stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
        path = self._make_folder("backups") / f"{target.key}-{stamp}-{secrets.token_hex(4)}.db"
        self._cli(target, "backup", str(path), timeout=120)
        failed = "The backup could not be verified. Do not rely on it; try again."
        try:
            checked = self._cli(target, "verify-backup", str(path), timeout=120)
        except Problem:
            raise Problem(failed) from None
        if _lstat(path) is None or checked.get("ok") is not True:
            raise Problem(failed)
        return {"path": str(path), "ok": True}

    # Conversation archive

    def _archive_on(self, target: Target) -> bool | None:
        if self._manual:
            return None
        try:
            folder = self._folder("archives", target.key, mask=0o077)
            data = _read_tail(folder / "enabled", 1) if folder else None
            if data is None:
                # Read the same preference as the hooks even when --developer disables controls.
                base = self._folder("archives", mask=0o077)
                data = _read_tail(base / "default-enabled", 1) if base else None
                if data is not None and not self.account:
                    from setup_manager import saved, DEFAULT
                    config = saved(self.home) or DEFAULT
                    configured = Path.home().resolve() / config["projects"]
                    root = target.root
                    if root is None or configured not in root.parents:
                        return None
                    parts = root.relative_to(configured).parts
                    if (parts[0].startswith(".") or any(p.casefold() == ".git" for p in parts)
                            or (root.parent != configured and not _is_repo(root))):
                        return None
            if data is None or data == (b"0", False):
                return False
            return True if data == (b"1", False) else None
        except (Problem, OSError):
            return None

    def _automation(self, target: Target | None) -> Path | None:
        """Only execute the per-account installation, never a project copy."""
        if self._manual or self.account != Path.home().resolve():
            return None
        try:
            from setup_manager import location, saved, project_root
            if self.home != location(self.account):
                return None
            config = saved(self.home)
            root = project_root(self.account, self.home, config) if config else self.account / "Developer"
            if self.developer != root or (config and not config['clients']):
                return None
            folder = self._folder("automation", mask=0o077)
            script = folder / ("memory.py" if config else "memory.sh") if folder else None
            return script if script and _owned(script, False, 0o077) else None
        except (Problem, OSError):
            return None

    @staticmethod
    def _launcher(script: Path) -> list[str]:
        if script.suffix == ".py":
            return [sys.executable, "-I", "-B", "-S", str(script)]
        return ["/bin/bash", str(script)]

    def _recording_default(self, req: dict) -> dict:
        if not self.account or self._manual:
            raise Problem("Recording controls require the installed client hooks.")
        script = self._automation(self._target(req.get("key")) if req.get("key") else None)
        if script is None:
            raise Problem("Recording controls are unavailable.")
        action = "status"
        if "enabled" in req:
            if req.get("folder") != self.developer.relative_to(self.account).as_posix():
                raise Problem("Your projects folder changed. Restart the dashboard.")
            enabled = req["enabled"]
            if not isinstance(enabled, bool) or req.get("confirm") != ("RECORD ALL" if enabled else "STOP"):
                raise Problem("Confirm the new recording default.")
            action = "on" if enabled else "off"
        command = [*self._launcher(script), "archive-default-" + action]
        if script.suffix == ".py":
            code, out, _ = _run([*command, str(self.developer)], None, 10)
        else:
            from history_import import project_lock
            with project_lock(self, "setup-v1"):
                if self._automation(None) != script:
                    raise Problem("Setup changed. Restart the dashboard.")
                code, out, _ = _run(command, None, 10)
        state = json.loads(out) if not code else None
        if not isinstance(state, dict) or not isinstance(state.get("enabled"), bool):
            raise Problem("The recording default could not be verified.")
        if "enabled" in req and state["enabled"] is not req["enabled"]:
            raise Problem("Recording change unconfirmed. Refresh Projects.")
        return {"enabled": state["enabled"]}

    def _archive(self, target: Target, req: dict) -> dict:
        enabled = req.get("enabled")
        if not isinstance(enabled, bool):
            raise Problem("Choose whether to turn conversation recording on or off.")
        if enabled and req.get("confirm") != "RECORD":
            raise Problem("Type RECORD to confirm conversation recording.")
        script = self._automation(target)
        if script is None:
            raise Problem("Conversation recording is not available for this project.")
        launcher = self._launcher(script)
        action = "archive-on" if enabled else "archive-off"
        code, _, _ = _run([*launcher, action, str(target.root)], None, 30)
        if code or self._archive_on(target) is not enabled:
            raise Problem("The recording setting could not be confirmed. Reload to see its current state.")
        return {"archive": enabled}

    def _archive_files(self, target: Target) -> list:
        folder = None if self._manual else self._folder("archives", target.key, mask=0o077)
        if folder is None:
            return []
        found = []
        with os.scandir(folder) as entries:
            names = [entry.name for entry in entries]
        for name in names:
            chat, dot, extension = name.partition(".")
            if not CHAT_ID.fullmatch(chat) or dot + extension != ".jsonl":
                continue
            try:
                info = _owned(folder / name, False, 0o077)
            except Problem:
                continue
            if info is not None:
                found.append((info.st_mtime, chat, info.st_size))
        return sorted(found, reverse=True)

    def _conversations(self, target: Target, req: dict) -> dict:
        found = self._archive_files(target)
        if not found:
            return {"items": [], "next_offset": None}
        folder = self._folder("archives", target.key, mask=0o077)
        if folder is None:
            raise Problem(STALE)
        start = _integer(req.get("offset",0), "page offset", 0, 10_000_000)
        end = start + MAX_CONVERSATIONS
        rows = []
        for changed, chat, size in found[start:end]:
            # Read a bounded tail only on the explicit Conversations screen.
            labels = []
            client = ""
            try:
                from history_import import model_name
                tail = _read_tail(folder / f"{chat}.jsonl", 16 * 1024)
                for line in (tail[0].splitlines() if tail else []):
                    try:
                        message = json.loads(line)
                    except (ValueError, RecursionError):
                        continue
                    if not isinstance(message, dict) or message.get("role") != "assistant":
                        continue
                    if message.get("client") in ("codex", "claude"):
                        client = message["client"]
                    name = model_name(message.get("model"))
                    setting = model_name(message.get("thread_model"))
                    label = (name if isinstance(name, str) and name else
                             f"Thread setting · {setting}" if isinstance(setting, str) and setting else
                             client or "Model unknown")
                    if isinstance(label, str) and label not in labels and len(label) <= 90:
                        labels.append(label)
            except (OSError, Problem):
                continue
            rows.append({"id": chat, "bytes": size, "labels": labels[:4], "client": client,
                         "updated_at": datetime.fromtimestamp(changed, timezone.utc).isoformat(timespec="seconds")})
        return {"next_offset": end if end < len(found) else None, "items": rows}

    def _conversation(self, target: Target, req: dict) -> dict:
        chat = _match(req.get("id"), CHAT_ID, "conversation id")
        folder = None if self._manual else self._folder("archives", target.key, mask=0o077)
        path = folder / f"{chat}.jsonl" if folder else None
        info = _owned(path, False, 0o077) if path else None
        end = _integer(req.get("before", info.st_size), "position", 0, info.st_size) if info else 0
        tail = _read_tail(path, MAX_TAIL_BYTES, end) if info else None
        if tail is None:
            return {"items": [], "truncated": False}
        data, truncated = tail
        items = []
        lines = data.splitlines(keepends=True)[-MAX_MESSAGES:]
        cursor = end - sum(map(len, lines))
        for line in lines:
            try:
                entry = json.loads(line.decode("utf-8", "replace"))
            except (ValueError, RecursionError):
                continue  # Blank, damaged or still being written.
            if isinstance(entry, dict) and isinstance(entry.get("text"), str):
                items.append({
                    field: entry[field] if isinstance(entry.get(field), (str, int, float)) else ""
                    for field in ("time", "role", "client", "text", "model", "thread_model")
                })
        return {"items": items, "truncated": truncated or cursor > 0,
                "before": cursor if 0 < cursor < end else None}
