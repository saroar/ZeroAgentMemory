# Verifying a local release candidate

The source is public and free to use. Evaluate this release candidate locally with synthetic data. Use the native shell scripts for development and final builds. Close all clients and copy the entire old store directory to a private offline location before any newer build opens it. Even the backup command can migrate the schema. Keep that copy until you have [verified a backup and rehearsed recovery](OPERATIONS.md). Start in a private directory on a local disk that supports access list checks.

## Check your platform

Open [native runs on main](https://github.com/saroar/ZeroAgentMemory/actions/workflows/ci.yml?query=branch%3Amain) and select a push or manual run matching your commit. Pull request runs only exercise the debug build on each native host. A successful push or manual job covers the build and tests listed below for that revision. Distribution requires [additional checks](#before-distribution).

| Platform | GitHub Actions job | What it exercises |
| --- | --- | --- |
| Linux x86-64 | `ubuntu-24.04` | Native GNU build, static musl build, isolated CLI and stdio probes, static package verification |
| Linux ARM64 | `ubuntu-24.04-arm` | The same checks on an ARM64 host |
| Intel Mac | `macos-15-intel` | Native x86-64 build, permissions, CLI and stdio probes with networking denied |
| Apple Silicon Mac | `macos-26` | Native ARM64 build and the same macOS probes |
| Windows x86-64 | `windows-2025` | MSVC build, NTFS permissions, file identity, transfers, PowerShell launch and offline checks on main |

Local Apple Silicon testing also covered disk exhaustion on APFS. The locally tested Apple Silicon executable has an ad hoc signature. Developer ID signing and notarization are separate steps. On Windows, check the account and network conditions in the job log and follow [Windows qualification](#windows-qualification) for additional coverage.

On Linux, use a non-root account and a private directory on a local disk such as ext4. Some temporary filesystems cannot report POSIX access lists. The application refuses them. Use a private `TMPDIR` on a suitable local volume when running the tests. See [storage permissions](STORAGE.md#ownership-and-contention).

## GitHub Actions qualification

Use **Check local memory** on the exact commit being considered. A push to main or a manual run executes [the CI workflow](.github/workflows/ci.yml) on hosted x64 and ARM64 Ubuntu, Intel and Apple Silicon macOS, and x64 Windows. Each job checks the revision, runner architecture and Rust host triple before running the native release script. Pull requests run the debug checks. The workflow never publishes a package. After all native and dependency jobs pass on the upstream main branch, a separate job signs [build provenance](#verify-build-provenance) with GitHub Actions.

Inspect each job and its log. Record the run URL, commit, OS image version, host triple, test totals and release digest. A missing, cancelled or skipped job leaves that platform unverified. A later commit needs its own run. The separate dependency audit and [CodeQL checks](.github/workflows/codeql.yml) also need successful results. Review [CodeQL runs on main](https://github.com/saroar/ZeroAgentMemory/actions/workflows/codeql.yml?query=branch%3Amain) for the commit you are testing. A successful scan can still find problems. Before distribution, a maintainer with access to security alerts should check the findings on main and record the result with the analyzed commit.

The Ubuntu jobs also install the musl compiler tools in their temporary runners and execute the static distribution builds. The static CLI probes run as the runner user inside a new network namespace. The Python probes only report network blocking that they apply themselves. Verify the surrounding isolation step in the job log. Check the separate Windows step described below for evidence of offline operation.

## Windows qualification

### Hosted checks

On pushes and manual runs of the upstream main branch, look for **Exercise Windows offline as administrator and standard user**. This additional step runs on a disposable GitHub-hosted machine. It does not run on pull requests, forks or developer machines. The [Windows test script](scripts/ci-windows-offline.ps1) checks the staged executable against the release digest and applies inbound and outbound firewall blocks to that executable and the Python test interpreter. The script enables any inactive firewall profiles on the disposable runner. It leaves them enabled and checks all three profiles. It removes the program rules after a successful test and process check. If a probe fails, the blocks remain until GitHub discards the machine. The runner retains network access.

The test connects to the GitHub API address on TCP port 443 before and after the block. Under both accounts, the interpreter must receive Windows access denied (10013) while the block is active. A timeout fails the check. Look for the account labels and the control results around the parser, recovery and private-file probes. The Python summaries report only blocks applied by Python itself. These tests demonstrate operation under an external program block. They cannot establish that the process never attempts network access.

### Independent checks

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

## Verify build provenance

The workflow signs digests without uploading the ZIP or the executables. Check out the full commit from the qualification run and recreate the source ZIP using [the assembly instructions](#assemble-from-reviewed-inputs), or obtain the matching ZIP from a maintainer. Compare it with the SHA-256 printed by the signing job. Different compression libraries can change the bytes.

Set `archive` to the ZIP path and `commit` to the full commit hash. Use the GitHub CLI to check the signed statement against the expected repository, workflow, branch and commit.

```sh
gh attestation verify "$archive" --repo saroar/ZeroAgentMemory \
  --signer-workflow saroar/ZeroAgentMemory/.github/workflows/ci.yml \
  --source-ref refs/heads/main --source-digest "$commit" --deny-self-hosted-runners
```

GitHub’s automatically generated branch download has different contents from the ZIP made by [the packager](scripts/package.py).

The signing job checks ten SHA-256 values covering the source ZIP, five host executables, two static Linux executables and their two packages. The signed statement ties these digests to the workflow. It does not grant macOS Developer ID trust, Windows Authenticode trust or release approval. Signing an executable later changes its digest and requires fresh verification.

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
