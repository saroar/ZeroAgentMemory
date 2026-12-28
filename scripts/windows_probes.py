"""Private NTFS scratch space, access list facts and pipe reads for the probes on Windows.

New objects receive their access list when they are created. Nothing here can change
the access list of an existing path. Windows PowerShell runs fixed scripts only, and
their inputs arrive as environment variables.
"""
from collections.abc import Iterator
from contextlib import contextmanager
import os
from pathlib import Path
import queue
import secrets
import shutil
import subprocess
import tempfile
import threading
import time
from typing import BinaryIO, NamedTuple

TIMEOUT = 60
SYSTEM = "S-1-5-18"
ADMINISTRATORS = "S-1-5-32-544"
USERS = "S-1-5-32-545"
FULL_CONTROL = 0x1F01FF
INHERITED_BY_ALL = 3  # ContainerInherit and ObjectInherit

# Report only the kind of failure, because messages quote private paths.
WRAPPER = r"""
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try {
%s
} catch {
  [Console]::Error.Write($_.Exception.GetBaseException().GetType().FullName)
  exit 1
}
exit 0
"""

# Fails if the name is taken. Directory creation cannot detect that atomically, so
# callers use an unpredictable name or one inside a private root.
CREATE = r"""
  $path = $env:ZAM_PROBE_PATH
  $folder = $env:ZAM_PROBE_KIND -eq 'directory'
  if ([IO.DriveInfo]::new([IO.Path]::GetPathRoot($path)).DriveFormat -ne 'NTFS') {
    throw [NotSupportedException]::new()
  }
  if ([IO.Directory]::Exists($path) -or [IO.File]::Exists($path)) {
    throw [IO.IOException]::new()
  }
  if ($folder) {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $inherit = [Security.AccessControl.InheritanceFlags]'ContainerInherit, ObjectInherit'
  } else {
    $acl = [Security.AccessControl.FileSecurity]::new()
    $inherit = [Security.AccessControl.InheritanceFlags]::None
  }
  $none = [Security.AccessControl.PropagationFlags]::None
  $allow = [Security.AccessControl.AccessControlType]::Allow
  $full = [Security.AccessControl.FileSystemRights]::FullControl
  $read = [Security.AccessControl.FileSystemRights]::ReadAndExecute
  $user = [Security.Principal.WindowsIdentity]::GetCurrent().User
  $acl.SetOwner($user)
  $acl.SetAccessRuleProtection($true, $false)
  foreach ($sid in @($user.Value, 'S-1-5-18', 'S-1-5-32-544')) {
    $id = [Security.Principal.SecurityIdentifier]::new($sid)
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($id, $full, $inherit, $none, $allow))
  }
  if ($env:ZAM_PROBE_EXTRA) {
    $id = [Security.Principal.SecurityIdentifier]::new($env:ZAM_PROBE_EXTRA)
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($id, $read, $inherit, $none, $allow))
  }
  if ($folder) {
    [void][IO.Directory]::CreateDirectory($path, $acl)
  } else {
    $write = [Security.AccessControl.FileSystemRights]::Write
    [IO.FileStream]::new($path, [IO.FileMode]::CreateNew, $write, [IO.FileShare]::None,
      4096, [IO.FileOptions]::None, $acl).Dispose()
  }
"""

# One line for the user, one for the object, then one for each rule. Numeric SIDs
# avoid localized account names.
ACCESS = r"""
  $path = $env:ZAM_PROBE_PATH
  if ([IO.Directory]::Exists($path)) {
    $acl = [IO.Directory]::GetAccessControl($path)
  } else {
    $acl = [IO.File]::GetAccessControl($path)
  }
  $sid = [Security.Principal.SecurityIdentifier]
  $out = [Console]::Out
  $out.WriteLine([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)
  $out.WriteLine($acl.GetOwner($sid).Value + ' ' + [int]$acl.AreAccessRulesProtected)
  foreach ($rule in $acl.GetAccessRules($true, $true, $sid)) {
    $out.WriteLine($rule.IdentityReference.Value + ' ' + [int]$rule.AccessControlType + ' ' +
      [int]$rule.FileSystemRights + ' ' + [int]$rule.InheritanceFlags + ' ' +
      [int]$rule.PropagationFlags)
  }
"""

