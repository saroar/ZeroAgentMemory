# Command-line reference

[Quick start](README.md#quick-start) · [Connect an AI client](MCP.md) · [Back up or restore](OPERATIONS.md) · [Privacy](PRIVACY.md)

## Choose a project

Every command uses an explicit project directory, workspace, project and agent label. Use absolute paths. In the shell from the [quick start](README.md#quick-start), these two commands read the same store.

```sh
zero_memory_demo status
"$binary" --dir "$store" --workspace demo --project notes --agent operator status
```

Use `"$binary" --help` to see all commands or `zero_memory_demo search --help` for one command's options. The CLI writes JSON to stdout when you request `--json`. Keep stderr separate. A failed operation can leave you unsure whether a write completed. Check the current record before retrying.

## Commands

Save and update read a single JSON object from standard input. Keys must be unique. Errors use a code and a message on stderr. A launch grant names one directory and its exact workspace and project. The agent label records authorship. Read the [MCP guide](MCP.md) for temporary client settings, schema details and the two-client test.

| Command after the grant | Behavior |
| --- | --- |
| `init` / `status` | Create the store explicitly or show live counts, usage and limits |
| `preview` | Check a draft from stdin without opening a store. Check `clean` in JSON. See [local rules](OPERATIONS.md#check-a-draft-before-saving) |
| `save` / `inspect ID` | Create a record or retrieve untrusted text |
| `update ID --expected-revision N` | Read a complete replacement from stdin. Include all draft fields, with null expiry for indefinite retention |
| `search WORDS` / `list` | Filter with `--tag`, `--type`, `--updated-from` or `--updated-before`. Page with `--limit` and `--offset` |
| `delete ID --expected-revision N --permanent` | Permanently remove a record and its history. See [retention limits](PRIVACY.md) |
| `expired` | List expired IDs, revision numbers and expiry times in the CLI only. Use `--limit` to set the page size |
| `purge-expired ID --expected-revision N --permanent` | Permanently remove a selected expired record and its history, even at capacity |
| `history ID` | Read prior live revisions, with optional `--limit` and `--offset` |
| `config` / `doctor` / `audit` | Show defaults, check integrity or count potential secret matches |
| `backup OUTPUT` / `verify-backup INPUT` | Save a complete SQLite snapshot or check it on a copy |
| `restore INPUT --rollback OUTPUT --replace` | Replace one initialized, closed project. Preserve the previous state in a new file |
| `export OUTPUT [--format json\|jsonl\|markdown]` | Save a portable snapshot of live records |
| `import INPUT [--format json\|jsonl] --confirm` | Add new records with fresh IDs and the receiving author label |
| `delete-project --confirm-project PROJECT --expected-generation TOKEN --permanent` | Use `store_generation` from status to remove exactly one closed project. Backups and exports survive |
| `serve` | Serve stdio only. Deletion is hidden unless the launcher adds `--allow-delete` |

## Paging and capacity

For list and history pages, use `next_offset` to continue. If `truncated` is true the next page would exceed the 100,000 offset limit. Narrow the list filter or export live records. Backups preserve full history.

For a long list of expired records, use `expired --after-expiry SECONDS --after-id ID` with the last expiry time and ID shown. In JSON, use the `expires_at` and `id` fields in `next_after`. A null `next_after` means the list is complete. A cursor remains usable after you purge the referenced record.

The default [capacity limits](STORAGE.md#capacity) are 10,000 records, 50,000 prior revisions and 256 MiB of database pages. Set `--max-records`, `--max-revisions` and `--max-db-bytes` on `init` to change those defaults for a new store. Limits persist across restarts. Leave extra disk space for the WAL and maintenance. Expiry hides a record from agents. Only a purge returns its record and history allowance.

After any restore, read the current record again and supply the returned `--expected-generation TOKEN` with edits and deletions. The [operator guide](OPERATIONS.md) includes a restore rehearsal, the transfer schema, a workspace deletion procedure and troubleshooting. The [MCP guide](MCP.md) covers history, structured handovers and potential conflicts.

## What a memory contains

A memory belongs to one workspace and project, with a record ID and an original author. Each full replacement records its editor and advances the revision. Readers can use the current revision to detect concurrent updates. Creation, edit, access and optional expiry use UTC Unix seconds. A read at the expiry deadline sees a missing record.

The domain restricts identifiers to 64 ASCII bytes starting with a letter or digit and continuing with letters, digits, underscores or hyphens. Titles have a 256-byte limit and content a 16,384-byte limit. Up to 16 unique tags of 64 bytes and 16 inert source references of 512 bytes are allowed. Importance and confidence are integers from 0 to 100. Only project visibility is defined.

Search treats words as literal FTS5 terms. Query syntax cannot select tables or columns. The search policy caps input at 512 bytes and 16 distinct terms, each up to 128 bytes. It compares exact titles first, then BM25 adjusted for freshness and importance, followed by edit time and ID. Search pages stay within 500 ranked candidates. Lists and search results default to 20 items and allow up to 100 per page.
