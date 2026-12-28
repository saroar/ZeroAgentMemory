# Native release qualification

Preserve the local SQLite store, CLI and MCP contract while adding native Windows support. Build with shell scripts on each host. Never run a local container service.

## Work items

- [x] Verify tools, remaining release requirements, disclosure and signing access.
- [x] Isolate filesystem permissions, local path validation, locking and durable file operations.
- [x] Add Windows fixtures for initialization, reopen, transfers, restore and deletion.
- [x] Extend the native build scripts, packaging, notices and test matrix.
- [x] Review the available changes sequentially, resolve findings and retest.
- [x] Implement the native Windows API adapter and cross-build the CLI and tests.
- [x] Run [native checks](RELEASE.md#check-your-platform) on pushes to main. Check each revision against its own [hosted results](https://github.com/saroar/ZeroAgentMemory/actions/workflows/ci.yml?query=branch%3Amain).
- [ ] Complete the [Windows checks](RELEASE.md#windows-qualification) under both elevated and standard accounts and an external network block. Repeat on the signed binary.
- [x] Prepare local candidate packaging, document residual risks and distinguish cross builds from runtime tests. Verify each delivered archive against the separate checksum and verification records.

## Release evidence

- [ ] Verify native Windows with network access blocked for the CLI and an independent connectivity check. Exercise both a standard account and the hosted administrator with synthetic data.
- [ ] Recheck data isolation, recovery, dependency policy and the reviewed source inventory. Separate repeatable technical checks from independent assessment.
- [ ] Verify signing prerequisites and record signatures and provenance against the tested digests. Keep publisher credentials outside the checkout.
- [ ] Confirm the final commit, job results and remaining distribution gates.

## Hosted qualification

Run the debug and release scripts on GitHub Actions for both Linux architectures, both macOS architectures and Windows x64. Verify the native compiler, runner CPU, filesystem and executable, and retain the commit and job evidence. Keep CI read-only to the repository. Test only synthetic data. Report failed and unavailable checks separately. Keep signing and publication separate.

## Local results

The Apple Silicon debug suite passed 266 tests. Offline operator checks covered 256 malformed messages, 256 rejected drafts, 120 Unicode round trips, two restore cycles and private permissions. An independent SQLite reader verified backup integrity, foreign keys, revision history and seven full-text queries without changing the backup. Keep the final archive hashes and release-binary results in a separate verification record.

The Intel macOS and two static Linux targets cross-built. No runtime evidence for those binaries was collected. The Windows GNU build produced an x64 CLI and 25 test executables. Checks confirmed the console format and the CLI imports for permissions, file identity, volume, stream enumeration and write-through moves. The Rust workspace also passed Clippy for the MSVC target with a MinGW cross-compiler for SQLite. For native MSVC and NTFS results, use the Windows job in the hosted run for the commit being tested.

Review added regression cases for a directory named memory.lock above a backup, private directory data streams, long retirement paths, Unicode names, token elevation and inherited denial of file access. The lock check still rejects a real lock file. Retirement preserves unrecognized streams and uses extended paths for the private staging directory.

The follow-up review covered the two independent rename failures during Windows retirement. If the lock cannot move, return the database without overwriting a new file. If the original directory cannot be removed, restore both names only while its lock is held and the directory is private and empty. Otherwise preserve the staged files for inspection and report an uncertain outcome. Two reviewers found no further problems in that patch under the assumed no-overwrite rename semantics. Check the native job for the retirement test results.

The final review of the ancestor junction check and long-path test returned no further findings. An extracted source tree passed the offline debug suite in a build directory with a space in its name. The local dependencies passed advisory, source and license policy checks. Inventory checks passed for the Mac and Windows dependency graphs. The [public source repository](https://github.com/saroar/ZeroAgentMemory) accepts [private vulnerability reports](SECURITY.md). Confirm the reporting process, hosted results and signing identities before distributing binaries. See the [remaining checks](RELEASE.md#before-distribution).

Keep existing candidate files intact. Use disposable synthetic data. The [license](LICENSE) permits redistribution. The [project owner](GOVERNANCE.md) approves official releases.
