# ADR 001 · A process scoped to one project

Storage decision accepted by the owner on 2026-12-27. The phase gates are in [ROADMAP.md](ROADMAP.md). Statements here describe the design. Check [README.md](README.md) for what has actually passed.

## Decision and trust boundary

Run a local Rust executable for each explicitly granted workspace and project pair. The owner selects a private data directory, a workspace ID, a project ID and a provenance label at launch. Only the local administrator can initialize a database. On open compare the stored workspace and project identity with the launch grant. Reject a mismatch, unknown schema or missing database. Never accept a path, granting identity or scope override in a tool call. Treat any requested project filter as a narrowing check.

An agent able to run arbitrary commands as the owner could relaunch the binary or read the database. Use separate OS identities and filesystem sandboxing for mutually hostile clients. This design isolates MCP callers within a trusted launcher. It cannot confine an unrestricted agent process.

```text
trusted owner  ── init or explicit grant ────────────────┐
agent          ── stdio ── memory-mcp ─┐                │
operator       ─────────── memory-cli ─┴─ scoped store ◀┘
                                           │
                      validate and inspect ├─ memory-core + memory-security
                      rank and filter      ├─ memory-search
                      transactional writes └─ memory-storage ─ SQLite + FTS5
```

The two front ends call the same scoped operations. Put validation in the domain or store so a new caller cannot skip it. Keep the dependency graph acyclic. Keep the storage contract database-independent. It exposes domain operations and errors without connections, SQL, SQLite row IDs, async runtime handles or SQLx types. Add providers only when a second implementation exists. Omit the network server, embeddings, sync, observers and registration from the local application.

| Workspace member | Owns | Excludes |
| --- | --- | --- |
| memory-core | Record types, input limits, revisions, enums, errors | SQL, protocol and provider behavior |
| memory-security | Local secret checks and safe finding categories | Content logging and environment credentials |
| memory-search | Literal query construction, ranking policy, paging | Authority to select a database |
| memory-storage | File checks, grants, migrations, limits and scoped transactions | Client-selected SQL or file paths |
| windows-private | Windows handle checks, NTFS access control and same-volume moves | SQLite, storage paths chosen by clients and network access |
| memory-mcp | Bounded stdio, schemas, mapping to operations, errors | Admin operations and shell tools |
| memory-cli | Explicit initialization, operator commands, local server startup | Background collection and silent agent installation |

## Storage and concurrency

