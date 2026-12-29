"""Pure ZeroAgentMemory hook reconciliation for Codex and Claude settings.

No IO and no subprocesses. Installing never approves trust: a client may still ask the
user to review a new or changed hook. Errors are fixed strings without settings data.
"""
from __future__ import annotations

import copy
import json
import math
import os
import re
import shlex
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import Any

EVENTS = ("SessionStart", "UserPromptSubmit", "Stop")
CLIENTS = ("codex", "claude")
TIMEOUT_SECONDS = 8

# Drive-letter paths only; excludes characters special to cmd or Git Bash inside quotes.
_WINDOWS_PATH = re.compile(r'[A-Za-z]:/[^"%$`!^&|<>*?;:\\]+')
_OPEN_MATCHERS = (None, "", "*", ".*")
# Handler fields that change what runs, when it runs, or whether its output is used.
_ALTERING_FIELDS = ("args", "async", "asyncRewake", "if")


def _windows_quote(path: PureWindowsPath) -> str:
    text = path.as_posix()
    if not text.isprintable() or not _WINDOWS_PATH.fullmatch(text):
        raise ValueError("unsafe or non-absolute Windows path")
    return f'"{text}"'


def command(client: str, python: Path, automation: Path, *, windows: bool = os.name == "nt") -> str:
    """Build the hook command; `python` is used only on Windows.

    POSIX uses shlex.quote, which leaves already-safe paths unquoted. The Windows form
    assumes the client passes it verbatim to cmd (/s /c) or Git Bash, not PowerShell.
    """
    if client not in CLIENTS:
        raise ValueError("unsupported client")
    if windows:
        interpreter = _windows_quote(PureWindowsPath(str(python)))
        script = _windows_quote(PureWindowsPath(str(automation)) / "memory.py")
        return f"{interpreter} -I -B -S {script} {client}"
    path = PurePosixPath(str(automation)) / "memory.sh"
    if not path.is_absolute() or not str(path).isprintable():
        raise ValueError("unsafe or non-absolute POSIX path")
    return f"{shlex.quote(str(path))} {client}"


def _unique(pairs: list[tuple[str, Any]]) -> dict:
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate key")
    return result


def _finite(text: str) -> float:
    value = float(text)
    if not math.isfinite(value):
        raise ValueError("non-finite number")
    return value


def read_settings(raw: bytes | None) -> dict:
    """Parse strict UTF-8 JSON (optional BOM); None means the file does not exist."""
    if raw is None:
        return {}
    value = None
    if isinstance(raw, bytes):
        try:
            value = json.loads(raw.decode("utf-8-sig"), object_pairs_hook=_unique,
                               parse_float=_finite, parse_constant=_finite)
        except (ValueError, RecursionError):
            pass  # Raise below so no chained exception retains the document.
    if not isinstance(value, dict):
        raise ValueError("settings must be a valid UTF-8 JSON object with unique keys")
    return value


def _validate(settings: dict, *commands: str) -> None:
    if not isinstance(settings, dict):
        raise ValueError("settings must be an object")
    for text in commands:
        if not isinstance(text, str) or not text.strip() or not text.isprintable():
            raise ValueError("invalid hook command")


def _event_groups(settings: dict, event: str) -> list[dict]:
    """Return one managed event's groups, rejecting shapes that are unsafe to edit."""
    hooks = settings.get("hooks", {})
    groups = hooks.get(event, []) if isinstance(hooks, dict) else None
    if not isinstance(groups, list):
        raise ValueError("unsupported hook settings shape")
    for group in groups:
        handlers = group.get("hooks") if isinstance(group, dict) else None
        if not isinstance(handlers, list) or not all(isinstance(h, dict) for h in handlers):
            raise ValueError("unsupported hook settings shape")
    return groups


def _runs_always(group: dict, handler: dict) -> bool:
    return (group.get("matcher") in _OPEN_MATCHERS and handler.get("type") == "command"
            and all(handler.get(field) in (None, False) for field in _ALTERING_FIELDS))


def installed(settings: dict, cmd: str) -> bool:
    """Report presence only, not trust or disableAllHooks; malformed shapes raise."""
    _validate(settings, cmd)
    found = [[(group, handler) for group in _event_groups(settings, event)
              for handler in group["hooks"] if handler.get("command") == cmd]
             for event in EVENTS]
    return all(len(hits) == 1 and _runs_always(*hits[0]) for hits in found)


def _reconcile_groups(groups: list[dict], cmd: str, owned: tuple, enabled: bool) -> list[dict]:
    def at(spot: tuple[int, int]) -> dict:
        return groups[spot[0]]["hooks"][spot[1]]

    found = [(g, h) for g, group in enumerate(groups)
             for h, handler in enumerate(group["hooks"]) if handler.get("command") in owned]
    usable = [s for s in found if _runs_always(groups[s[0]], at(s))] if enabled else []
    if enabled and len(usable) != len(found):
        raise ValueError("review customized hook conditions before enabling")
    # Prefer an already current handler, then the earliest previous one, edited in place.
    keep = min(usable, key=lambda s: at(s)["command"] != cmd, default=None)
    drop = set(found) - {keep}
    result = [{**group, "hooks": [
        {**handler, "command": cmd} if (g, h) == keep else handler
        for h, handler in enumerate(group["hooks"]) if (g, h) not in drop
    ]} for g, group in enumerate(groups)]
    # Trust can be keyed by index, so a group we emptied is removed only from the tail.
    emptied = {g for g, _ in drop if not result[g]["hooks"]}
    while len(result) - 1 in emptied:
        result.pop()
    if enabled and keep is None:
        handler = {"type": "command", "command": cmd, "timeout": TIMEOUT_SECONDS}
        # Reuse a bare empty group so disabling then enabling restores the same index.
        slot = next((i for i, g in enumerate(result) if g == {"hooks": []}), len(result))
        result[slot:slot + 1] = [{"hooks": [handler]}]
    return result


def reconcile(settings: dict, cmd: str, *, enabled: bool, previous: str | None = None) -> dict:
    """Return a copy with exact `cmd`/`previous` handlers installed once or removed."""
    owned = (cmd,) if previous is None else (cmd, previous)
    _validate(settings, *owned)
    if enabled and settings.get("disableAllHooks", False) is not False:
        raise ValueError("hooks are disabled in client settings")
    result = copy.deepcopy(settings)
    for event in EVENTS:
        groups = _event_groups(result, event)
        updated = _reconcile_groups(groups, cmd, owned, enabled)
        if updated == groups:
            continue
        if updated:
            result.setdefault("hooks", {})[event] = updated
        else:
            del result["hooks"][event]
    if result.get("hooks") == {} and settings.get("hooks"):
        del result["hooks"]
    return result
