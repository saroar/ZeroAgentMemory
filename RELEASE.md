# Verifying a local release candidate

This candidate is for private evaluation with synthetic data. Use the native shell scripts for development and final builds. Close all clients and copy the entire old store directory to a private offline location before any newer build opens it. Even the backup command can migrate the schema. Keep that copy until you have [verified a backup and rehearsed recovery](OPERATIONS.md). Start in a private directory on a local disk that supports access list checks.

## Where the candidate was exercised

| Target | Evidence | Distribution limit |
| --- | --- | --- |
| macOS ARM64 | Native workspace tests, offline CLI and stdio, APFS permission and disk exhaustion checks | Local ad hoc signature only. Developer ID signing and notarization pending |
| Linux ARM64 musl | An earlier candidate passed the workspace suite and offline CLI checks in an ARM64 Linux VM | Rebuild and test the final changes on a native Linux host |
| Linux x86-64 musl | An earlier candidate passed the workspace suite and offline CLI checks under CPU emulation | Repeat on a native Linux host |
| macOS x86-64 | Cross-built test executables | No runtime claim or package |
| Windows x86-64 | Cross-linked the CLI and 25 test executables with the GNU toolchain. Type-checked and linted the Rust workspace for the MSVC target using a MinGW cross-compiler for the SQLite C code. No MSVC linking performed | Native Windows execution, full MSVC build and NTFS qualification pending |

