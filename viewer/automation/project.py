"""Private project storage shared by local memory clients. No transcript access."""
from contextlib import contextmanager
import errno
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import time

WINDOWS = os.name == 'nt'
HOME = Path(__file__).resolve().parents[1]
BINARY = HOME / 'bin' / ('zeroagentmemory.exe' if WINDOWS else 'zeroagentmemory')
CLIENTS = ('codex', 'claude')

if WINDOWS:
    import msvcrt
    F_GETPATH = None

    def _lock(fd, shared):
        # Lock byte zero. msvcrt has no shared mode, so readers take turns.
        deadline = time.monotonic() + 10
        while True:
            os.lseek(fd, 0, os.SEEK_SET)
            try:
                return msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
            except OSError as error:
                if error.errno != errno.EACCES or time.monotonic() > deadline:
                    raise
            time.sleep(0.02)

    def _unlock(fd):
        os.lseek(fd, 0, os.SEEK_SET)
        msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
else:
    import fcntl
    F_GETPATH = getattr(fcntl, 'F_GETPATH', None)

    def _lock(fd, shared):
        fcntl.flock(fd, fcntl.LOCK_SH if shared else fcntl.LOCK_EX)

    def _unlock(fd):
        fcntl.flock(fd, fcntl.LOCK_UN)


def digest(value):
    return hashlib.sha256(value.encode('utf-8')).hexdigest()[:48]


