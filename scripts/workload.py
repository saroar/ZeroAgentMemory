"""Measure the real ZeroAgentMemory CLI and stdio process on disposable stores."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from collections.abc import Iterator
from contextlib import contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import random
import select
import signal
import subprocess
import tempfile
import threading
import time
from typing import Any

import windows_probes

WINDOWS = os.name == "nt"
META = {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientCapabilities": {},
}
TIMEOUT = 15


def require(condition: object, reason: str) -> None:
    if not condition:
        raise RuntimeError(reason)


def options(description: str) -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--seed", type=int, default=20261227)
    parser.add_argument("--deny-network", action="store_true",
                        help="Use sandbox-exec on macOS and fail if unavailable")
    return parser


@contextmanager
def scratch(prefix: str) -> Iterator[Path]:
    """Yield the canonical path of a new private directory, then remove it."""
    if WINDOWS:
        with windows_probes.private_root(prefix) as root:
            yield root
    else:
        with tempfile.TemporaryDirectory(prefix=prefix) as root:
            yield Path(root).resolve()


def command(args: argparse.Namespace, folder: Path, actor: str = "runner",
            project: str = "sample") -> list[str]:
    binary = args.binary.resolve(strict=True)
    prefix = []
    if args.deny_network:
        prefix = ["/usr/bin/sandbox-exec", "-p", "(version 1) (allow default) (deny network*)"]
    return prefix + [str(binary), "--dir", str(folder), "--workspace", "bench",
                     "--project", project, "--agent", actor, "--json"]


def run(cmd: list[str], *argv: str, timeout: int = TIMEOUT) -> dict[str, Any]:
    p = subprocess.run([*cmd, *argv], input=b"", capture_output=True, timeout=timeout)
    require(p.returncode == 0 and not p.stderr, f"CLI failed during {argv[0]}")
    return json.loads(p.stdout)


def request(i: int, name: str, arguments: dict[str, Any]) -> dict[str, Any]:
    params = {"_meta": META, "name": "memory_" + name, "arguments": arguments}
    return {"jsonrpc": "2.0", "id": i, "method": "tools/call", "params": params}


def line(value: object) -> bytes:
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode() + b"\n"


def result(reply: dict[str, Any]) -> dict[str, Any]:
    body = reply["result"]
    require(not body.get("isError"), "unexpected MCP tool error")
    return body["structuredContent"]


class Client:
    def __init__(self, process: subprocess.Popen[bytes]) -> None:
        self.process = process
        self.serial = 0
        self.reader = None
        if WINDOWS:
            # The reader owns stdout from here on, so communicate must not see it.
            self.reader = windows_probes.Reader(process.stdout)
            process.stdout = None

    def receive(self, remaining: float) -> bytes | None:
        """Return the next bytes, nothing at the end, or None after the timeout."""
        if self.reader:
            return self.reader.read(remaining)
        stdout = self.process.stdout
        if remaining > 0 and select.select([stdout], [], [], remaining)[0]:
            return os.read(stdout.fileno(), 65_537)
        return None

    def send(self, name: str, arguments: dict[str, Any]) -> dict[str, Any]:
        self.serial += 1
        data = line(request(self.serial, name, arguments))
        stream = self.process
        stream.stdin.write(data)
        stream.stdin.flush()
        body = bytearray()
        end = time.monotonic() + TIMEOUT
        while not body.endswith(b"\n"):
            chunk = self.receive(end - time.monotonic())
            require(chunk is not None, "MCP reply timed out")
            require(chunk, "unexpected EOF")
            body.extend(chunk)
            require(len(body) <= 65_536, "oversized MCP reply")
        reply = json.loads(body)
        require(reply["id"] == self.serial and reply["jsonrpc"] == "2.0", "wrong reply")
        return reply

    def call(self, name: str, **arguments: Any) -> dict[str, Any]:
        return result(self.send(name, arguments))


@contextmanager
def serve(cmd: list[str]) -> Iterator[Client]:
    with subprocess.Popen([*cmd, "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as process:
        try:
            client = Client(process)
            yield client
            if process.returncode is None:
                process.stdin.close()
                process.stdin = None
                out, err = process.communicate(timeout=TIMEOUT)
                if client.reader:
                    out = client.reader.read(TIMEOUT)
                    require(out is not None, "MCP output did not close")
                require(process.returncode == 0 and not out and not err, "unclean MCP exit")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=TIMEOUT)


def elapsed(start: int) -> float:
    return (time.perf_counter_ns() - start) / 1e6


def distribution(values: list[float]) -> dict[str, float]:
    ordered = sorted(values)
    return {"samples": len(values), **{
        f"p{p}_ms": round(ordered[math.ceil(p * len(values) / 100) - 1], 3)
        for p in (50, 95, 99)
    }}


def draft(number: int, rng: random.Random) -> dict[str, Any]:
    return {
        "type": "testing_result",
        "title": f"Case {number}",
        "content": f"Probe {number} in group{rng.randrange(100)} confirmed.",
        "tags": ["test"],
        "sources": [],
        "importance": rng.randrange(101),
        "confidence": 80,
        "expires_at": None,
    }


def race(args: argparse.Namespace, folder: Path, writer: Client, key: str) -> dict[str, Any]:
    # Both processes have read precisely the revision they attempt to update.
    with serve(command(args, folder, actor="peer")) as peer:
        record = writer.call("get", id=key)
        previous = peer.call("get", id=key)
        require(previous["revision"] == record["revision"], "initial revision mismatch")
        barrier = threading.Barrier(2, timeout=TIMEOUT)

        def edit(pair: tuple[Client, str]) -> tuple[dict[str, Any], float, str]:
            agent, name = pair
            change = draft(1, random.Random(args.seed))
            change["content"] = "Probe 1 signed by " + name
            params = {"id": key, "expected_revision": record["revision"], "draft": change}
            if record.get("generation"):
                params["expected_generation"] = record["generation"]
            barrier.wait()
            start = time.perf_counter_ns()
            reply = agent.send("update", params)["result"]
            return reply, elapsed(start), name

        with ThreadPoolExecutor(2) as pool:
            edits = list(pool.map(edit, [(writer, "runner"), (peer, "peer")]))
        winners = [entry for entry in edits if not entry[0].get("isError")]
        losers = [entry for entry in edits if entry[0].get("isError")]
        require(len(winners) == len(losers) == 1 and "conflict" in json.dumps(losers[0][0]),
                "expected one revision conflict")
        saved = peer.call("get", id=key)
        require(saved["revision"] == record["revision"] + 1 and
                saved["last_editor"] == winners[0][2], "incorrect winner")
        return {"commit_ms": round(winners[0][1], 3), "conflict_ms": round(losers[0][1], 3),
                "revision": saved["revision"]}


def interrupt_import(cmd: list[str], argv: list[str], folder: Path) -> float:
    """Kill this disposable importer only after its transaction has spilled to WAL."""
    wal = folder / "memory.db-wal"
    require(not wal.exists(), "unexpected WAL before import")
    killed = False
    with subprocess.Popen([*cmd, *argv], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as importer:
        try:
            end = time.monotonic() + TIMEOUT
            while importer.poll() is None and time.monotonic() < end:
                try:
                    if wal.stat().st_size >= 256 * 1024:
                        break
                except FileNotFoundError:
                    pass
                time.sleep(0.002)
            else:
                raise RuntimeError("no WAL spill detected, use a larger batch")
        finally:
            if importer.poll() is None:
                importer.kill()
                # On Windows, kill sets this only if the process had already ended.
                killed = importer.returncode is None
            importer.wait(timeout=TIMEOUT)
        # Windows has no signals. Popen.kill ends the process with code 1.
        require(killed and importer.returncode == (1 if WINDOWS else -signal.SIGKILL),
                "importer exited before interruption")
    start = time.perf_counter_ns()
    reopened = run(cmd, "status")
    recovery = elapsed(start)
    require(reopened["stats"]["total"] == 0, "partial batch visible after interruption")
    require(run(cmd, "doctor")["integrity"] == "ok", "integrity failure after interruption")
    return round(recovery, 3)


def bulk_seed(cmd: list[str], folder: Path, size: int, generator: random.Random,
              interrupt: bool) -> dict[str, Any]:
    """Use one real JSONL import for all but the last MCP save."""
    source = folder.parent / "seed.jsonl"
    with source.open("xb") as file:
        if not WINDOWS:  # There the file inherits the private root's access list.
            os.fchmod(file.fileno(), 0o600)
        file.write(line({"format": "ZeroAgentMemory", "version": 1, "workspace": "bench",
                         "project": "sample", "records": size - 1}))
        for i in range(2, size + 1):
            file.write(line({**draft(i, generator), "id": f"seed{i:07}", "revision": 1,
                             "author": "sample", "last_editor": "sample", "visibility": "project",
                             "created_at": 1, "updated_at": 1, "accessed_at": 1}))
    info = {"records": size - 1, "bytes": source.stat().st_size}
    argv = ["import", str(source), "--format", "jsonl", "--confirm"]
    if interrupt:
        info["interrupted_to_status_ms"] = interrupt_import(cmd, argv, folder)
    start = time.perf_counter_ns()
    receipt = run(cmd, *argv, timeout=600)
    info["import_ms"] = round(elapsed(start), 3)
    require(receipt["records"] == size - 1, "incorrect import count")
    return info


def measure(args: argparse.Namespace, folder: Path, size: int) -> dict[str, Any]:
    cmd = command(args, folder)
    run(cmd, "init", "--max-records", str(size), "--max-db-bytes", str(1 << 31))
    generator = random.Random(args.seed)
    # Generate Case 1 first to keep subsequent queries identical across both modes.
    first = draft(1, generator)
    bulk = bulk_seed(cmd, folder, size, generator, args.interrupt_import) if args.bulk else None
    inserts = []
    searches = {"exact": [], "common": []}
    with serve(cmd) as client:
        for i in range(1, 2 if args.bulk else size + 1):
            item = first if i == 1 else draft(i, generator)
            start = time.perf_counter_ns()
            saved = client.call("save", **item)
            inserts.append(elapsed(start))
            require(saved["revision"] == 1, "incorrect insert")
            if i == 1:
                key = saved["id"]
        require(client.call("stats")["total"] == size, "incorrect record count")
        for _ in range(args.samples):
            for label, query in [("exact", f"Case {generator.randint(1, size)}"),
                                 ("common", "probe")]:
                start = time.perf_counter_ns()
                matches = client.call("search", query=query, limit=10)["items"]
                searches[label].append(elapsed(start))
                if label == "exact":
                    require(matches and matches[0]["title"] == query, "wrong exact result")
                else:
                    require(len(matches) == min(size, 10), "wrong common result count")
        edits = race(args, folder, client, key)
        # Simulate loss of the server after an acknowledged edit.
        require((folder / "memory.db-wal").stat().st_size > 0, "missing live WAL")
        client.process.kill()
        client.process.wait(timeout=TIMEOUT)
    start = time.perf_counter_ns()
    reopened = run(cmd, "inspect", key)
    recovery = elapsed(start)
    require(reopened["revision"] == edits["revision"], "lost acknowledged edit")
    starts = []
    for _ in range(args.samples):
        start = time.perf_counter_ns()
        with serve(cmd) as client:
            total = client.call("stats")["total"]
            starts.append(elapsed(start))
            require(total == size, "incorrect reopened count")
    with serve(cmd) as client:
        client.call("stats")
        time.sleep(0.25)
        if WINDOWS:
            rss = windows_probes.working_set(client.process.pid)
        else:
            rss = subprocess.check_output(
                ["ps", "-o", "rss=", "-p", str(client.process.pid)], timeout=TIMEOUT)
    return {
        "records": size,
        "bulk": bulk,
        "insert": distribution(inserts),
        "exact": distribution(searches["exact"]),
        "common": distribution(searches["common"]),
        "start_to_stats": distribution(starts),
        "idle_rss_kib": int(rss),
        "main_db_bytes": (folder / "memory.db").stat().st_size,
        "closed_files_bytes": sum(file.stat().st_size for file in folder.iterdir()),
        "race": edits, "reopen_to_inspect_ms": round(recovery, 3),
    }


def main() -> None:
    parser = options(__doc__)
    parser.add_argument("--sizes", type=int, nargs="+", default=[1000, 10000])
    parser.add_argument("--samples", type=int, default=20)
    parser.add_argument("--bulk", action="store_true",
                        help="Use one JSONL import and time one final MCP save")
    parser.add_argument("--interrupt-import", action="store_true",
                        help="Kill a bulk import during a WAL spill and check recovery first")
    args = parser.parse_args()
    if args.interrupt_import and not args.bulk:
        parser.error("--interrupt-import requires --bulk")
    if args.bulk and min(args.sizes) < 2:
        parser.error("--bulk requires at least two records")
    if args.samples < 1 or not all(1 <= n <= 1_000_000 for n in args.sizes):
        parser.error("provide positive samples and 1 to 1000000 records per store")
    digest = hashlib.sha256(args.binary.read_bytes()).hexdigest()
    for size in args.sizes:
        with scratch("zam-bench-") as root:
            data = measure(args, root / "scratch", size)
            print(json.dumps({"seed": args.seed, "binary_sha256": digest,
                              "os": platform.system(), "arch": platform.machine(),
                              "network_denied": args.deny_network, **data}), flush=True)


if __name__ == "__main__":
    main()
