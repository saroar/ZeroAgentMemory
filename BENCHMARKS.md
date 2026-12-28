# Local measurements

## Phase 3 development measurements

These are observations of a pre-release build before the final review fixes. The executable SHA-256 was `ab694b2f996b6f3de8592285cf395f99e669ed3f4bfb0317d557b42b81cba53b`. The measured run used Apple Silicon macOS, the release profile, seed 20261227 and network denial for the CLI. Concurrent builds and tests affected the measurements. The table shows median and 95th percentile latency in milliseconds. Each search and launch group had 20 samples. The last two rows used bulk import followed by one measured save, so only a single save time is shown.

| Records | Save | Exact title | Common word | Launch to stats | Idle KiB | Closed bytes |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | 5.999 / 13.895 | 0.327 / 0.438 | 1.010 / 1.147 | 16.770 / 23.408 | 8,208 | 417,792 |
| 10,000 | 6.243 / 20.589 | 0.794 / 2.938 | 9.163 / 24.060 | 31.859 / 66.209 | 10,448 | 3,624,960 |
| 100,000 | 53.949 | 2.385 / 2.880 | 69.926 / 73.785 | 46.710 / 55.831 | 13,536 | 32,141,312 |
| 1,000,000 | 44.766 | 19.778 / 20.265 | 708.290 / 778.452 | 280.233 / 295.895 | 41,792 | 328,777,728 |

Each synchronized two-writer race produced one winning revision 2. The 100k trial also interrupted an import. Status was available after 25.541 ms, with the original count. The million-record trial completed without the interruption probe.

## Phase 2 results

One run per dataset on 2026-12-27. The tested Phase 2 executable was a development snapshot. The figures describe this machine under concurrent development load. Other builds and workload runs overlapped. Re-run an isolated trial before drawing speed comparisons or planning capacity.

Times are in milliseconds. Each pair is the observed median and 95th percentile using nearest ranks. The 1k and 10k rows time every sequential MCP save. The 100k and 1M trials each used one bulk JSONL import followed by a single MCP save. The 1M trial used a later optimized development build. Timings across builds are independent observations.

| Records | Save | Exact title | Common word | Launch to stats |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 11.535 / 23.188 | 0.280 / 0.407 | 0.940 / 1.154 | 18.578 / 24.017 |
| 10,000 | 11.831 / 23.700 | 0.762 / 0.974 | 8.120 / 9.540 | 40.630 / 66.008 |
| 100,000 | 61.932 (one) | 2.526 / 3.150 | 76.416 / 87.669 | 66.826 / 92.392 |
| 1,000,000 | 54.423 (one) | 20.600 / 24.187 | 789.257 / 960.842 | 318.882 / 469.897 |

One two-writer race per store gave one committed edit, one conflict and the expected editor at revision 2. Killing the server with a nonempty WAL after the acknowledged edit preserved revision 2 in every case.

