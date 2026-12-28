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

The native release candidate is for Apple Silicon macOS. Tests on earlier Linux builds and cross-compilation of the latest changes are recorded separately. No local container runtime is required. The [Windows storage implementation](PLAN-platforms.md) cross-builds. Native validation on the other targets, independent assessment, hosted checks, signing and public distribution are open. See [the release checklist](RELEASE.md).
