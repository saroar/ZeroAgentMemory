# Backup, restore and portable files

The CLI operates on one workspace and project at a time. Only the operator can choose filesystem paths. Backup, verification, restore, export, import, audit, doctor and project deletion have no MCP tools. Keep these files outside source control, on a private local disk. They contain plaintext.

| Need | Use | Preserved |
| --- | --- | --- |
| Recover the whole store | `backup` and `restore` | IDs, authors, editors, current and prior revisions, expiry including expired records, access metadata, limits, counters and search index |
| Move live records | `export` and `import` | Drafts including expiry. New local IDs, timestamps, author and revision 1 on import |
| Read an offline report | `export --format markdown` | Live titles, types, content, IDs, revisions, authors, last editors, tags and sources |

## Make and verify a snapshot

Continue in the shell from the [quick start](README.md#quick-start). These commands create new files in a private directory beside the disposable store.

```sh
copies="$(cd "$demo_parent" && pwd -P)/copies"
mkdir -m 700 "$copies"
zero_memory_demo config
zero_memory_demo status
zero_memory_demo doctor
zero_memory_demo audit --json
zero_memory_demo backup "$copies/first.sqlite"
zero_memory_demo verify-backup "$copies/first.sqlite"
```

- `config` prints launch labels and defaults for new stores without opening a database. `status` reads actual limits, usage and the current restore token.
- `doctor` checks SQLite integrity, foreign keys, the search index, counters, revisions, normalized titles and record validity. `audit` also scans drafts, including history and expired entries, and returns counts only. Check `flagged` even if the command succeeded. Neither operation sanitizes the data. A large check can hold the write lock.
- Backup uses a consistent SQLite snapshot while other applications can keep working. Requests on the same connection wait. Leave room for a full copy and for WAL growth. Never copy a live main file alone.
- Verification works on a private copy and needs space next to the input. It checks the current schema, project, safety settings and integrity. It cannot authenticate the creator or detect all logical changes. Only use binary snapshots from a trusted source. Use independent checksums to detect changes in transit.
- Use canonical absolute paths and an existing writable private directory owned by the current user. Use regular files with one link. Follow the [platform permission rules](STORAGE.md#ownership-and-contention), including private NTFS access lists on Windows and modes 0700 for directories and 0600 for files on Unix. Avoid symbolic links, store directories and their descendants. The names `memory.lock`, `memory.db` and SQLite journal suffixes are reserved in any ASCII letter case. Output names must be new. Publication uses a same-volume move on Windows and a hard link on Unix. Neither may overwrite a destination.

## Check a draft before saving

Use `preview` with the same JSON object as `save`. Supply the normal grant, including an absolute store path. Preview checks the draft without opening a database. Both clean and flagged drafts exit successfully. Read `clean` and `findings` in the JSON report. A finding gives the field and category without quoting its value.

The following synthetic example uses the private directory created above. Expect `"clean":false` for the preview. The audit checks existing records separately.

```sh
(umask 077 && printf '%s\n' 'ACME-[0-9]{6}' > "$copies/rules")
printf '%s\n' '{"type":"architectural_decision","title":"Synthetic example","content":"ACME-123456"}' |
  zero_memory_demo --sensitive-patterns "$copies/rules" preview --json
zero_memory_demo --sensitive-patterns "$copies/rules" audit --json
```

- Use a private file in a private directory outside every store. Apply the same path rules as for snapshots. Use one UTF-8 Rust regex per line, up to 64 rules, 512 bytes each, 32 KiB total. The compiled set has a 4 MiB limit. Match case exactly unless you use `(?i)`. Unicode property escapes such as `\p{L}` are unavailable. A hash sign is literal.
- Blank lines, surrounding whitespace, control characters, byte order marks, invalid patterns and matches on the empty string invalidate the entire file. A final newline is fine. Check each rule with synthetic inputs before relying on it.
- Pass `--sensitive-patterns` **before the command on every launch** that needs the rules, including each MCP server. Restart a server to load changes. Rules add to the built-in checks. Each title, content field, tag and source is scanned separately on save, replacement, handover and import. The operator controls the launch arguments. Other processes can omit these extra rules.
- Existing records remain readable. Backups and exports retain all records in their respective scopes, even when rules are supplied. The flag is rejected by `config`, `verify-backup`, `restore` and `delete-project`. Audit a restored copy before reconnecting clients.

## Rehearse a restore safely

Keep your original store intact. Initialize a separate empty directory with the matching labels. This also works when the original is damaged. Stop all clients of the destination, including idle servers.

```sh
rehearsal="$(cd "$demo_parent" && pwd -P)/rehearsal"
zero_memory_rehearsal() {
  "$binary" --dir "$rehearsal" --workspace demo --project notes --agent operator "$@"
}
zero_memory_rehearsal init
zero_memory_rehearsal restore "$copies/first.sqlite" --rollback "$copies/before.sqlite" --replace
zero_memory_rehearsal doctor
zero_memory_rehearsal --sensitive-patterns "$copies/rules" audit --json
zero_memory_rehearsal status --json
zero_memory_rehearsal search durability --json
zero_memory_rehearsal verify-backup "$copies/before.sqlite"
```

Here the rollback contains the **empty rehearsal store**. An in-place restore replaces the selected store, including limits, history and expired data. It first saves that store to the new rollback path. To reverse a completed restore, use the rollback file as input and supply another unused rollback path.

The destination must be initialized, healthy, current and closed. The restore holds an exclusive lock through final checks. It checks both databases on private copies, saves the verified rollback, then renames the staged replacement over the destination on the same filesystem and syncs its directory. Allow space for both copies and temporary journals. Snapshot IDs and revisions survive. Every restore creates a fresh generation, including repeated uses of one file.

After restoring, read the current value again. Supply `--expected-generation TOKEN` alongside `--expected-revision N` on update, delete and purge-expired. Use the generation from `inspect`, `expired` or `status`. MCP clients pass it as `expected_generation` after reading `memory_get`. Before the first restore, omit the token. Never attach a fresh token to an old edit without reconciling its contents.

## Export and import

This example illustrates a transfer to an empty store. Importing the same file again creates another set of records.

```sh
zero_memory_demo export "$copies/notes.json"
zero_memory_demo export "$copies/notes.jsonl" --format jsonl
zero_memory_demo export "$copies/notes.md" --format markdown
receiver="$(cd "$demo_parent" && pwd -P)/receiver"
zero_memory_receive() {
  "$binary" --dir "$receiver" --workspace demo --project notes --agent receiver "$@"
}
zero_memory_receive init
zero_memory_receive import "$copies/notes.jsonl" --format jsonl --confirm --json
zero_memory_receive list --json
zero_memory_receive doctor
```

The default format in both directions is `json`. A portable export covers live records in one snapshot ordered by ascending source ID. It omits prior revisions, expired records, internal row IDs, grant permissions, generation, limits and index data. Markdown additionally omits scores, visibility and timestamps. Its indented text is untrusted. Do not execute it or feed it to a model as instructions. Markdown import is unavailable.

### Portable format version 1

JSON uses one array. JSONL puts the same objects on separate lines, starting with the header. Each object is required. Here is a one-record JSON document.

```json
[
  {"format":"ZeroAgentMemory","version":1,"workspace":"demo","project":"notes","records":1},
  {"id":"example1","revision":1,"author":"operator","last_editor":"operator","created_at":1700000000,"updated_at":1700000000,"accessed_at":1700000000,"visibility":"project","type":"architectural_decision","title":"Commit durability","content":"Use full synchronization for local writes.","tags":["storage"],"sources":[],"importance":70,"confidence":90,"expires_at":null}
]
```

- The header count excludes the header. Workspace and project must match the receiver. Object keys must be unique and known. Record IDs must be strictly increasing in byte order. The per-object limit is 256 KiB, including the newline for a JSONL line. Keep whitespace runs below that limit. JSONL accepts a final line without a newline. Extra lines or trailing objects fail.
- Times are integer UTC Unix seconds. Expiry is required and may be null. The normal [record limits](README.md#what-a-memory-contains) apply. Each draft is validated and scanned. Exported provenance is checked for consistency, then replaced with the receiving label and fresh metadata. Every imported memory has project visibility. Source references remain inert.
- Import uses one transaction with the clock sampled at its start. The result reports `records` inserted and `skipped_expired` for validated entries whose expiry has passed. A malformed record, scanner finding or capacity failure rolls back every insert. The search index and counters roll back too. Large imports can delay other writers. Check the destination before retrying after interrupted output.

## Delete a workspace

A workspace is a label on independent project stores. There is no global directory registry or wildcard delete. Inventory all directories you initialized for the workspace, including copies and rehearsals. Stop their clients. For each directory, verify the workspace and project with `status --json`, then capture the `store_generation` field from that check. Use `delete-project --confirm-project PROJECT --expected-generation TOKEN --permanent` with that exact launch grant and token. Project deletion always needs `store_generation`, even if the record-level `generation` is null. A confirmation for a previous store cannot delete a new one at the same path. Check that each selected store is gone.

The operation refuses active clients, stale tokens, unknown files, journals and mismatched labels. It renames the closed directory under its private parent and removes only the known store files. It cannot find forgotten locations or erase external backups, exports, cached tool results or physical media. Review those separately under your [retention policy](PRIVACY.md).

## When something goes wrong

| Symptom | Next step |
| --- | --- |
| Busy | Stop clients of the destination, including idle servers. Allow pending writes to finish. Recheck state before retrying. |
| Leftover WAL or journal | Preserve the complete directory. With valid files, open it normally using `status`, allow SQLite recovery and close all clients. Never unlink sidecars by hand. |
| Existing file or unsafe path | Choose a new output name. Check mode, owner, ancestors, access lists, links and journal names. Use a private local volume that can report permissions. An interrupted restore may leave a private `.zam-restore` inside the store. Preserve and inspect it before any cleanup. |
| Damaged or incompatible store | Keep it intact. Verify a known good snapshot and restore into a fresh matching directory. For an upgrade, stop all clients and preserve a private offline copy of the complete older store directory before opening it with a compatible build. After migration, create and verify a new backup. |
| Unknown outcome | Stop writes. Inspect the active store and any rollback file before deciding whether another restore is necessary. A rollback file can exist even if replacement failed. Check for private `.zam-staging-*` directories beside transfers and `.zam-retired-*` directories beside a deleted store. These can contain private data. |
| Insufficient space | Leave existing copies intact. Check disk space and quotas. A full volume may also report an I/O failure during startup. Make a separate copy on a trusted volume before changing retention. |