WORKING_SET = r"""
  $process = [Diagnostics.Process]::GetProcessById([int]$env:ZAM_PROBE_PID)
  [Console]::Out.Write($process.WorkingSet64)
"""


class Rule(NamedTuple):
    sid: str
    denied: int
    rights: int
    inheritance: int
    propagation: int


class Access(NamedTuple):
    user: str
    owner: str
    protected: bool
    rules: list[Rule]


def powershell(script: str, **inputs: str) -> str:
    program = Path(os.environ["SYSTEMROOT"], "System32", "WindowsPowerShell", "v1.0",
                   "powershell.exe")
    # A module path inherited from PowerShell 7 breaks Windows PowerShell.
    env = {name: value for name, value in os.environ.items()
           if name.upper() != "PSMODULEPATH" and not name.upper().startswith("ZAM_PROBE_")}
    env.update({"ZAM_PROBE_" + name.upper(): value for name, value in inputs.items()})
    done = subprocess.run(
        [str(program), "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", WRAPPER % script],
        stdin=subprocess.DEVNULL, capture_output=True, env=env, timeout=TIMEOUT)
    if done.returncode != 0:
        reason = done.stderr.decode("ascii", "replace").strip()[:200]
        raise RuntimeError(f"Windows PowerShell probe failed: {reason}")
    return done.stdout.decode("ascii")


def create(path: Path, kind: str, extra: str = "") -> None:
    """Create a private "file" or "directory". Only tests of refusals grant an extra SID access."""
    powershell(CREATE, path=str(path), kind=kind, extra=extra)


def access(path: Path) -> Access:
    user, summary, *rules = powershell(ACCESS, path=str(path)).splitlines()
    owner, protected = summary.split()
    parsed = []
    for rule in rules:
        sid, *numbers = rule.split()
        parsed.append(Rule(sid, *map(int, numbers)))
    return Access(user, owner, protected == "1", parsed)


def working_set(pid: int) -> int:
    """Resident KiB, the closest match to the RSS that ps reports elsewhere."""
    return int(powershell(WORKING_SET, pid=str(pid))) // 1024


@contextmanager
def private_root(prefix: str) -> Iterator[Path]:
    """Yield a new directory for this user, SYSTEM and local Administrators, then remove it."""
    # Resolving also expands the short names that TEMP may contain.
    root = Path(tempfile.gettempdir()).resolve(strict=True) / (prefix + secrets.token_hex(16))
    create(root, "directory")
    try:
        found = access(root)
        expected = {Rule(sid, 0, FULL_CONTROL, INHERITED_BY_ALL, 0)
                    for sid in (found.user, SYSTEM, ADMINISTRATORS)}
        if (found.owner != found.user or not found.protected or set(found.rules) != expected):
            raise RuntimeError("scratch directory is not private")
        yield root
    finally:
        remove(root)


def remove(root: Path) -> None:
    # A virus scanner or a process that just ended can briefly keep a file open.
    for delay in (0.1, 0.5, 2):
        try:
            shutil.rmtree(root)
            return
        except OSError:
            time.sleep(delay)
    shutil.rmtree(root)


class Reader:
    """Own a pipe until it closes, because select only accepts sockets on Windows."""

    def __init__(self, stream: BinaryIO) -> None:
        self.stream = stream
        self.chunks: queue.SimpleQueue[bytes] = queue.SimpleQueue()
        threading.Thread(target=self.drain, daemon=True).start()

    def drain(self) -> None:
        with self.stream:
            try:
                while chunk := os.read(self.stream.fileno(), 65_537):
                    self.chunks.put(chunk)
            finally:
                self.chunks.put(b"")

    def read(self, timeout: float) -> bytes | None:
        """Return the next bytes, nothing at the end, or None after the timeout."""
        try:
            return self.chunks.get(timeout=max(timeout, 0))
        except queue.Empty:
            return None
