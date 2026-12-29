# Changelog

## Unreleased

- Add optional local Git checks for environment filenames and exclude sensitive paths from automated reviews.
- Add an optional local [dashboard and setup wizard](README.md#set-up-automatic-project-memory) with project discovery, a 3D graph, themes and reviewed local history imports.
- Connect Codex and Claude Code using portable folder and client choices. Summaries are selective and conversation recording starts off.
- Include the dashboard in the source inventory and exercise its synthetic tests in native checks.

### 0.1.0-rc.2 · Platform qualification

- Add a [first-run walkthrough](README.md#quick-start), a [CLI reference](CLI.md) and [instructions for connected agents](AGENT_GUIDE.md).
- Separate filesystem checks from the shared SQLite worker. The database, transfer formats and MCP contract are unchanged.
- Add the Windows filesystem adapter, NTFS ownership and access checks, file identity checks and write-through moves. Run the native MSVC tests on GitHub Actions alongside Linux and macOS builds for both CPU architectures.
- Exercise Windows paths and access-list parsing on other build hosts. Add Git Bash build scripts and Windows-specific storage and CLI tests.
- Verify console executable headers for Windows and the target architecture and executable type for Intel and Apple Silicon macOS packages.
- Keep checkout line endings consistent across build hosts.
- Wait for SQLite to close before changing Windows log file permissions in tests. Keep synthetic credentials out of redaction failure messages.

See [platform results and remaining checks](RELEASE.md) before choosing a build.

### 0.1.0-rc.1 · Local evaluation

- Check draft content before saving and add optional operator rules for sensitive fields.
- Check ancestor ownership and access lists on macOS and Linux. Stores on volumes that cannot report permissions may now be refused.
- Pace stdio input and limit interactive database reads while preserving operator recovery operations.
- Escape bidirectional controls in Markdown exports. Provide clearer storage and permission errors.
- Assemble local source and executable archives with checksums. Executable packages include a dependency inventory and notices.

Read [verification and distribution requirements](RELEASE.md) before using this candidate.

### Local memory

- Initialize a project store and use it from the CLI or authorized MCP clients over standard input.
- Save, inspect, list, search and edit records. Search supports literal full-text queries, filters and pagination.
- Track revisions, reject stale edits, set capacity limits and expire or permanently purge records. MCP deletion requires a launch grant.

### Recovery and interoperability

- Create and verify SQLite backups containing history and expired entries. Restore offline with a separate rollback copy. After restore, read the current generation before editing or deleting existing records.
- Export live records to JSON, JSONL or Markdown. Import JSON and JSONL as new records under the current launch grant.
- Inspect prior revisions from the CLI or MCP. Use MCP tools to save a handover or compare records that share a title. These tools leave authorization decisions with the launcher.
- Inspect configuration, check a store with `doctor`, run `audit` for potential secret matches and explicitly remove a single project with the current `store_generation` from `status`. Backups and exports survive project removal.

### Development

- Added [synthetic workloads and randomized checks](BENCHMARKS.md), Unix CI configuration, contribution guidelines and issue and review templates.

### Known limits

Opening an older store upgrades it to version 3 to exclude clients that cannot enforce restore preconditions. Preserve an offline copy before upgrading. See the [platform table](RELEASE.md#check-your-platform) for native testing and distribution status. The store, backups and exports can contain sensitive plaintext. See [privacy and retention](PRIVACY.md) before choosing a storage location.
