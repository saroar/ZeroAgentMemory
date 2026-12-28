# Threat model · local stdio

## Assets and assumptions

Protect content, metadata, history, file locations, provenance, indexes, backups and availability. Assume a malicious MCP peer, hostile stored text and competing well-formed writers. The local launcher and its project grant, the operating system and a private owner-controlled parent directory must be trustworthy. A process with the owner's full filesystem access can bypass application policy. Never entrust two hostile agents to one unrestricted OS account.

The controls below are acceptance requirements. An unchecked requirement remains a risk until exercised. See [the roadmap](ROADMAP.md) and [implementation status](README.md).

| Threat | Required control | Test or release check |
| --- | --- | --- |
| Malicious dependency, build script or release | Minimize features, review sources and lockfile, scan advisories and licenses, pin CI actions and restrict tokens | Diff the graph and build scripts, verify artifact checksums and SBOM |
| Forged client identity or cross-project access | Bind one store at launch, verify its metadata, reject routing arguments, keep provenance server-owned | Replay IDs in another store through reads, writes, stats, history, search and exports. Try mismatched launch labels |
| Traversal, symlink, hard link, file disclosure | Require a private, trusted location, fixed file names, restrictive creation modes and no URI interpretation. Fail closed on unsafe paths and unsupported ACL protection | Try unsafe permissions, links, special files, traversal and an uninitialized path. Inspect database and journals under a permissive umask |
| Secret leakage through records or diagnostics | Scan all fields before save, update, handover and import. Reject with a safe category. Never echo values, SQL, tokens, request bodies or raw SDK errors | Use synthetic API keys, OAuth and JWT forms, private key blocks, passwords, DSNs, auth headers, cloud credentials, certificates and payment values. Inspect captured errors, DB and search after rejection |
| Prompt injection and poisoning | Label retrieved data untrusted, preserve provenance and revision, never turn stored text into commands, instructions or tool calls | Round-trip instruction-like text and links without side effects. Check summaries and history too |
| SQL or FTS grammar injection | Bind values, whitelist static ordering, quote literal terms, constrain expression complexity and disable loadable extensions | Exercise quotes, operators, wildcards, punctuation, NUL, Unicode and oversized terms |
| Resource exhaustion or malicious framing | Limit pre-parse bytes, depth, fields, page size, work queue, query time, locks and response bytes. Apply rate limits, persistent storage quotas and OS disk limits with recovery headroom | Exercise a newline-free stream, concurrent flood, large results, cancellation and closed pipes. Measure RSS and shutdown. Fill a small quota, expire the records, reopen, reject writes and verify owner-only metadata listing, revision-checked purge and a successful new write. Reject MCP access throughout expiry |
| Unauthorized modification, lost writes or stale updates | Enforce authorization and compare revision inside a single transaction. Default deny MCP purge without an owner-set launch capability. Require explicit permanent deletion | Reject purge even with a valid revision if the grant is missing. Race two processes editing the same revision. Demand one winner, preserved history and one matching index entry |
| Crash, corruption and migrations | Atomic changes, exact schema verification, defensive mode, trusted_schema off, migration tests and verified offline recovery. Never silently recreate damaged data | Interrupt a write, reopen, check integrity, foreign keys and FTS. Reject future schema, unexpected triggers or views and corrupt or swapped backups |
| Portable data forges authority or leaves a partial import | Validate version, count, scope, field types, ordering and per-object size. Assign fresh local identity and timestamps, check expiry and scan every draft within one transaction | Spoof an author, inject a bad last record or terminate an importer during WAL growth. Check all counters and search results |
| A stale request targets restored or recreated data | Require schema 3 for restore, a new generation for updates after replacement and the initialized store token for project deletion. Keep a verified rollback | Restore the same snapshot twice. Replay an old edit, then delete and recreate the same project in a temporary directory and replay its retirement request |
| Recovery replaces unrelated files | Require owner-only canonical directories, exclusive access to the destination and new output paths. Preserve existing sidecars and unexpected staging contents | Race clients with restore. Interrupt staging and publication. Check contents and permissions of the destination and rollback separately |
| Unintended network use and automatic collection | No listener, cloud provider, observer, subprocess tools, remote schema resolution or file dereferencing | Run offline and inspect runtime connections, subprocesses and file access with synthetic fixtures |
| Retention beyond deletion | Purge current, history and index together. Enable SQLite secure_delete and FTS5 secure-delete. Explain residual media | Reopen and check all reads after purge, including FTS. Probe the database file for residual synthetic markers without inferring physical erasure. Treat snapshots and earlier exports as separate copies |

## Handling an incident

Stop the affected server. Restrict access to the data directory and copies. If a credential was stored, revoke it at its issuer. Preserve only evidence the owner explicitly approves. Check file ownership, project identity and a verified backup before recovery. Never upload a database or raw transcript to an issue tracker.

Secret detection can miss obfuscated or novel formats and reject harmless examples. Stored records may be outdated, incorrect or manipulative. Confirm important facts independently. Local storage does not prevent a connected agent from sending retrieved content to its own model provider. Encryption at rest cannot protect data already returned to a caller.

## Evidence for controls

Consult SQLite's [defensive guidance](https://www.sqlite.org/security.html), [transaction behavior](https://www.sqlite.org/lang_transaction.html), [FTS5 maintenance](https://www.sqlite.org/fts5.html), [secure deletion limits](https://www.sqlite.org/pragma.html#pragma_secure_delete) and [online backup API](https://www.sqlite.org/backup.html). Review the [MCP tools security requirements](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) alongside SDK defaults.