| Records | Idle RSS (KiB) | Closed store (bytes) | Winning edit (ms) | Conflict (ms) | Reopen to inspect (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | 8,160 | 417,792 | 7.050 | 12.982 | 41.550 |
| 10,000 | 10,352 | 3,629,056 | 6.668 | 7.397 | 93.906 |
| 100,000 | 13,616 | 32,137,216 | 21.437 | 25.105 | 59.346 |
| 1,000,000 | 40,272 | 329,007,104 | 15.956 | 25.190 | 30.974 |

### Interrupted import

The 100k trial killed a disposable importer after its write-ahead log reached at least 256 KiB. Reopening through `status` took 32.639 ms. The record count was zero and `doctor` passed. A retry of the same 31,358,851-byte JSONL file imported all 99,999 records in 33,274.430 ms. In a second trial at 1M, recovery took 21.328 ms. No partial records were visible and the integrity check passed. The 315,588,742-byte JSONL file then imported 999,999 records in 59,691.712 ms. Disk failure and power loss remain untested.

## Reproduce

Use the [contributor setup](CONTRIBUTING.md#run-locally) and run from the repository root on a local disk. The Python scripts use the standard library, create private temporary stores and remove them on exit. Only child processes that the workload started are interrupted. The macOS commands deny network access to the CLI and its server via `sandbox-exec`. On other Unix hosts omit `--deny-network` and use a local network restriction to make an equivalent offline claim. Denial alone does not detect attempted connections.

```sh
root="$(pwd -P)"
"$root/scripts/release.sh"
target="$(rustc -vV | sed -n 's/^host: //p')"
binary="${CARGO_TARGET_DIR:-$root/target}/$target/release/zeroagentmemory"
python3 -B "$root/scripts/properties.py" --binary "$binary" --seed 20261227 --cases 512 --deny-network
python3 -B "$root/scripts/workload.py" --binary "$binary" --seed 20261227 --sizes 1000 10000 --samples 20 --deny-network
python3 -B "$root/scripts/workload.py" --binary "$binary" --seed 20261227 --sizes 100000 1000000 --samples 20 --bulk --interrupt-import --deny-network
```

The workload prints a JSON object per completed size with executable SHA-256, sample counts and p50/p95/p99. Allow space for a source file, database and live WAL. The million-record trial needs a higher record quota than the default. The script sets this explicitly. Small batches can commit before a WAL spill is visible. The interruption check fails if it misses the intended window.

## Measurement details

- Apple M1 Pro, 10 logical CPUs, 16 GiB RAM, internal APFS SSD, arm64, macOS 27.2 (26B123), Python 3.14.5 and Rust 1.101.0. The CLI used the workspace release profile, locked dependencies and bundled SQLite.
- The generator creates short numbered test results with one tag, seeded group and importance, fixed confidence and no expiration. Each store has a record quota equal to its workload size and a 2 GiB main database allowance. Store IDs, timestamps, scheduling and race winners vary.
- Save and search span Python request encoding, stdio transport, server processing and response decoding on a running MCP process. Each query type uses 20 calls with a ten-result limit. The script checks the exact title ranks first for a sampled `Case N` and checks the result count for `probe`, a term present in all records.
- Launch measures 20 new processes through the first successful MCP count, including network restriction setup. Filesystem caches stay warm. Idle RSS is a single `ps` sample 250 ms after a count in a fresh process. Closed file size sums logical store file lengths after shutdown, excluding the portable input and peak journal space.
- Two independently launched servers read the same record, then send updates from synchronized threads. The recovery timer starts after the remaining server has been killed and covers a fresh CLI `inspect` through exit. Bulk timing covers one import process from launch to exit, excluding input generation.

## Randomized checks

The Phase 2 release build passed 512 malformed or invalid request probes interleaved with 512 valid count requests, rejected 512 invalid drafts and round-tripped 120 valid Unicode records with the same network restriction. The checks include invalid UTF-8, nested and oversized lines, credential-like synthetic values, response redaction, tag pagination, project isolation and counts after reopening. This is a fixed-seed regression run. A separate development snapshot also ran 48,000 coverage-guided libFuzzer executions on this host. The parser ran 30,000, SQLite search and filters ran 10,000, and portable imports ran 8,000 including row-count and periodic integrity checks. No crash, timeout or failing assertion was observed. This short run used coverage instrumentation without AddressSanitizer. An independent security assessment remains open.

A separate interruption test stopped disposable CLI subprocesses 60 times during restore and export on development build `e1fa208c40956cb296087f56a9b26d26314afd9f4508e605183bd54898d0dfbb`. All 26 published rollback files verified. Two rollback restores recovered all 122 records. JSON, JSONL and Markdown matched uninterrupted controls on retry. The tests did not simulate sudden power loss or hardware faults.

## Earlier measurements

The pre-change CLI ran the same ordinary MCP workload. The debug binary was copied from the existing local build. Its exact build flags were not recorded. The optimized binary used the release settings above. An additional earlier 100k trial using only individual saves was stopped during loading to limit disk activity and has no result.

| Build | Records | Save | Exact title | Common word | Launch to stats |
| --- | ---: | ---: | ---: | ---: | ---: |
| Debug | 1,000 | 6.083 / 10.682 | 1.127 / 1.249 | 4.003 / 4.311 | 19.441 / 22.022 |
| Debug | 10,000 | 12.112 / 22.340 | 1.911 / 2.182 | 26.302 / 32.061 | 27.223 / 43.153 |
| Release | 1,000 | 10.357 / 16.645 | 0.524 / 3.533 | 1.407 / 5.065 | 20.312 / 24.607 |
| Release | 10,000 | 11.500 / 20.930 | 0.718 / 1.338 | 7.817 / 11.010 | 20.143 / 29.092 |

### Executable SHA-256

| Snapshot | Digest |
| --- | --- |
| Phase 2, 1M release snapshot | `718461f05e1b5f7554f09bdfa335317352247c9603272ea86282e3dbc7f26621` |
| Phase 2, 1k through 100k release snapshot | `28f169a370b52f47dd047dcb8bf848e4a5c2ba4ffae951b42e0275d32b803a94` |
| Earlier, debug | `ab8a688c5f56d76dcca0bf4d307ad9e4e713258a79b58673fc1d4f554af05efc` |
| Earlier, release | `3dd36c4c7978eccf71559d41856c90bfafdcd5cce98837bf342c2b44b183f1c5` |