Use rusqlite with bundled SQLite, [write-ahead logging](https://www.sqlite.org/wal.html) (WAL) and FTS5. Each open store has one dedicated OS thread that owns the connection. Send bounded operations through a finite queue with immediate overload rejection. Return results using runtime-independent futures. Open, migration and shutdown must keep blocking work off any async event loop. Tokio belongs in the transport or tests. A future PostgreSQL adapter may use SQLx behind the same contract.

- WAL permits readers during a write. It still serializes writers across every process. Use a short busy timeout and BEGIN IMMEDIATE for mutations. Recheck scope, expiry and expected revision inside the transaction. Report contention separately from revision conflicts. Never retry a write with ambiguous commit status automatically.
- Use only local files on one host. Require SQLite 3.51.3 or newer for the WAL reset fix and verify the actual journal mode. Set synchronous to FULL for durability, keep readers short and monitor checkpoint progress. WAL auto-checkpointing is a trigger, not a hard disk limit. A pinned read transaction can prevent truncation.
- Treat the database, WAL and shared-memory sidecar as private. Never copy a live main file alone. Use the SQLite backup API. A cancelled client may have submitted an operation that later commits. Re-read state before retrying.

### Filesystem boundary

The six application crates forbid unsafe Rust. The private `windows-private` crate isolates calls to the Windows API. The parser for security identifiers and access rules uses safe Rust. Synthetic parser tests run on every host. The Windows tests exercise real file handles and access lists.

On Windows the store creates directories with a protected access list, validates the path from the drive root and checks the identity of open files. The lock remains held through replacement and retirement. A move cannot fall back to copying across volumes. On a failed retirement, rollback never overwrites a new project. If the names cannot be safely restored, the operation reports an uncertain outcome. See [storage permissions](STORAGE.md#ownership-and-contention).

## Record lifecycle

Persist opaque unique IDs, immutable workspace/project, author, type, title, content, tags, bounded importance and confidence, inert source references, UTC times for creation, update, access and optional expiry, a positive revision, visibility and optional links. Access metadata must not change the edit revision. Start with project sharing. Reject unsupported scopes. Later private records require a verified principal on every read path including history, FTS, counts and exports. Workspace and global sharing need explicit grants and separate stores. Global sharing stays off by default.

1. Bound the raw request, validate a closed schema and inspect every persisted field. Reject suspicious input before writing. Return a category and field without any matched text. A rejected change leaves no record, index or history entry.
2. On creation set server-owned provenance and revision one. For update and delete require the caller's expected revision. Serialize writers using a short immediate transaction with a bounded wait, a conditional write and explicit affected-row checks. Preserve earlier versions on update. Roll back record, history and index together on error. A caller must re-read after a conflict.
3. Filter out expired and invisible rows in all ordinary reads and all MCP operations. List and search return bounded summaries, then get retrieves the full untrusted data. Keep search literal, parameterize SQL, and bind limits. Rank by FTS5 BM25 (lower is better), exact match, recency and importance with a deterministic final tie-break. Bound query terms, candidate work and response bytes.
4. Deletion means permanent logical purge. The operator must explicitly select permanent deletion and provide the current revision. Disable MCP deletion by default. Only advertise and accept memory_delete with an owner-supplied launch grant for deletion. Never accept this grant from a request. Delete related revisions and index entries in the same transaction. Expiration controls access and is distinct from purge. Require a current patched SQLite build meeting the WAL floor. Enable and verify both PRAGMA secure_delete and the FTS5 secure-delete option. Fail closed on writes and purge if either check fails. Copies previously exported, backups, SQLite journals, snapshots and physical media can retain bytes.
5. Set trusted_schema off and enable SQLite defensive mode. Verify the expected schema objects and their definitions against the migration version, including triggers and views, before trusting an existing store. Version schema migrations. Validate application identity and supported version before mutating, run migrations transactionally and probe FTS5. For backup use a consistent SQLite snapshot. Use a stable, never-replaced lock file in the private store directory. All CLI and server processes hold a shared interprocess lock for the entire open lifetime. Restore must hold its exclusive counterpart from before destination validation through replacement and verification, with clients stopped. Verify both snapshot and destination against the launch grant, schema, integrity, foreign keys and search-index consistency. Validate a staged replacement. Cleanly recover and close the destination, preserving a rollback copy, and refuse replacement while old journal or WAL sidecars remain. Assign a fresh OS-random generation before each atomic replacement, independent of both source and destination generations. Never derive it by incrementing a snapshot value. Bind write preconditions to that generation as well as record revision so stale handles cannot target restored data.

Protect free space using operator-configured database, record and history budgets across restarts. Reject writes transactionally if a budget is exhausted. Preserve headroom for recovery and permit owner export and purge at the limit. Use an OS quota for total disk including journals, snapshots and backups. Provide an owner-only maintenance command to list expired IDs, expiry times and current revisions without content. Let the operator explicitly purge an expired record under the same project grant with a revision check even at quota. Never expose this exception to MCP. These are local safety settings controlled by the owner.

## Backup and portability boundaries

A full snapshot is an operator artifact for a trusted local source. It includes expired and historical records. Verification uses a copy, checks schema and domain consistency and leaves the input alone. It provides no origin authentication. Publication uses a private staged file and a no-replace hard link. Restore publishes a verified rollback before atomically replacing the closed destination. Schema 3 excludes older writers. Each replacement changes the generation even if the data is identical. Whole-project deletion always requires the exact store token captured during confirmation, including on a newly initialized store.

Portable documents have separate semantics. A JSON or JSONL file contains a versioned count and a single snapshot of live records. Each validated, still-live entry creates a new memory attributed to the receiving grant. No authority travels in the document. An import can hold a write lock longer than a single edit. Validate untrusted data locally and leave space for the log. See [operator procedures](OPERATIONS.md).

## Protocol contract

Target [MCP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28). Follow [version negotiation](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning). Support server/discover and inline tools/list or tools/call with version and client capabilities in params._meta. A client may skip discovery. Reject unsupported revisions with -32022 and supported versions. Exercise [legacy initialization](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle) separately.

Use [stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio), one UTF-8 JSON-RPC frame per line. Reserve stdout for the protocol. Limit bytes before JSON decoding, in-flight work, lock wait and result sizes. Handle cancellation and EOF. Never log the input on parser failure. Use [tool schemas](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) for both input and output. Return data with explicit trust labels. No fetched schema references, sampling or outbound requests.

Phase 1 targets memory_save, memory_get, memory_search, memory_update, memory_delete, memory_list and memory_stats. Phase 2 adds memory_history, memory_handover and memory_conflicts. A handover records completed work, open issues, decisions, file references and suggested steps as inert fields. Conflict candidates must include evidence and leave resolution to the caller. Only advertise usable tools.

## Alternatives and unresolved decisions

- A shared multi-project database reduces the file count but every query and migration becomes part of the authorization boundary. Separate stores simplify audit and independent deletion. Cross-project search will need explicit grants and fan-out.
- An async database pool is useful for a network service. A serialized worker per process is easier to bound for stdio. Other processes still contend for the SQLite writer lock. Measure before adding parallel readers.
- Rollback journaling has simpler file management. We chose WAL to allow reads from other agents during an edit. Include sidecars in permissions, recovery and retention tests.
- Evaluate SQLCipher and OS keychains only after defining key recovery, backups and supported platforms. An unlocked process can expose everything it may read.
- Operators may [extend draft checks](OPERATIONS.md#check-a-draft-before-saving) per process. The store applies the loaded policy on the worker, including to imports. A preview needs no database.
- Evaluate the [initial storage budgets](STORAGE.md#capacity), automatic expiry cleanup, authenticated private scope and trusted packaging before enabling those features.
