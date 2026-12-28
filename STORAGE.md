# Local store

The local backend uses rusqlite with bundled SQLite, WAL and FTS5. The public [Storage trait](crates/memory-storage/src/lib.rs) uses domain values, typed errors and sendable futures. A caller supplies an executor. The backend has no Tokio requirement in its normal dependencies. A PostgreSQL implementation could live in another crate without changing the domain model.

## Ownership and contention

One worker thread owns each open connection. A bounded channel holds 64 pending operations and rejects overflow. A one-shot reply lets the caller await completion without blocking an executor thread. Another process can open a separate connection to the same project. SQLite serializes writers and gives readers snapshots. The write lock wait is two seconds. Interactive reads, including search, lists, history, conflict candidates and live statistics, have a separate two-second budget per database operation. The worker checks every 1,000 SQLite virtual machine instructions. The check is cooperative. A long FTS5 call can run until control returns to SQLite. An interruption reports `busy`. Narrow the query or filters before retrying. Operator `status`, expired-record enumeration, integrity checks, audit and data transfers can take longer. These recovery operations have no interactive deadline.

| Caller sees | What to do |
| --- | --- |
| Queue full | Back off and reduce outstanding requests. |
| Database busy | Allow the other writer to finish. Re-read before submitting a fresh edit. |
| Revision conflict | Fetch the current record and reconcile the change. |
| Unknown outcome or cancelled client | Inspect committed state before retrying. An admitted write may have finished. |
| Grant or schema mismatch | Check the launch arguments and application version. Never initialize over the existing data. |

Use an absolute, canonical directory under a trusted local parent. Avoid symbolic links, shared folders and network mounts. Keep the parent and all ancestors under trusted control.

**Windows.** Use a fixed local NTFS drive, an absolute drive-letter path and the full directory names. The current user must own the private directory. Only that user, SYSTEM and local Administrators may hold allow entries, including entries inherited by new files. Grant the user full control on the directory and its children. Files owned by Administrators require an elevated process with sufficient access. For inherited deny entries, the adapter checks whether Windows would allow the current account to use a new file. ACLs that cannot be checked, foreign grants, junctions, hard links and extra file streams cause a refusal. Project removal also refuses a directory with named data streams to preserve its contents. A drive or parent that other accounts can replace or redirect is unsuitable. Choose a directory in a private local profile. Keep backups and other inputs in a separate private folder.

**macOS and Linux.** Initialization must be able to open and sync the parent directory and the store directory, including on a retry. Use 0700 for the store and 0600 for its files. Each ancestor must belong to the directory owner or root. Group or world write access requires a sticky directory like a system temporary directory. macOS permits protective deny entries and refuses extra access grants. Linux refuses POSIX access ACLs, including masked grants, and directory default ACLs. If a volume cannot report these permissions the operation fails closed. Use another trusted, local volume.

**All systems.** The database is `memory.db`. Its WAL and shared-memory files can contain private material. The separate `memory.lock` file coordinates opens with exclusive operations. Keep the directory together. Never manually remove the journal or sidecars.

## Capacity

The operator selects the limits at initialization. The defaults are 10,000 records including expired records, 50,000 historical revisions overall and 256 MiB for database pages. The limits are fixed for the life of the store. A version 1 store gains the defaults during upgrade. Every connection reads the persisted limits. A change to a record, its history, the index and the counters commits or rolls back together.

A full store still permits deletion. SQLite has 1,024 extra pages for recovery operations (4 MiB at 4 KiB per page). A purge can leave free pages inside the file for later writes. Database usage includes those pages. The database limit excludes the WAL, shared memory, backups and temporary files. Use operating system quotas to protect the disk and leave space for checkpoints. A long-lived reader can prevent the WAL from shrinking.

## Schema version 3

The [migration code](crates/memory-storage/src/schema.rs) is authoritative. SQLite application ID `0x5A414D31` identifies this format. The user version counts applied migration steps. Version 3 keeps the version 2 layout and raises the minimum compatible writer version. Earlier builds cannot validate post-restore tokens and must refuse newer stores. Opening an existing store may upgrade it. Stop older clients and preserve a complete closed copy first. A restored generation is a fresh random identifier prefixed with `restored-`. For edits carried between Rust sessions, compare `Storage::generation` before submitting a revision to the same open handle. The CLI and MCP perform this comparison. An existing database must match the expected schema and project grant. An upgrade verifies both secure deletion settings inside the write transaction before changing any tables. Treat a mismatch as a stop condition.

| Object | Purpose |
| --- | --- |
| `store_meta` | One row with workspace, project and a per-store generation. Scope is fixed for the whole file. |
| `store_limits` | Version 2 adds persistent budgets and counters initialized from the existing rows. |
| `memories` | Current record per unique public ID. The internal row ID links revisions and full-text entries. Tags and source references are stored as text. |
| `memory_revisions` | Prior values keyed by internal row ID and revision. Stable identity and original author come from the parent. |
| `memories_by_update` | Supports listing in descending edit-time order with a stable ID tie-break. |
| `memories_by_expiry` | Version 2 adds an index for operator maintenance of expired records. |
| `memory_fts` | External-content FTS5 index on title, content and tags using the unicode61 tokenizer. Source references are inert. |

The connection requires SQLite 3.51.3 or later for the [WAL reset fix](https://www.sqlite.org/wal.html). It checks full synchronization and secure deletion, and disables trusted schema, views and triggers. FTS5 has its [own secure-delete option](https://www.sqlite.org/fts5.html#the_secure_delete_configuration_option). These settings cannot erase historical WAL frames, snapshots or external copies. See [retention limits](PRIVACY.md).

## Recovery boundary

Opening or initializing an empty database alongside a surviving WAL is refused before SQLite can discard that file. Stop all clients and preserve the directory intact for recovery.

The `backup` command uses the [SQLite online backup API](https://www.sqlite.org/backup.html) inside a read transaction. Use `verify-backup` to check a private staged copy. A raw copy of the active database alone can omit committed changes. Never overwrite an open store or pair it with another store's sidecar files. See SQLite's [corruption scenarios](https://www.sqlite.org/howtocorrupt.html). The [operator guide](OPERATIONS.md) explains the exclusive restore lock, the rollback file, interruption handling, portable transfers and explicit project removal.
