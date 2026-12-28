"""Run deterministic, synthetic stdio parser and storage properties without dependencies."""

import argparse
import json
import random
import subprocess

from workload import (TIMEOUT, command, draft, line, options, request, require, result, run,
                      scratch, serve)

MARKER = "fabricatedPrivateText"
LIMIT = 65_536


def damaged(i: int, rng: random.Random) -> bytes:
    """One line with no valid tool invocation, followed later by a liveness probe."""
    raw = line(request(i, "save", {"content": MARKER}))
    choice = i % 8
    if choice == 0:
        return raw[:rng.randrange(1, len(raw) - 1)] + b"\n"
    if choice == 1:
        return raw.replace(b'"content"', b'"\xff"')
    if choice == 2:
        return raw.replace(b'"content"', b'"\x00"')
    if choice == 3:
        return raw[:-1] + b"!" * rng.randint(1, 200) + b"\n"
    if choice == 4:
        return line([MARKER, rng.random(), None, {"number": i}])
    if choice == 5:
        depth = rng.randint(130, 1024)
        return b"[" * depth + b"false" + b"]" * depth + b"\n"
    if choice == 6:
        return b"#" + rng.randbytes(rng.randrange(1, 1025)).replace(b"\n", b".") + b"\n"
    size = rng.choice([LIMIT - 1, LIMIT, LIMIT + 1, 2 * LIMIT])
    return raw.replace(MARKER.encode(), b"a" * (size - len(raw) + len(MARKER)))


def frames(cmd: list[str], rng: random.Random, cases: int) -> None:
    for start in range(0, cases, 32):
        stream = bytearray()
        expected = set()
        for i in range(start, min(start + 32, cases)):
            # Disjoint numeric IDs prevent refusal responses masking lost probes.
            stream.extend(damaged(i, rng))
            expected.add(cases + i)
            stream.extend(line(request(cases + i, "stats", {})))
        trial = subprocess.run([*cmd, "serve"], input=stream, capture_output=True, timeout=TIMEOUT)
        require(not trial.stderr and trial.returncode == 0, f"server failure in batch {start}")
        require(MARKER.encode() not in trial.stdout, "malformed input echoed")
        for reply in trial.stdout.splitlines(keepends=True):
            require(reply.endswith(b"\n") and len(reply) <= LIMIT, "invalid response line")
            value = json.loads(reply)
            if value.get("id") in expected:
                require(result(value)["total"] == 0, "malformed input changed state")
                expected.remove(value["id"])
            else:
                require("error" in value or value.get("result", {}).get("isError"),
                        "unexpected success or repeated probe")
        require(not expected, f"missing liveness probe in batch {start}")


def invalid_records(cmd: list[str], rng: random.Random, cases: int) -> None:
    secret = "ghp_" + "Z7d9" * 9
    with serve(cmd) as client:
        for i in range(cases):
            mutations = [
                {"content": MARKER + "\0"},
                {"tags": ["first", "first"]},
                {"tags": ["control\ntext"]},
                {"title": "é" * rng.randint(129, 250)},
                {"importance": 101 + i},
                {"confidence": -i - 1},
                {"project": "forged"},
                {"agent": "forged"},
                {"content": secret},
                {"sources": ["file", secret]},
                {"type": [MARKER]},
                {"visibility": "global"},
                {"tags": [MARKER] * 17},
                {"content": "文" * rng.randint(5462, 5500)},
            ]
            data = draft(i, rng)
            data.update(mutations[i % len(mutations)])
            answer = client.send("save", data)
            require("error" in answer or answer["result"].get("isError"),
                    f"invalid save succeeded at case {i}")
            require(secret not in str(answer) and MARKER not in str(answer),
                    "rejected material was echoed")
        require(client.call("stats")["total"] == 0, "rejected material persisted")


def round_trip(cmd: list[str], other: list[str], rng: random.Random, count: int) -> None:
    ids = set()
    with serve(cmd) as client, serve(other) as stranger:
        for i in range(count):
            data = draft(i, rng)
            data["tags"] = [f"bucket{i % 3}"]
            data["content"] = "Example " + "".join(
                rng.choices("éλ星🍁\t\n<>!?'\\\"a", k=rng.randrange(1, 100)))
            saved = client.call("save", **data)
            key = saved["id"]
            require(saved["revision"] == 1 and key not in ids, "invalid fresh receipt")
            ids.add(key)
            item = client.call("get", id=key)
            require(item["trust"] == "untrusted_data" and item["content"] == data["content"],
                    "record changed on read")
            refused = stranger.send("get", {"id": key})
            require(refused["result"].get("isError"), "cross-project read succeeded")
            require(data["content"] not in str(refused), "cross-project response leaked content")
        for bucket in range(3):
            offset = 0
            seen = set()
            while offset is not None:
                rows = client.call("search", query="example", limit=rng.randint(1, 7),
                                   filter={"tags": [f"bucket{bucket}"]}, offset=offset)
                for item in rows["items"]:
                    require(item["tags"] == [f"bucket{bucket}"] and "content" not in item,
                            "search leaked a body or missed the tag filter")
                    key = item["id"]
                    require(key in ids and key not in seen, "unknown or repeated ID")
                    seen.add(key)
                next_offset = rows["next_offset"]
                require(next_offset is None or next_offset > offset, "page did not advance")
                offset = next_offset
            require(len(seen) == len(range(bucket, count, 3)), "incomplete pagination")
        require(stranger.call("stats")["total"] == 0, "wrong project count")
    require(run(cmd, "status")["stats"]["total"] == count, "incorrect reopened count")


def main() -> None:
    parser: argparse.ArgumentParser = options(__doc__)
    parser.add_argument("--cases", type=int, default=256)
    args = parser.parse_args()
    if not 16 <= args.cases <= 100_000:
        parser.error("provide between 16 and 100000 cases")
    rng = random.Random(args.seed)
    with scratch("zam-properties-") as base:
        cmd = command(args, base / "scratch")
        other = command(args, base / "isolated", project="other")
        run(cmd, "init")
        run(other, "init")
        frames(cmd, rng, args.cases)
        invalid_records(cmd, rng, args.cases)
        records = min(args.cases, 120)
        round_trip(cmd, other, rng, records)
        print(json.dumps({"seed": args.seed, "frames": args.cases,
                          "rejected_drafts": args.cases, "round_trips": records,
                          "network_denied": args.deny_network}))


if __name__ == "__main__":
    main()
