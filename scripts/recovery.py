"""Rehearse backup, recovery and two-client stale writes on disposable data."""
import hashlib
import json
from pathlib import Path
import random
import subprocess

from workload import TIMEOUT, command, draft, options, require, run, scratch, serve


def refused(cmd: list[str], *argv: str) -> str:
    process = subprocess.run([*cmd, *argv], input=b"", capture_output=True, timeout=TIMEOUT)
    require(process.returncode != 0 and not process.stdout, "operation was not refused")
    return json.loads(process.stderr)["code"]


def rehearse(args, root: Path) -> None:
    store = root / "store"
    cmd = command(args, store)
    peer = command(args, store, actor="reader")
    source = str(root / "source.sqlite")
    rollback = str(root / "rollback.sqlite")
    initial = run(cmd, "init")
    first = draft(1, random.Random(args.seed))
    changed = {**first, "content": "Rehearsal complete"}
    with serve(cmd) as a, serve(peer) as b:
        key = a.call("save", **first)["id"]
        require(b.call("get", id=key)["author"] == "runner", "wrong original author")
        run(cmd, "backup", source)
        run(cmd, "verify-backup", source)
        digest = hashlib.sha256(Path(source).read_bytes()).digest()
        restore = ["restore", source, "--replace", "--rollback"]
        require(refused(cmd, *restore, rollback) == "busy", "restore with active clients")
        require(not Path(rollback).exists(), "unexpected rollback")
        b.call("update", id=key, expected_revision=1, draft=changed)
        old = a.call("history", id=key, full=True)["items"]
        require(len(old) == 1 and old[0]["content"] == first["content"], "lost history")
        a.call("handover", title="Rehearsal", completed_work=["Backup verified"],
               unresolved_issues=[], decisions=[], files=[], next_steps=["Check a restore"],
               intended_recipient="reader")
        require(b.call("stats")["total"] == 2, "handover missing")
    generations = [None]
    for cycle in range(2):
        destination = rollback if cycle == 0 else str(root / "again.sqlite")
        run(cmd, *restore, destination)
        run(cmd, "verify-backup", destination)
        require(hashlib.sha256(Path(source).read_bytes()).digest() == digest, "source changed")
        with serve(peer) as client:
            saved = client.call("get", id=key)
            token = saved["generation"]
            require(token and token not in generations, "generation reused")
            require(saved["revision"] == 1 and saved["content"] == first["content"],
                    "incorrect restored record")
            for stale in generations:
                params = {"id": key, "expected_revision": 1, "draft": changed}
                if stale:
                    params["expected_generation"] = stale
                result = client.send("update", params)["result"]
                require(result.get("isError") and "stale_generation" in json.dumps(result),
                        "stale update did not return stale_generation")
            receipt = client.call("update", id=key, expected_revision=1,
                                  expected_generation=token, draft=changed)
            require(receipt["revision"] == 2, "new generation not usable")
            generations.append(token)
        run(cmd, "doctor")
    other = command(args, root / "other")
    run(other, "init")
    run(other, "restore", rollback, "--replace", "--rollback", str(root / "empty.sqlite"))
    require(run(other, "inspect", key)["last_editor"] == "reader", "lost rollback edit")
    require(run(other, "status")["stats"]["total"] == 2, "lost handover in rollback")
    delete = ["delete-project", "--confirm-project", "sample", "--permanent", "--expected-generation"]
    require(refused(cmd, *delete, initial["store_generation"]) == "store_changed",
            "old project confirmation accepted")
    run(cmd, *delete, generations[-1])
    require(not store.exists() and Path(source).is_file(), "wrong deletion scope")
    run(other, "doctor")


if __name__ == "__main__":
    settings = options(__doc__).parse_args()
    with scratch("zam-rehearsal-") as temp:
        rehearse(settings, temp)
    print(json.dumps({"restore_cycles": 2, "rollback_verified": True,
                      "network_denied": settings.deny_network}))
