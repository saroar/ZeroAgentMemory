# ZeroAgentMemory implementation plan

## Goal

Give an agent explicit, offline access to durable project knowledge through a small, auditable Rust application.

## Tasks

- [x] Inspect the empty project, development environment and local review tools.
- [x] Phase 0. Verify the protocol, evaluate dependencies, describe trust boundaries and define acceptance tests before implementation.
- [x] Phase 1a. Establish the Cargo workspace, dependency-free domain records, revision behavior and local sensitive-data checks.
- [x] Phase 1b. Implement a runtime-independent storage trait, bounded worker, scoped rusqlite databases, WAL, FTS5 and transactional revision checks.
- [x] Phase 1c. Exercise the same operations through a CLI and bounded stdio server. Verify interoperability at the wire level.
- [x] Phase 2 smoke test. Exchange synthetic records between Claude Code and Codex using temporary configurations. Verify the original author, last editor and updated revision.
- [x] Phase 2. Exchange edits through both clients with host approval controls. Expose history, handovers and conflict evidence. Verify export, backup, restore and explicit removal of every project in a disposable workspace. See the [Phase 2 record](PLAN-phase2.md).
- [x] Phase 3 local work. Introduce native debug and release scripts, extra access checks, operator rules, repeatable packaging and cross-platform test coverage. See the [local verification plan](PLAN-phase3.md).
- [ ] Phase 3 distribution. Complete independent review, hosted security checks, target qualification, signing and owner authorization. See the [release checklist](RELEASE.md).
- [x] Phase 4 preparation. Add community review templates, governance, conduct rules, a contribution guide and a changelog.
- [x] Publish [the source on GitHub](https://github.com/saroar/ZeroAgentMemory), verify an anonymous clone and test the [quick start](README.md#quick-start) and [agent examples](AGENT_GUIDE.md). Track [native test results](RELEASE.md#check-your-platform) separately for each revision.

## Notes

The owner selected rusqlite with WAL and FTS5. Keep SQLx optional for a future backend. The owner renamed the project to ZeroAgentMemory. Use zeroagentmemory as the executable. Opus at xhigh and Codex share implementation. Codex owns design, review and acceptance checks. Keep user data and installed agent configurations local. Record test evidence separately from proposed behavior.
