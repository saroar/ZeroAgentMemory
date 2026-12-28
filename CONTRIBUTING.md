# Contributing to ZeroAgentMemory

The local release candidate uses synthetic data. Keep customer information, credentials, personal paths, real agent transcripts and copies of stores out of reports, commits and tests. Follow our [code of conduct](CODE_OF_CONDUCT.md). Report suspected vulnerabilities privately through the [security policy](SECURITY.md).

## Start small

Reproduce the issue against a new disposable store using the [quick start](README.md#quick-start). Describe the failing behavior, expected result and platform. For a design change, discuss the need, alternatives and migration impact with the maintainer first. Read the [architecture](ARCHITECTURE.md), [threat model](THREAT_MODEL.md) and [decision process](GOVERNANCE.md).

Good first contributions include the following.

- Add a multilingual fixture for an existing search rule. Show the expected IDs and stable order across pages.
- Test a documented CLI example against a temporary store. Keep private paths and synthetic data out of the report.
- Repeat a [benchmark](BENCHMARKS.md) on another Unix machine. Include the environment, command, digest and failures alongside the successful measurements.

## Run locally

For Windows, follow the [native qualification guide](RELEASE.md#windows-qualification). On macOS or Linux, use a host with a local filesystem that supports access list checks, rustup, a C compiler for bundled SQLite and Python 3.11 or later for the operator probes and packaging checks. From the repository root, let rustup resolve the [pinned toolchain](rust-toolchain.toml) and fetch locked dependencies once with network access.

```sh
rustup show active-toolchain
cargo fetch --locked
```

The remaining checks can run offline.

```sh
./scripts/debug.sh --check
```

This runs formatting checks, Clippy, workspace tests, documentation checks, packaging tests and the native debug build. It also exercises parser properties, two live servers, repeated restores, stale edits, rollback, scoped deletion and private file modes in disposable directories. On macOS, the probes deny network access to child processes running the CLI. Keep the failing seed and case count when reporting an issue.

Use `./scripts/debug.sh -- --help` to run a single CLI command. For a final optimized build follow [the release procedure](RELEASE.md).

## Send a focused change

1. Add a failing test or record the documentation error. Use generated fixtures and a fresh temporary directory.
2. Keep the patch focused. Describe new dependencies, permissions, migrations, data retention and any changes to offline operation. Include recovery steps for changes to stored data.
3. Run the relevant checks above and document skipped checks. Update affected guides and the [unreleased changelog](CHANGELOG.md).
4. Use the [pull request template](.github/PULL_REQUEST_TEMPLATE.md) to submit the change for review. If you have a local copy only, arrange a private handoff with its maintainer.

Submit only code and documentation you have the right to contribute under the project's [Apache License 2.0](LICENSE).