def _is_link(info):
    # Windows junctions are reparse points but not symlinks.
    return stat.S_ISLNK(info.st_mode) or bool(
        getattr(info, 'st_file_attributes', 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def linked(path):
    try:
        return _is_link(os.lstat(path))
    except FileNotFoundError:
        return False


def _exposed(info):
    # Windows relies on the ACL inherited from the installer's private folder.
    return not WINDOWS and (info.st_uid != os.getuid() or bool(info.st_mode & 0o077))


def private(directory):
    if directory.resolve() != directory:
        raise ValueError('unsafe directory')
    directory.mkdir(mode=0o777 if WINDOWS else 0o700, exist_ok=True)
    info = directory.lstat()
    if not stat.S_ISDIR(info.st_mode) or _is_link(info) or _exposed(info):
        raise ValueError('expected private directory')
    return directory


@contextmanager
def opened(path, flags=os.O_RDONLY):
    """Open a private regular file, refusing links and exposed permissions."""
    if linked(path):
        raise ValueError('unsafe file')
    for name in ('O_NOFOLLOW', 'O_NONBLOCK', 'O_BINARY'):
        flags |= getattr(os, name, 0)
    fd = os.open(path, flags, 0o600)
    try:
        info, current = os.fstat(fd), os.lstat(path)
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or _exposed(info)
                or _is_link(current) or not os.path.samestat(info, current)):
            raise ValueError('unsafe file')
        yield fd
    finally:
        os.close(fd)


@contextmanager
def locked_file(path, shared=False):
    """Exclusive read/write access, creating the file; shared access only reads."""
    with opened(path, os.O_RDONLY if shared else os.O_RDWR | os.O_CREAT) as fd:
        _lock(fd, shared)
        try:
            os.lseek(fd, 0, os.SEEK_SET)
            yield fd
        finally:
            _unlock(fd)


def read_at(fd, size, offset=0):
    os.lseek(fd, offset, os.SEEK_SET)
    return os.read(fd, size)


def write_at(fd, data, offset=0):
    os.lseek(fd, offset, os.SEEK_SET)
    view = memoryview(data)
    while len(view):
        count = os.write(fd, view)
        if count <= 0:
            raise OSError('write failed')
        view = view[count:]


def settings():
    """Return (projects folder, enabled clients) from the installer's setup.json."""
    private(HOME)
    with opened(HOME / 'setup.json') as fd:
        raw = read_at(fd, 8193)
    data = json.loads(raw) if len(raw) <= 8192 else None
    if not isinstance(data, dict) or type(data.get('version')) is not int or data['version'] != 1:
        raise ValueError('invalid setup')
    folder, clients = data.get('projects'), data.get('clients')
    if not isinstance(clients, list) or any(c not in CLIENTS for c in clients):
        raise ValueError('invalid setup clients')
    if not isinstance(folder, str) or any(c in '\\:' or ord(c) < 32 for c in folder):
        raise ValueError('invalid projects folder')
    parts = folder.split('/')
    # A leading dot covers '.', '..' and hidden folders. Windows drops trailing dots and spaces.
    if any(not p or p.startswith('.') or (WINDOWS and p[-1] in ' .') for p in parts):
        raise ValueError('invalid projects folder')
    home = Path.home()
    if not home.is_absolute():
        raise ValueError('invalid home folder')
    root = home.resolve().joinpath(*parts)
    if linked(root) or root.resolve() != root:
        raise ValueError('unsafe projects folder')
    return root, tuple(clients)


try:
    DEVELOPER = settings()[0]
except (OSError, ValueError, RuntimeError):
    DEVELOPER = None  # No project resolves; callers report settings() errors.


def root_for(path):
    if DEVELOPER is None or not isinstance(path, str) or not path:
        return None
    raw = Path(path)
    if '..' in raw.parts or DEVELOPER not in raw.parents or not raw.is_dir():
        return None
    cwd = raw.resolve(strict=True)
    if cwd != raw:
        return None
    # APFS can resolve alternate spellings to the same folder. Use the spelling
    # from its open handle so aliases cannot create a second archive policy.
    if F_GETPATH is not None:
        fd = os.open(cwd, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            actual = fcntl.fcntl(fd, F_GETPATH, bytes(1024))
            cwd = Path(os.fsdecode(actual.split(bytes(1), 1)[0]))
        finally:
            os.close(fd)
    if DEVELOPER not in cwd.parents:
        return None
    parts = cwd.relative_to(DEVELOPER).parts
    if parts[0].startswith('.') or any(part.casefold() == '.git' for part in parts):
        return None
    while True:
        marker = cwd / '.git'
        if linked(marker):
            return None
        if marker.exists() or cwd.parent == DEVELOPER:
            return cwd
        cwd = cwd.parent


def project_key(root):
    # Reuse the store installed before the other projects were added.
    default = Path.home().resolve() / 'Developer'
    if DEVELOPER == default and root == default / 'ZeroAgentMemory':
        return 'zeroagentmemory'
    return 'p-' + digest(str(root))


def check_identity(root, key, *, reassociate=False):
    # A path is a stable lookup key. It is not consent for a replacement checkout.
    info = root.stat()
    marker = root / '.git'
    identity = [info.st_dev, info.st_ino]
    if marker.exists():
        git = marker.lstat()
        identity.extend((git.st_dev, git.st_ino))
    value = json.dumps(identity).encode('ascii')
    with locked_file(private(HOME / 'identities') / key) as fd:
        prior = read_at(fd, 512)
        if prior == value:
            return
        if prior and not reassociate:
            raise ValueError('project directory changed')
        write_at(fd, value)
        os.ftruncate(fd, len(value))
        os.fsync(fd)


class Store:
    def __init__(self, root, client, *, reassociate=False):
        if client not in CLIENTS or not isinstance(root, Path) or root_for(str(root)) != root:
            raise ValueError('invalid project or client')
        self.key = project_key(root)
        check_identity(root, self.key, reassociate=reassociate)
        self.client = client
        self.path = private(private(HOME) / 'projects') / self.key

    def run(self, *args, data=None):
        argv = [str(BINARY), '--dir', str(self.path), '--workspace', 'developer',
                '--project', self.key, '--agent', self.client, '--json', *args]
        env = ({k: os.environ[k] for k in ('SystemRoot', 'TEMP', 'TMP', 'USERPROFILE', 'LOCALAPPDATA')
                if k in os.environ} if WINDOWS else {'PATH': '/usr/bin:/bin'})
        result = subprocess.run(argv, cwd=HOME, input=b'' if data is None else json.dumps(
            data, ensure_ascii=False).encode('utf-8'), stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, env=env, check=True, timeout=3,
            creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
        return json.loads(result.stdout)

    @contextmanager
    def lock(self):
        with locked_file(private(HOME / 'locks') / self.key):
            yield

    def exists(self):
        if linked(self.path):
            raise ValueError('unexpected link')
        if self.path.exists():
            private(self.path)
            return True
        return False

    def approved(self, draft):
        return self.run('preview', data=draft).get('clean') is True

    def first(self, *tags):
        args = [v for tag in tags for v in ('--tag', tag)]
        rows = self.run('list', '--limit', '1', *args)['items']
        return self.run('inspect', rows[0]['id']) if rows else None

    def write(self, draft, old=None):
        if not self.approved(draft):
            return False
        if not self.exists():
            self.run('init')
        if old is None:
            self.run('save', data=draft)
        else:
            args = ['update', old['id'], '--expected-revision', str(old['revision'])]
            if old['generation'] is not None:
                args.extend(['--expected-generation', old['generation']])
            self.run(*args, data=draft)
        return True
