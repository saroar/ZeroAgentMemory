# Third-party inventory

Run the [notices script](scripts/notices.py) on the intended build host with Python 3.11 or later, the pinned Rust toolchain and a complete local Cargo registry cache. From the repository root, choose a **new directory outside the checkout**. The parent must already exist and be trusted.

```sh
root="$(pwd -P)"
out="$(mktemp -d)/notices"
python3 -B "$root/scripts/notices.py" "$out"
python3 -B "$root/scripts/notices.py" --check "$out"
```

For cross builds, add the same `--target` Rust target triple to both commands. The reports identify the generation host and the requested target. They include [Unicode License v3](LICENSE-UNICODE) alongside the original crate notices.

The script uses locked, offline Cargo commands. It checks every cached registry archive against [Cargo.lock](Cargo.lock) before reading notices. It creates a private directory and refuses to replace existing reports. `--check` regenerates both reports in memory, compares their bytes and prints SHA-256 digests.

- **SBOM.cdx.json** contains the CycloneDX 1.5 source graph across all targets. Registry hashes cover the original `.crate` archives. SQLite has its own entry and a hash of the bundled C amalgamation. Workspace components have local identifiers. The legacy `MIT/Apache-2.0` spelling is normalized to `MIT OR Apache-2.0`.
- **THIRD_PARTY_NOTICES.txt** indexes the original license declarations and included files by package and version. Identical texts appear once. The SQLite dedication comes from the source header. Check the review notes, including nested notices and generated Unicode data, before distribution.

The `zam:usage` property records the first matching group in `cargo tree --workspace` with default features.

| Group | Included packages |
| --- | --- |
| normal | Target normal edges excluding procedural macros |
| build-only | Additional target packages on build or procedural macro paths |
| dev-only | Additional target packages when development edges are included |
| other-target | Additional packages with `--target all` |
| metadata-only | Remaining locked entries in Cargo metadata |

Workspace crates and native SQLite have separate labels. Repeat on each build host after dependency changes. The reports cover the locked source inputs. They cannot establish which code was linked, detect every embedded attribution, or settle redistribution terms. Review the [dependency policy](DEPENDENCIES.md) and include approved notices alongside release artifacts.
