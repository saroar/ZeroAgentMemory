"""Verify private file creation on disposable stores, even with umask 000 on Unix.

On Windows, check access lists and that the CLI refuses an extra grant.
"""
import argparse
import json
import os
from pathlib import Path
import stat

from recovery import refused
import windows_probes
from workload import WINDOWS, command, options, require, run, scratch, serve


def private(path: Path) -> bool:
    """Judge a Windows access list without relying on the CLI or on how it was set."""
    found = windows_probes.access(path)
    trusted = {found.user, windows_probes.SYSTEM, windows_probes.ADMINISTRATORS}
    granted = {rule.sid for rule in found.rules}
    # Files created by an elevated process belong to Administrators.
    owners = {found.user} if path.is_dir() else {found.user, windows_probes.ADMINISTRATORS}
    return (found.owner in owners
            and found.user in granted and granted <= trusted
            and not any(rule.denied for rule in found.rules))


def check(path: Path, directory: bool = False) -> None:
    meta = path.lstat()
    correct_kind = stat.S_ISDIR(meta.st_mode) if directory else stat.S_ISREG(meta.st_mode)
    if WINDOWS:
        require(correct_kind and not meta.st_reparse_tag, "wrong type")
        require(private(path), "private access list missing")
    else:
        require(correct_kind and meta.st_uid == os.geteuid(), "wrong type or owner")
        require(stat.S_IMODE(meta.st_mode) == (0o700 if directory else 0o600),
                "private permissions missing")
    if not directory:
        require(meta.st_nlink == 1, "unexpected link")


def exercise(args: argparse.Namespace, root: Path) -> None:
    check(root, directory=True)
    store = root / "store"
    cmd = command(args, store)
    run(cmd, "init")
    check(store, directory=True)
    snapshot = root / "complete.sqlite"
    rollback = root / "previous.sqlite"
    with serve(cmd) as agent:
        agent.call("save", type="testing_result", title="Permissions", content="Synthetic")
        for name in ("memory.lock", "memory.db", "memory.db-wal", "memory.db-shm"):
            check(store / name)
        run(cmd, "backup", str(snapshot))
        check(snapshot)
        for fmt in ("json", "jsonl", "markdown"):
            destination = root / ("output." + fmt)
            run(cmd, "export", str(destination), "--format", fmt)
            check(destination)
    run(cmd, "restore", str(snapshot), "--replace", "--rollback", str(rollback))
    check(rollback)
    check(store, directory=True)
    check(store / "memory.db")
    run(cmd, "verify-backup", str(rollback))
    require(run(cmd, "doctor")["integrity"] == "ok", "integrity check failed")


def refuse_extra_grant(args: argparse.Namespace, root: Path) -> None:
    """Create synthetic pairs that differ only in read access for the local Users group."""
    body = (root / "complete.sqlite").read_bytes()
    for name, extra in (("private", ""), ("shared", windows_probes.USERS)):
        copy = root / (name + ".sqlite")
        windows_probes.create(copy, "file", extra)
        with copy.open("r+b") as file:
            file.write(body)
        folder = root / name
        windows_probes.create(folder, "directory", extra)
        for path, cmd, argv in ((copy, command(args, root / "store"), ["verify-backup", str(copy)]),
                                (folder, command(args, folder), ["init"])):
            require(private(path) != bool(extra), "access list misjudged")
            if extra:
                require(refused(cmd, *argv) == "unsafe_path", "extra grant accepted")
            else:
                run(cmd, *argv)


if __name__ == "__main__":
    settings = options(__doc__).parse_args()
    with scratch("zam-modes-") as temp:
        if WINDOWS:
            exercise(settings, temp)
            refuse_extra_grant(settings, temp)
            evidence = {"extra_grant_refused": True}
        else:
            # This one-shot script changes only its own mask and its children's.
            previous = os.umask(0)
            try:
                exercise(settings, temp)
            finally:
                os.umask(previous)
            evidence = {"umask": "000"}
    print(json.dumps({**evidence, "private_files": True,
                      "network_denied": settings.deny_network}))
