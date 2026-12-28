# Phase 3 · Release readiness

## Goal

Assess the local trust boundaries and supported operating systems, close implementation and packaging gaps, then verify the exact artifacts proposed for release.

## Tasks

- [x] Verify defensive controls against the threat model, run independent checks and record residual risks.
- [x] Exercise the host runtime and available cross-platform targets. Distinguish built targets, translated execution and native execution.
- [x] Close security and portability gaps with targeted regression tests. Retain the approved SQLite worker and the stdio boundary.
- [x] Verify dependency provenance, advisory checks, notice files, licenses, and the source inventory.
- [x] Provide repeatable verification and packaging for qualified targets. Run the sequential review loop and track findings.
- [x] Rebuild and rehearse the release candidate with clean inputs, offline tests and artifact checksums.
- [x] Record any remaining owner, hosting, signing, external review and platform gates.

## Notes

Opus at xhigh and Codex divide implementation by component. Codex owns architecture and final verification. Keep tests on synthetic data. Never claim runtime support from compilation alone. No commits, uploads or publication without authorization.

## Verification scope

Use the [debug script](scripts/debug.sh) during development. Run the [release script](scripts/release.sh) only after local review and corrections. It must stop at a failed check. Retain the package checksums and test results separately to avoid circular hashes.

The [public source](https://github.com/saroar/ZeroAgentMemory) includes a [native test matrix](RELEASE.md#check-your-platform) for Linux and macOS on both CPU architectures and for x64 Windows with MSVC on NTFS. Compare each job with the commit under consideration. Local results and earlier cross-builds are recorded in [the platform plan](PLAN-platforms.md). No local container runtime is required. Review platform limits, security assessment, signatures and distribution approvals against [the release checklist](RELEASE.md).
