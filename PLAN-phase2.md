# ZeroAgentMemory · Phase 2 and release gates

## Goal
Deliver a recoverable, portable local memory store for explicitly authorized agents, with evidence for each readiness claim.

## Tasks
- [x] Recovery. Use the SQLite backup API, verified independent snapshots and exclusive offline restore with rollback. Check crash boundaries, busy clients, scope, sidecars and generation.
- [x] Portability. Provide versioned JSON, JSONL and inert Markdown with safe files and bounded, atomic validation on import.
- [x] Clients. Add generation-bound write preconditions, history, explicit structured handovers and evidence-based conflicts. Exercise temporary real client sessions.
- [x] Administration. Add doctor, audit, configuration and explicit scoped deletion with protective checks.
- [x] Review. Use Sonnet and the Codex CLI sequentially, fix findings, rerun checks and document residual risks.
- [x] Release gates. Test failure modes, workloads, offline behavior, dependencies and packaging. Prepare reproducible verification and community files. Keep any unsupported platform, audit and publication gates open.
- [x] Handoff. Record observed results, update the plan, and verify an archive independently.

## Notes
Codex and Opus at xhigh share coding. Codex owns architecture and verification. Each workstream has isolated files. Keep the approved storage stack. Restore is an operator command for a single project, never a tool available to the model. An operation admitted before cancellation can commit. Any write to an existing record after restore needs both the current revision and the fresh generation. Full backups contain private history and expired entries. Portable exports include live records at one snapshot with explicit provenance. Imports create new untrusted records under the launch grant. Use synthetic data for every recovery test. Leave all work uncommitted and unpublished.

## Local verification · 2026-12-27

- Apple Silicon macOS passed 225 workspace tests, rustfmt, Clippy and rustdoc with warnings denied. The storage dependency graph uses the approved rusqlite worker without an async runtime.
- With network access denied to the app, the optimized CLI passed two restore cycles with checked rollback files, guarded writes and project removal. A seeded run exercised 1,024 invalid frames with intervening count requests, 1,024 invalid drafts and 120 Unicode round trips.
- Eight upgrades with four simultaneous openers preserved the previous store. The previous binary refused writes after upgrade and restore. Back up the entire closed directory before first opening an existing store with this build.
- The [client matrix](README.md#client-compatibility) records temporary two-way exchanges. [Local measurements](BENCHMARKS.md) cover interruption tests and loads through one million synthetic records on development snapshots.
- Three sequential review rounds led to fixes including migration races, stale deletion tokens, duplicate keys, incomplete pagination, mixed-case reserved filenames and malformed request handling. The last two fixes were verified by regression tests after the last review.
- The local handoff includes source and an Apple Silicon test build with checksums. Verify the extracted source with the [contributor checks](CONTRIBUTING.md#run-locally) and follow the [operator rehearsal](OPERATIONS.md#rehearse-a-restore-safely) before using any store.

## Remaining public release gates

The [release gates](ROADMAP.md#phase-3--public-release-preparation) stay open for independent security assessment, review of notices and distribution terms, a monitored disclosure channel, hosted CI and scanning, and testing on each target platform. The local binary has an ad hoc linker signature only. Prepare release signing and notarization separately. No public release or remote publication is authorized by this checklist.
