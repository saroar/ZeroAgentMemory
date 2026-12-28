# Dependency evaluation

Checked 2026-12-27 against crates.io metadata and upstream documentation. Dates below refer to registry version updates. Versions are research snapshots. Cargo.lock records actual resolution. A recent release is a maintenance signal, never proof of safety.

## Primary options

| Candidate | Registry version · date | License | Evaluation |
| --- | --- | --- | --- |
| [rmcp](https://docs.rs/crate/rmcp/3.17.0) | 3.17.0 · Dec 22 | Apache-2.0 | Official [Rust SDK](https://github.com/modelcontextprotocol/rust-sdk), minimum Rust 1.88. Prefer server and bounded async I/O. Use macros only if they improve typed schemas. Exclude client, OAuth, HTTP and file skills. Verify actual frame handling, logging and version negotiation against a subprocess. |
| [rusqlite](https://docs.rs/crate/rusqlite/0.44.0) | 0.44.0 · Dec 10 | MIT | Selected for the local store. Direct transactions, limits, open flags and optional backup without a database pool. Minimum Rust 1.89. Synchronous calls need isolation from the async executor. Bundling requires a C toolchain and timely security rebuilds. |
| [SQLx](https://docs.rs/crate/sqlx/0.9.1) | 0.9.1 · Nov 18 | MIT OR Apache-2.0 | Deferred to an optional PostgreSQL backend. Maintained async alternative, minimum Rust 1.94. Attractive for pooling and future multi-backend services. More moving parts for one local connection. Avoid linking both SQLite bindings. |
| [SQLite](https://www.sqlite.org/changes.html) | Verify runtime and build flags | [Public domain](https://www.sqlite.org/copyright.html) | Prefer the bundled build with [FTS5 enabled](https://github.com/rusqlite/rusqlite/blob/v0.44.0/libsqlite3-sys/build.rs). Probe the actual database before use. Review native advisories separately. |

The official [SDK index](https://modelcontextprotocol.io/docs/sdk) lists Rust. Prefer its wire types and lifecycle support over an independent protocol implementation. Audit its [transport defaults](https://github.com/modelcontextprotocol/rust-sdk/blob/main/crates/rmcp/src/transport/async_rw.rs). Enforce small frames before parsing and review concurrency separately. A feature graph alone cannot establish that the process is offline.

## Supporting crates under consideration

Each name links to the checked registry entry. Select only components actually needed.

| Crate | Version | SPDX | Purpose |
| --- | --- | --- | --- |
| [futures-channel](https://docs.rs/futures-channel/0.3.34/futures_channel/oneshot/) | 0.3.34 | MIT OR Apache-2.0 | Runtime-independent one-shot replies from the database worker |
| [serde](https://crates.io/api/v1/crates/serde) | 1.0.230 | MIT OR Apache-2.0 | Typed input with unknown-field rejection |
| [serde_json](https://crates.io/api/v1/crates/serde_json) | 1.0.157 | MIT OR Apache-2.0 | JSON documents and protocol values |
| [tokio](https://crates.io/api/v1/crates/tokio) | 1.55.0 | MIT | Stdio runtime and bounded blocking work |
| [schemars](https://crates.io/api/v1/crates/schemars) | 1.2.3 | MIT | Derive tool schemas |
| [regex](https://crates.io/api/v1/crates/regex) | 1.13.2 | MIT OR Apache-2.0 | Compiled local detection rules, with input and pattern limits |
| [uuid](https://crates.io/api/v1/crates/uuid) | 1.30.0 | Apache-2.0 OR MIT | Opaque v4 IDs if needed |
| [clap](https://crates.io/api/v1/crates/clap) | 4.6.10 | MIT OR Apache-2.0 | Typed operator commands, with parser errors sanitized |
| [thiserror](https://crates.io/api/v1/crates/thiserror) | 2.0.24 | MIT OR Apache-2.0 | Stable domain errors |
| [time](https://crates.io/api/v1/crates/time) | 0.3.55 | MIT OR Apache-2.0 | UTC formatting if epoch timestamps are insufficient |
| [libc](https://crates.io/api/v1/crates/libc) | 0.2.192 | MIT OR Apache-2.0 | Platform flags if required for secure opens |
| [tracing](https://crates.io/api/v1/crates/tracing) / [subscriber](https://crates.io/api/v1/crates/tracing-subscriber) | 0.1.45 / 0.3.24 | MIT | Allowlisted operational events to stderr only |
| [tempfile](https://crates.io/api/v1/crates/tempfile) / [proptest](https://crates.io/api/v1/crates/proptest) | 3.27.0 / 1.12.0 | MIT OR Apache-2.0 | Disposable test stores and property checks |

## Audit procedure

1. Compare chosen features and native build scripts against this list. Inspect cargo tree with feature edges. Review lockfile changes and reject unapproved Git sources. Keep the application lockfile in version control when committing.
2. Run cargo audit with a fresh advisory database, then cargo deny check for sources, licenses, bans and advisories. Review exceptions individually and retain third-party notices when distributing.
3. Confirm locked offline builds after a separate fetch. Check native SQLite version, compile options, FTS5 behavior and file permissions under each target. Include transitive packages and native code in the release inventory.

The local machine has an older default Rust installation. The [stable channel manifest](https://static.rust-lang.org/dist/channel-rust-stable.toml) advertised Rust 1.101.0 on the evaluation date. Use a project-specific toolchain without changing the user's default.

## Resolved components in the local release candidate

The exact dependency edges and checksums are in Cargo.lock. Use `cargo tree -p memory-storage -e normal` to check the library independently of the CLI and test executor. The native SQLite source in libsqlite3-sys 0.41.0 is 3.55.0. The runtime verifies the WAL version floor. No SQLx driver or AI service is needed.

The locked graph includes 97 registry packages across targets and seven workspace packages. The Windows-only adapter uses the existing locked [windows-sys](https://docs.rs/windows-sys/0.61.2/) 0.61.2 bindings for security descriptors, token and inheritance checks, ordinal path comparison, stream enumeration, volume and file information, and write-through moves. On macOS, [exacl](https://docs.rs/exacl/0.13.0/) 0.13.0 reads native access lists and uses scopeguard 1.2.0. On Linux, [rustix](https://docs.rs/rustix/1.1.7/rustix/fs/fn.lgetxattr_query.html) 1.1.7 reads POSIX ACL attributes without following the last path component. These are platform-specific normal dependencies with default features disabled. A failure to inspect access lists blocks access to the store.

The binding enables `bundled`, `hooks` and `backup` for SQLite, a cooperative query deadline and online snapshots. The local store also uses the existing Serde derive support for versioned portable files. See the [offline SBOM and notices procedure](THIRD_PARTY.md). The server uses `rmcp` with default features disabled and the `server` feature enabled. A private tracing dispatcher suppresses SDK messages in the MCP runtime. Keep `tracing/log-always` disabled when embedding the server. Tokio's `test-util` feature is for tests only.

This inventory groups transitive packages by purpose. It covers the lockfile, including target-specific, optional and build-only entries. A lockfile entry does not imply a package runs on the host.

| Purpose | Packages |
| --- | --- |
| SQLite binding, native build and row iteration | rusqlite, libsqlite3-sys, bitflags, fallible-iterator, fallible-streaming-iterator, smallvec, cc, find-msvc-tools, pkg-config, shlex, vcpkg |
| Runtime-independent worker reply | futures-channel, futures-core |
| IDs and platform entropy | uuid, getrandom, cfg-if, libc, r-efi |
| Local pattern matching | regex, regex-automata, regex-syntax, aho-corasick, memchr |
| Typed JSON and number encoding | serde, serde_core, serde_derive, serde_derive_internals, serde_json, itoa, zmij |
| Schema generation and type references | schemars, schemars_derive, dyn-clone, ref-cast, ref-cast-impl |
| Operator command parsing | clap, clap_builder, clap_derive, clap_lex, anstyle, heck |
| Protocol messages and SDK utilities | rmcp, percent-encoding, jiff, jiff-core, jiff-static, unicode-general-category, unicode-normalization, tinyvec |
| Async client-facing I/O and coordination | tokio, tokio-macros, tokio-util, bytes, futures, futures-executor, futures-io, futures-macro, futures-sink, futures-task, futures-util, pin-project-lite, slab |
| SDK diagnostics and typed errors | tracing, tracing-attributes, tracing-core, log, thiserror, thiserror-impl |
| Collections, indexing, atomics and initialization | equivalent, hashbrown, indexmap, once_cell, portable-atomic, portable-atomic-util |
| Macro expansion, token parsing and compiler support | pastey, proc-macro2, quote, rustversion, syn, unicode-ident |
| Temporary test stores, filesystem and OS adapters | tempfile, fastrand, exacl, scopeguard, rustix, errno, linux-raw-sys, windows-link, windows-sys |
| Conditional WebAssembly bindings and their macros | bumpalo, js-sys, wasm-bindgen, wasm-bindgen-macro, wasm-bindgen-macro-support, wasm-bindgen-shared |

The cargo-deny policy accepts MIT, Apache-2.0 and Unicode-3.0. Check conjunctive licenses such as the Unicode data terms separately when assembling notices. Inspect the active configuration in deny.toml. Run `cargo audit -D warnings` and `cargo deny check` with updated advisory data. Neither tool reviews code for malicious behavior.

The SDK's build script has a conditional Git hooks setup intended for its own checkout. The registry source used here lacked the required ancestor directories, and the project had no local hooksPath override. Recheck if switching to a Git or path dependency. The SQLite build enables FTS5. The application never enables SQL extension loading, and tests check that it is unavailable.
