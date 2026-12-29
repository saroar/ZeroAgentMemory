"""Opt-in private archive of user prompts and final assistant replies. Default OFF."""
from contextlib import contextmanager
from datetime import timezone, datetime
import json
import os
from pathlib import Path
import re

import project
from project import locked_file, private, read_at, write_at
from summary_filter import credential_risk

LIMIT = 500 * 1024
FIELDS = {'UserPromptSubmit': ('user', 'prompt'), 'Stop': ('assistant', 'last_assistant_message')}
SECRET = re.compile(r"""
    -----BEGIN[ ][A-Z0-9 ]{0,40}PRIVATE[ ]KEY.*?(?:-----END[ ][A-Z0-9 ]{0,40}PRIVATE[ ]KEY(?:[ ]BLOCK)?-----|\Z)
  | (?i:\bauthorization["']?\s{0,8}[:=]\s{0,8}["']?(?:[\w-]{1,20}\s{1,8})?|\bbearer\s{1,8})[\w.~+/=-]{8,}
  | \b(?:sk-|[srp]k_(?:live|test)_|gh[pousr]_|github_pat_|glpat-|xox[a-z]-|npm_|hf_|AIza)[\w-]{16,}
  | \b(?:AKIA|ASIA)[A-Z0-9]{16}\b
  | \beyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]*
  | (?<=://)[^/\s:@]{0,256}:[^/\s@]{1,256}(?=@)
""", re.X | re.S)


def archive_path(store) -> Path:
    return project.HOME / 'archives' / store.key


def _folder(store) -> Path:
    for path in (project.HOME, project.HOME / 'archives', archive_path(store)):
        private(path)
    return archive_path(store)


def _default():
    return project.HOME / 'archives' / 'default-enabled'


@contextmanager
def _preference(path):
    """Yield True, False or None (unset) while holding a shared lock."""
    if not os.path.lexists(path):
        yield None
        return
    with locked_file(path, shared=True) as fd:
        flag = read_at(fd, 2)
        if flag not in (b'0', b'1'):
            raise ValueError('invalid recording preference')
        yield flag == b'1'


def developer_default():
    if not os.path.lexists(project.HOME / 'archives'):
        return False
    private(private(project.HOME) / 'archives')
    with _preference(_default()) as value:
        return value is True


def enabled(store) -> bool:
    try:
        if os.path.lexists(archive_path(store)):
            with _preference(_folder(store) / 'enabled') as value:
                if value is not None:
                    return value
        return developer_default()
    except (OSError, ValueError):
        return False


def configure(store, enable: bool) -> None:
    if store is None:
        private(private(project.HOME) / 'archives')
        path = _default()
    else:
        path = _folder(store) / 'enabled'
    with locked_file(path) as fd:
        write_at(fd, b'1' if enable else b'0')
        os.ftruncate(fd, 1)
        os.fsync(fd)


def _write(fd: int, line: bytes) -> None:
    size = os.fstat(fd).st_size
    if size and read_at(fd, 1, size - 1) != b'\n':
        line = b'\n' + line  # isolate a tail torn by an earlier crash
    try:
        write_at(fd, line, size)
    except BaseException:
        os.ftruncate(fd, size)
        raise


def append(store, sid: str, event: dict) -> None:
    if not enabled(store):
        return
    role, field = FIELDS.get(event.get('hook_event_name'), (None, None))
    text = event.get(field) if role else None
    if not isinstance(text, str) or not text.strip() or len(text) > LIMIT:
        return
    # Omit the full message if it resembles a credential. Never guess its end.
    if credential_risk(text) or SECRET.search(text):
        text = '[REDACTED]'
    model = event.get('model') or event.get('model_name')
    if (not isinstance(model, str) or not re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9.:_/-]{0,55}', model)
            or credential_risk(model) or SECRET.search(model) or re.search(r'(?i)sk-|[a-z0-9]{22,}', model)):
        model = ''
    record = {'model': model, 'time': datetime.now(timezone.utc).isoformat(timespec='seconds'), 'role': role,
              'client': store.client, 'text': text}
    line = (json.dumps(record, ensure_ascii=False) + '\n').encode('utf-8', 'replace')
    if len(line) > LIMIT:
        return
    # Project preferences are set under the same store lock. Holding the lock on
    # the inherited default keeps "off" from completing ahead of a pending write.
    with store.lock():
        folder = _folder(store)
        path = folder / 'enabled'
        if not os.path.lexists(path):
            path = _default()
        with _preference(path) as recording:
            if recording is True:
                with locked_file(folder / f'{sid}.jsonl') as fd:
                    _write(fd, line)
