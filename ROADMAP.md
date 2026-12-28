# Release gates

Start with the smallest local workflow. A gate passes only with recorded evidence. Keep real conversations, credentials and customer records out of fixtures. The product remains free under Apache-2.0 with no account, mandatory service or paid integration.

## Phase 0 · Research and design

- Inspect the repository, toolchains and review workflow. Record what can actually run.
- Verify the MCP revision, SDK, SQLite options, licenses and maintenance. Identify where protocol or SDK behavior needs a runtime probe.
- Review [architecture](ARCHITECTURE.md), [threat model](THREAT_MODEL.md), [dependencies](DEPENDENCIES.md) and the acceptance tests below. Agree on the initial storage boundary before adding dependencies.

## Phase 1 · Local MVP

| Increment | Acceptance test |
| --- | --- |
| Domain and policy | Reject invalid IDs, unknown fields, oversized values and sensitive inputs without disclosing the value. Accept ordinary text. Exercise boundary lengths, Unicode, tags, references and all memory types. |
| Store and migration | Initialize a private project explicitly. Reopen without data loss. Confirm actual FTS5 support. Reject unsafe paths, mismatched grants, corrupt data and unknown future schema without mutation. |
| CRUD and revisions | Save, inspect, edit with expected revision, list and purge. Race independent connections. Exactly one edit wins. Force a rollback and verify current row, previous revision and index agree. |
| Search | Check exact matches, BM25, recency, importance, tag, type, project and date filters, expiration, safe literal queries, stable ties and page limits on synthetic records. |
| CLI and stdio | Run init, status, save, inspect, list, search and delete from a clean directory. Exercise discover, tools/list and tools/call, legacy initialization, invalid versions, oversized lines, stdout purity, errors, cancellation and EOF via pipes. |
| Isolation | Launch two projects under distinct grants. Replay an ID across each implemented tool, including stats. Reject visibility escalation. Deny MCP deletion without a launch grant. Force each secure-delete setting to fail verification independently. Reject writes and purge, leaving current records, history and index unchanged. Fill a small quota, expire records, reopen, verify owner-only metadata and purge with the correct revision, then save again. Confirm stored instructions and source paths remain inert. Test offline with no outbound connections. |

Require rustfmt, workspace Clippy with warnings denied, workspace tests, vulnerability scanning, license review and independent review. Document gaps before advancing.

## Phase 2 · Portability and interoperability

1. Test temporary, explicitly approved client configurations. Save a synthetic architectural decision from one client, find and update it from the other, then have the first verify history and see a stale-revision conflict. Repeat in reverse. Record host, commands, actual versions and limitations.
2. Exercise structured handovers and evidence-based conflict suggestions. Confirm neither can change authority or silently overwrite records.
3. Round-trip a versioned JSON and JSONL export, provide readable Markdown, document schema and import validation. Explicitly document fields omitted from each format. Treat imported data as untrusted. Never accept imports as elevated instructions or trusted provenance.
4. Verify consistent SQLite backup under concurrent writes and fail-safe offline restore. Reject corrupt and wrong-scope snapshots, mismatched destinations, stale journal sidecars and pre-restore write handles. An idle server must block restore. Restore must block new opens. Restore the same snapshot twice and reject handles from both previous generations. Test expiry, permanent purge and explicit complete workspace deletion. Provide local doctor, audit and configuration help.

## Phase 3 · Public release preparation

- Run property and fuzz tests for parsers and filters, crash recovery, offline traffic checks and an independent security audit. Review every direct, transitive and native dependency. Document remaining risks.
- Benchmark startup, idle memory, write and search latency, concurrency, file size and recovery with 1k, 10k, 100k and, where practical, 1M generated rows. Record hardware, versions, build flags, generator seed, repetitions and latency distributions. Publish only measured results.
- Test macOS arm64 and supported x86_64, Linux arm64 and x86_64, Windows x86_64 and constrained ARM hardware where available. Validate restrictive permissions and offline operation per platform.
- Prepare least-privilege pinned CI, dependency monitoring, CodeQL where applicable, secret scanning, SBOM, checksums, signed artifacts where possible and reproducible install instructions. Resolve the disclosure contact and third-party notices before distribution.
- Require explicit owner approval for publication. Consider GitHub Releases and crates.io first, Homebrew after packaging is verified. Distribute only targets that passed their own permission and offline tests. Release 0.1.0 only after the two-client exchange, offline operation, concurrency, data control and security gates pass.

## Phase 4 · Community

Maintain a changelog, contributor and conduct guidelines, governance process, security and privacy documentation, templates and starter issues. Invite independent scrutiny. Evaluate optional local embeddings, relationship graphs, encrypted storage, extra clients and network deployments separately. These features cannot become prerequisites for the local workflow.
