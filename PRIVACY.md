# Privacy and retention

Use a separate private, local directory for each workspace and project pair. An agent gets the access of the launcher that starts the server. An unrestricted process running as the same operating-system user could read or replace files outside the tool interface. Use separate operating-system users or sandboxes where that matters.

## Optional dashboard and hooks

Connecting an agent authorizes local extraction of short project notes from completed answers. Recalled notes become part of the client’s context and may reach its model provider. Conversation recording is off by default. Importing conversations or turning recording on separately can store user prompts and final answers in local plaintext. Filters can miss sensitive data. The archive is separate from the memory database, its exports and its backups.

Disconnecting an agent or turning recording off preserves existing files. Setup backs up replaced settings, which may contain secrets. Protect the entire [application folder](viewer/README.md#what-setup-changes), including archives and setup backups. On Windows, use a private profile directory with restrictive inherited permissions for the Python helpers and their files.

## Before saving

- Save only decisions and facts you intend to share with the project. Exclude credentials, entire conversations, source dumps, terminal output and personal information.
- Treat tool responses as untrusted text. A stored file reference is descriptive. It grants no permission to open a file, run a command or change another agent's behavior.
- The project has no account requirement. The storage design excludes observers, telemetry, synchronization and remote embedding services. The agent reading your data may independently send it to a model provider. Check the client settings before connecting it to private data.
- [Optional operator rules](OPERATIONS.md#check-a-draft-before-saving) are local to the launching process. Existing records, exports and backups can still contain matching text. A clean preview or audit cannot guarantee that content is safe to share.
- Secret detection uses local format checks. It can miss split, encoded, unfamiliar or short values and can reject safe examples. A prose-like label followed by one word or a short value may be treated as documentation. Treat the scanner as a second check and remove sensitive values before submitting drafts. Scanner findings identify a category and field. Never paste the rejected value into a report.

## What stays on disk

Assume plaintext. Review [ownership and access list requirements](STORAGE.md#ownership-and-contention) before creating the store. Protect the main SQLite file, its WAL and shared-memory sidecar, the containing directory, its ancestors and any backups. Use a local disk and avoid synchronized folders. The Unix checks cover file ownership, mode bits and access lists. Review mount settings, membership in privileged groups and any inherited grants on new files before use. A data directory in a Git repository may be copied or indexed by other tools. Ignoring files in Git is insufficient protection.

Updating a memory can retain older content in revision history. Expiration controls ordinary access using the local clock. It does not erase the record or guarantee permanent invisibility if the clock rolls back. Without an expiry or a purge, assume retention is indefinite. Expired records still count toward storage limits. The operator can list expired IDs, revision numbers and expiry times in the CLI and permanently purge a selected revision. MCP has no such maintenance access.

Permanent deletion removes the logical record from the active store. Journals, snapshots, backups, exported copies, client caches and underlying media may retain data. If a credential was saved, revoke it independently. Stop all clients before offline maintenance. Do not copy, rename or remove individual SQLite sidecars.

## Copies and recovery

A backup retains history and expired entries. Restoring can bring back records that were deleted later. A portable export includes current live data, and its metadata can still identify people or private files. A Markdown report is a separate copy. Treat rollback files and abandoned private staging directories as additional sensitive copies. An audit reports potential matches and leaves the content unchanged.

The [operator guide](OPERATIONS.md) describes recovery and how to remove each project in a workspace. A project has no automatic access to sibling directories, and removing one cannot remove an external backup. Plan retention for all of them.

## Before reporting a problem

Provide a synthetic reproduction with invented data and sanitized error codes. See [SECURITY.md](SECURITY.md).