Earlier Linux tests ran as a non-root user on private ext4 volumes. Some temporary filesystems cannot report POSIX access lists. The application refuses them. Use a private `TMPDIR` on a suitable local volume when running the tests. See [storage permissions](STORAGE.md#ownership-and-contention).

## GitHub Actions qualification

Use **Check local memory** on the exact commit being considered. A push to main or a manual run executes [the CI workflow](.github/workflows/ci.yml) on hosted x64 and ARM64 Ubuntu, Intel and Apple Silicon macOS, and x64 Windows. Each job checks the revision, runner architecture and Rust host triple before running the native release script. Pull requests run the debug checks. The workflow never publishes a package.

Inspect each job and its log. Record the run URL, commit, OS image version, host triple, test totals and release digest. A missing, cancelled or skipped job leaves that platform unverified. A later commit needs its own run. The separate dependency audit and [CodeQL checks](.github/workflows/codeql.yml) also need successful results. Check private repository eligibility for code scanning before relying on it.

The Ubuntu jobs also install the musl compiler tools in their temporary runners and execute the static distribution builds. The static CLI probes run as the runner user inside a new network namespace. The Python probes only report network blocking that they apply themselves. Verify the surrounding isolation step in the job log. A hosted Windows run covers only its reported account and network configuration. Use the independent checks below for the other Windows cases.

## Windows qualification

Use a disposable, unprivileged x64 Windows account on local NTFS. Install Git Bash, the Rust MSVC toolchain selected by this repository, Visual Studio C++ Build Tools, a Windows SDK and native Python 3.11 or later. Windows PowerShell is used for independent permission checks. Keep the checkout and temporary directory outside synchronized folders. Use LF checkout settings from [the repository attributes](.gitattributes).

Run these commands from the checkout in Git Bash. Keep the runner logs with the tested revision. The script runs the workspace tests and checks permissions on synthetic data.

```sh
rustup show active-toolchain
rustc -vV
cargo fetch --locked
./scripts/debug.sh --check
./scripts/debug.sh -- --version
```

For a manual check, run this in the same shell. The CLI creates the private store inside the local profile. Use a new directory each time. The executable path, project path and generated test data remain local.

```sh
binary="$(./scripts/debug.sh)"
store="$(cygpath -am "$LOCALAPPDATA")/ZeroAgentMemory-test-$(powershell.exe -NoProfile -NonInteractive -Command '[guid]::NewGuid().ToString("N")' | tr -d '\r')"
zero_memory_demo() {
  "$binary" --dir "$store" --workspace demo --project notes --agent operator "$@"
}
zero_memory_demo init
printf '%s\n' '{"type":"architectural_decision","title":"Commit durability","content":"Use full synchronization for local writes.","tags":["storage"]}' | zero_memory_demo save
zero_memory_demo search durability --tag storage --json
zero_memory_demo doctor --json
printf 'Executable  %s\nStore       %s\n' "$binary" "$store"
```

For a first trial, continue with [Connect an AI agent](README.md#connect-an-ai-agent) in the same shell. The Unix backup example assumes a different temporary directory layout. On Windows choose a separate private folder for transfers.

For platform verification, record the OS build and processor, the Rust host triple, test totals and any exclusions. Check a normal account, an elevated account, a directory with an extra inherited grant and a shared file. Test a junction, a hard link, sidecar access, named streams on files and directories, long retirement paths, two simultaneous clients, a blocked restore and recovery after interruption. A refusal must preserve the store and existing outputs. Repeat under a network block applied by the test environment. The Windows probes report whether they apply a network block themselves.

After all checks pass, run `./scripts/release.sh` and retain the digest. Verify the signed `zeroagentmemory.exe` with `Get-AuthenticodeSignature` and `Get-FileHash -Algorithm SHA256` in PowerShell. Repeat the runtime checks on the signed bytes in a fresh directory. Confirm the publisher identity separately. A PE header check alone cannot distinguish the MSVC and GNU toolchains.

## Check a package locally

1. Compare the archive's SHA-256 with the supplied checksum using `shasum -a 256` on macOS, `sha256sum` on Linux or `Get-FileHash -Algorithm SHA256` on Windows. An adjacent checksum can detect a damaged download. Authenticating the publisher requires a separately trusted signature.
2. Extract into a fresh private directory and enter `ZeroAgentMemory`. Source packages require the [development setup](README.md#development). Binary packages also include `zeroagentmemory`, the [dependency inventory](THIRD_PARTY.md) and notices.
3. For an executable package run `./zeroagentmemory --version` and check for `0.1.0-rc.2`. To test that exact executable with the [quick start](README.md#quick-start), skip the build and set `binary="$(pwd -P)/zeroagentmemory"`. Use the printed path for the disposable store.
4. Exercise [backup, restore, verification, preview, export and import](OPERATIONS.md). Connect only the clients you authorize. Keep any earlier data separate. Never bypass an operating system warning to run an untrusted executable.

## Assemble from reviewed inputs

Use Python 3.11 or later with the locked sources already fetched. Run from a clean source directory. Verify the source inventory against all intended files, including untracked additions, before assembling. The packager reads only [listed files](scripts/source-files.txt). It refuses existing destination directories. The commands below package source without contacting a publisher.

```sh
root="$(pwd -P)"
out="$(mktemp -d)"
python3 -B "$root/scripts/package.py" --out "$out/source"
```

### Final native build

After finishing the changes, run the [release script](scripts/release.sh) on the intended native host. It checks the debug build first, then builds the optimized executable, checks its version and runs the operator probes against it. It prints a digest. It does not publish or install anything. Use a fresh absolute build directory to isolate the candidate. Both scripts select the native Rust host explicitly. Use the printed path, which includes the target triple.

```sh
export CARGO_TARGET_DIR="$out/build"
"$root/scripts/release.sh"
target="$(rustc -vV | tr -d '\r' | sed -n 's/^host: //p')"
binary="$CARGO_TARGET_DIR/$target/release/zeroagentmemory"
case "$target" in *-windows-*) binary="$binary.exe" ;; esac
```

Match the target against [the supported packaging list](scripts/package.py). A native Linux GNU build can be tested locally. The Linux packaging path requires a static executable built for a listed musl target. The check rejects shared objects, dynamic segments and interpreters. Keep independent toolchain evidence for the C library used. Cross-compilation alone never qualifies an executable for distribution.

Record the digest with the test results. Confirm offline behavior, private permissions and concurrent clients in the intended environment. Complete signing where applicable and repeat verification on the signed bytes. Set `digest` to the verified SHA-256 for the exact executable before packaging.

```sh
python3 -B "$root/scripts/package.py" --out "$out/verified" \
  --binary "$binary" --target "$target" --sha256 "$digest"
```

The script verifies the supplied digest, machine type, executable modes and archive contents. It does not run the executable. Repeat with the same inputs and a new output directory to compare archive bytes. Extract into a fresh directory, check the executable digest again, regenerate notices with the same host and target, and repeat the offline smoke tests. Different compilers, compression libraries and build paths can change results.

## Before distribution

- Obtain an independent security assessment. Resolve findings and document acceptable residual risks. Verify disclosure and recovery contacts.
- Run the [hosted checks](SECURITY.md) on the intended revision, review alerts and dependencies, confirm the platform matrix and review redistribution notices. Complete native testing for each advertised target.
- Confirm the signing identities and verify signatures, notarization where applicable, provenance, checksums and installation from the final signed artifacts. Repeat checks after any change to the bytes.
- Record owner approval for the specific destination and release. Publication remains a separate operation. See the [release gates](ROADMAP.md).
