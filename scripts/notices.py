"""Build a source inventory and notices from the pinned, offline Cargo cache."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import tarfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
NOTICE = re.compile(r"((UN)?LICEN[CS]E|COPYRIGHT|COPYING|NOTICE|AUTHORS)([._-]|$)", re.I)
SQLITE = "sqlite3/sqlite3.c"


def run(*command):
    return subprocess.run(command, cwd=ROOT, capture_output=True, check=True, text=True).stdout


def cargo(subcommand, *args):
    return run("cargo", subcommand, "--manifest-path", str(ROOT / "Cargo.toml"),
               "--locked", "--offline", "--color", "never", *args)


def key(pkg):
    return f"{pkg['name']} v{pkg['version']}"


def usage(host):
    """Assign the first matching role. Proc macros and their edges are build inputs."""
    roles = {}
    for target, edges, role in [
        (host, "normal,no-proc-macro", "normal"),
        (host, "normal,build", "build-only"),
        (host, "normal,build,dev", "dev-only"),
        ("all", "normal,build,dev", "other-target"),
    ]:
        tree = cargo("tree", "--workspace", "--prefix", "none", "--format", "{p}",
                     "--target", target, "--edges", edges)
        for line in tree.splitlines():
            if line.strip():
                roles.setdefault(" ".join(line.split()[:2]), role)
    return roles


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read_archive(pkg, checksum):
    """Read the exact locked package, without extracting anything into the filesystem."""
    directory = Path(pkg["manifest_path"]).parent
    cache = directory.parents[2] / "cache" / directory.parent.name
    data = (cache / (directory.name + ".crate")).read_bytes()
    if digest(data) != checksum:
        raise ValueError(f"{key(pkg)} archive does not match Cargo.lock")
    texts = {}
    native = None
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for member in archive:
            path = PurePosixPath(member.name).relative_to(directory.name)
            sqlite = pkg["name"] == "libsqlite3-sys" and str(path) == SQLITE
            if not (sqlite or NOTICE.match(path.name) or str(path) == pkg["license_file"]):
                continue
            if not member.isfile() or ".." in path.parts or str(path) in texts:
                raise ValueError(f"{key(pkg)} has an unexpected notice entry")
            content = archive.extractfile(member).read()
            if sqlite:
                native = content
            else:
                texts[str(path)] = content.decode("utf-8")
    if not texts or not all(text.strip() for text in texts.values()):
        raise ValueError(f"{key(pkg)} has missing or empty license material")
    return texts, native


def sha256(checksum):
    return [{"alg": "SHA-256", "content": checksum}]


def native_sqlite(source):
    if not source:
        raise ValueError("Missing SQLite amalgamation")
    version = re.search(rb'^#define SQLITE_VERSION\s+"([\d.]+)"', source, re.M)
    notice = re.search(rb"\*\* The author disclaims copyright.*?(?=\n\*{6,})", source, re.S)
    if not version or not notice:
        raise ValueError("Review the SQLite version and source notice")
    component = {
        "type": "library", "name": "SQLite", "version": version[1].decode(),
        "bom-ref": "native:sqlite", "hashes": sha256(digest(source)),
        "licenses": [{"license": {"name": "SQLite public domain dedication"}}],
        "properties": [{"name": "zam:usage", "value": "bundled-native"},
                       {"name": "zam:source", "value": "libsqlite3-sys/" + SQLITE}],
    }
    return component, notice[0].decode()


def generate(target: str | None = None) -> dict[str, bytes]:
    data = json.loads(cargo("metadata", "--format-version", "1"))
    host = re.search(r"^host: (\S+)$", run("rustc", "-vV"), re.M)[1]
    target = target or host
    if target not in run("rustc", "--print", "target-list").splitlines():
        raise ValueError("Choose a supported Rust target triple")
    roles = usage(target)
    raw = (ROOT / "Cargo.lock").read_bytes()
    locked = tomllib.loads(raw.decode())["package"]
    packages = sorted(data["packages"], key=key)
    checksums = {key(p): p.get("checksum") for p in locked}
    if (len(checksums) != len(locked) or sorted(checksums) != list(map(key, packages))
            or not roles.keys() <= checksums.keys()):
        raise ValueError("Cargo metadata, lockfile and dependency tree disagree")

    root = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]
    metadata = {
        "component": {"type": "application", "name": "ZeroAgentMemory", "bom-ref": "workspace",
                      "version": root["version"], "licenses": [{"expression": root["license"]}]},
        "properties": [{"name": "zam:host", "value": host},
                       {"name": "zam:target", "value": target},
                       {"name": "zam:Cargo.lock:sha256", "value": digest(raw)}],
    }
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    references, components, index, sources, reviews = {}, [], [], {}, []
    edges = {}
    bundled = []

    for p in packages:
        label, name, version = key(p), p["name"], p["version"]
        local = p["id"] in data["workspace_members"]
        if p["source"] != (None if local else REGISTRY) or not p["license"]:
            raise ValueError(f"{label} needs source or license review")
        ref = ("workspace:" if local else "pkg:cargo/") + name + "@" + version
        references[p["id"]] = ref
        role = "workspace" if local else roles.get(label, "metadata-only")
        license_expr = p["license"].replace("MIT/Apache-2.0", "MIT OR Apache-2.0")
        component = {
            "type": "application" if name == "memory-cli" else "library",
            "bom-ref": ref, "name": name, "version": version,
            "licenses": [{"expression": license_expr}],
            "properties": [{"name": "zam:usage", "value": role}],
        }
        components.append(component)
        if local:
            continue
        component.update(purl=ref, hashes=sha256(checksums[label]))
        texts, native = read_archive(p, checksums[label])
        index.append(f"\n{label}  [{role}]  {p['license']}")
        for path, text in sorted(texts.items()):
            sources.setdefault(text, len(sources) + 1)
            index.append(f"  {path}  ->  Text {sources[text]}")
        if name == "libsqlite3-sys":
            if "bundled" not in nodes[p["id"]]["features"]:
                raise ValueError("Review SQLite build configuration")
            sqlite, text = native_sqlite(native)
            bundled.append(ref)
            components.append(sqlite)
            sources.setdefault(text, len(sources) + 1)
            index.append(f"  SQLite {sqlite['version']}  {SQLITE} (excerpt)  ->  Text {sources[text]}")
        if name == "unicode-general-category" and not any("UNICODE" in s for s in texts):
            reviews.append(f"{label} ships generated tables without a separate Unicode license file.")
        if "AUTHORS" in texts:
            reviews.append(f"{label} includes licensing and copyright information in AUTHORS.")
        for path in sorted(texts):
            if "/" in path:
                reviews.append(f"{label} includes a nested notice in {path}.")

    edges["workspace"] = sorted(references[i] for i in data["workspace_members"])
    for node in nodes.values():
        edges[references[node["id"]]] = sorted({references[i] for i in node["dependencies"]})
    if len(bundled) != 1:
        raise ValueError("Expected one bundled SQLite source")
    edges[bundled[0]].append("native:sqlite")
    edges["native:sqlite"] = []
    bom = {
        "bomFormat": "CycloneDX", "specVersion": "1.5", "version": 1,
        "metadata": metadata, "components": components,
        "dependencies": [{"ref": ref, "dependsOn": deps} for ref, deps in sorted(edges.items())],
    }
    unicode_notice = (ROOT / "LICENSE-UNICODE").read_bytes()
    if digest(unicode_notice) != "e7a93b009565cfce55919a381437ac4db883e9da2126fa28b91d12732bc53d96":
        raise ValueError("Check the supplemental Unicode notice against the publisher")
    lines = ["ZeroAgentMemory third-party notices", f"Cargo host {host}", f"Target {target}",
             "All locked registry packages, including build tools and inactive dependencies.",
             "The index retains declared license alternatives. Identical texts appear once.",
             "\nReview notes", *reviews,
             "\nSupplemental Unicode data attribution for unicode-general-category,",
             "regex-syntax, regex-automata, unicode-ident, unicode-normalization",
             "and SQLite case-folding tables. Source https://www.unicode.org/license.txt",
             unicode_notice.decode("utf-8"), "\nIndex", *index]
    for text, number in sources.items():
        lines.append(f"\n===== Text {number} =====\n{text}")
    return {"SBOM.cdx.json": (json.dumps(bom, indent=2, sort_keys=True) + "\n").encode(),
            "THIRD_PARTY_NOTICES.txt": ("\n".join(lines) + "\n").encode()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="New directory outside the repository")
    parser.add_argument("--target", help="Rust target triple for the dependency roles")
    parser.add_argument("--check", action="store_true", help="Compare existing reports without writing")
    args = parser.parse_args()
    folder = args.directory
    if not folder.is_absolute() or folder.resolve().is_relative_to(ROOT):
        parser.error("Choose an absolute path outside the repository")
    os.umask(0o077)
    reports = generate(args.target)
    for private in (ROOT, Path.home()):
        if any(os.fsencode(private) in content for content in reports.values()):
            parser.error("A private path appears in the source materials")
    if not args.check:
        folder.mkdir(mode=0o700)
    for name, content in reports.items():
        path = folder / name
        if args.check:
            if path.read_bytes() != content:
                parser.error(f"{name} differs from regenerated content")
        else:
            with path.open("xb") as file:
                file.write(content)
        print(digest(content), name)


if __name__ == "__main__":
    try:
        main()
    except FileExistsError:
        raise SystemExit("Output already exists. Choose a new directory or use --check.")
    except (OSError, tarfile.TarError, subprocess.CalledProcessError):
        raise SystemExit("Check the installed toolchain, offline Cargo cache and report directory.")
