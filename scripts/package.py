"""Package explicitly listed source files and optionally a tested executable. Never uploads."""
import argparse
from hashlib import sha256
import os
from pathlib import Path, PurePosixPath
import re
import stat
from struct import unpack_from
import tomllib
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

from notices import ROOT, generate

WINDOWS = ("x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu")
TARGETS = (*WINDOWS, "aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-unknown-linux-musl", "x86_64-unknown-linux-musl")


def sources() -> dict[str, bytes]:
    """Use a reviewed inventory even when packaging an extracted tree without Git."""
    inventory = ROOT / "scripts" / "source-files.txt"
    if inventory.resolve(strict=True) != inventory:
        raise ValueError("Source inventory must not be a link")
    files: dict[str, bytes] = {}
    for name in inventory.read_text(encoding="utf-8").splitlines():
        relative = PurePosixPath(name)
        if (relative.is_absolute() or ".." in relative.parts or str(relative) != name
                or not re.fullmatch(r"[a-zA-Z0-9._/-]+", name) or name in files):
            raise ValueError("Invalid source inventory")
        path = ROOT / relative
        if path.resolve(strict=True) != path or not path.is_file():
            raise ValueError("Expected a regular source file without links")
        files[name] = path.read_bytes()
    if "scripts/source-files.txt" not in files or files["scripts/source-files.txt"] != inventory.read_bytes():
        raise ValueError("Source inventory is missing or changed")
    for pattern in ("crates/**/*.rs", "crates/**/Cargo.toml", ".github/workflows/*.yml", "scripts/*.py", "scripts/*.sh", "scripts/*.ps1",
                    "viewer/**/*.py", "viewer/*.sh", "viewer/*.js", "viewer/*.css", "viewer/*.html", "viewer/*.example.json"):
        if any(path.relative_to(ROOT).as_posix() not in files for path in ROOT.glob(pattern)):
            raise ValueError("Review and update scripts/source-files.txt before packaging")
    return files


def static_linux(body: bytes, cpu: int) -> bool:
    """Accept the static ELF64 executables produced by the Linux build.

    Architecture alone would also accept shared libraries and binaries
    requiring a glibc loader. Record the toolchain separately for provenance.
    """
    if len(body) < 64 or body[:7] != b"\x7fELF\x02\x01\x01":
        return False
    kind, machine, version, entry, offset = unpack_from("<HHIQQ", body, 16)
    header_size, stride, count = unpack_from("<HHH", body, 52)
    if (kind, machine, version, header_size, stride) != (2, cpu, 1, 64, 56):
        return False
    if offset < header_size or offset + stride * count > len(body):
        return False
    executable = False
    for index in range(count):
        segment, flags, start, address, _, size, memory, _ = unpack_from(
            "<IIQQQQQQ", body, offset + index * stride
        )
        if segment in (2, 3):  # PT_DYNAMIC or PT_INTERP
            return False
        if segment == 1:  # PT_LOAD
            if size > memory or start + size > len(body):
                return False
            if flags & 1 and address <= entry < address + size:
                executable = True
    return executable


def windows_console(body: bytes) -> bool:
    """Check for a PE32+ x64 console executable with a file-backed entry point."""
    if len(body) < 64 or body[:2] != b"MZ":
        return False
    offset, = unpack_from("<I", body, 60)
    if offset < 64 or offset + 24 > len(body) or body[offset:offset + 4] != b"PE\0\0":
        return False
    cpu, count, size, flags = unpack_from("<HH12xHH", body, offset + 4)
    optional = offset + 24
    table = optional + size
    if (cpu != 0x8664 or flags & 0x2002 != 2 or size < 112
            or not 1 <= count <= 96 or table + count * 40 > len(body)):
        return False
    magic, entry, subsystem = unpack_from("<H14xI48xH", body, optional)
    if (magic, subsystem) != (0x20B, 3) or not entry:
        return False
    executable = False
    for index in range(count):
        virtual, address, length, start, attrs = unpack_from(
            "<IIII12xI", body, table + index * 40 + 8
        )
        if length and (start < table + count * 40 or start + length > len(body)):
            return False
        if attrs & 0x20000000 and address <= entry < address + min(length, virtual):
            executable = True
    return executable


def binary(path: Path, target: str, expected: str) -> bytes:
    if not path.is_absolute() or path.is_symlink() or not path.is_file():
        raise ValueError("Use an absolute path to the tested executable")
    body = path.read_bytes()
    if sha256(body).hexdigest() != expected:
        raise ValueError("Executable differs from the tested digest")
    if target not in TARGETS:
        raise ValueError("Unsupported target")
    if target in WINDOWS:
        valid = windows_console(body)
    elif target.endswith("-apple-darwin"):
        cpu = 0x0100000C if target.startswith("aarch64") else 0x01000007
        valid = len(body) >= 32 and unpack_from("<II4xI", body) == (0xFEEDFACF, cpu, 2)
    else:
        cpu = 183 if target.startswith("aarch64") else 62
        valid = static_linux(body, cpu)
    if not valid:
        raise ValueError("Executable format and target disagree")
    return body


def file_mode(relative: str) -> int:
    executable = relative in {"zeroagentmemory", "zeroagentmemory.exe", "scripts/debug.sh", "scripts/release.sh", "viewer/dashboard.sh"}
    return stat.S_IFREG | (0o755 if executable else 0o644)


def archive(out: Path, name: str, files: dict[str, bytes]) -> None:
    for body in files.values():
        paths = (str(ROOT), str(Path.home()) + os.sep)
        if any(value.encode(encoding) in body for path in paths
               for value in (path, path.replace("\\", "/"))
               for encoding in ("utf-8", "utf-16-le")):
            raise ValueError("Private path in packaging inputs. Check path remapping")
    dest = out / (name + ".zip")
    with ZipFile(dest, "x") as package:
        for relative, body in sorted(files.items()):
            entry = ZipInfo("ZeroAgentMemory/" + relative, (1980, 1, 1, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = file_mode(relative) << 16
            package.writestr(entry, body, compress_type=ZIP_DEFLATED, compresslevel=9)
    with ZipFile(dest) as package:
        if len(package.infolist()) != len(files) or any(
            package.read("ZeroAgentMemory/" + key) != body
            or package.getinfo("ZeroAgentMemory/" + key).external_attr >> 16 != file_mode(key)
            for key, body in files.items()
        ):
            raise ValueError("Read-back verification failed")
    print(sha256(dest.read_bytes()).hexdigest(), dest.name, sep="  ")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True, help="New directory outside the source tree")
    parser.add_argument("--target", choices=TARGETS)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--sha256", help="Digest of the executable that passed runtime checks")
    args = parser.parse_args()
    if not args.out.is_absolute() or args.out.resolve().is_relative_to(ROOT):
        parser.error("Choose an absolute output path outside the source tree")
    if any(v is not None for v in (args.binary, args.sha256, args.target)) and not all(
        (args.binary, args.sha256, args.target)
    ):
        parser.error("Supply --binary, --target and --sha256 together")
    files = sources()
    version = tomllib.loads(files["Cargo.toml"].decode())["workspace"]["package"]["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9.-]+)?", version):
        raise ValueError("Unexpected release version")
    suffix = "source"
    if args.target:
        suffix = args.target
        files["zeroagentmemory.exe" if args.target in WINDOWS else "zeroagentmemory"] = binary(args.binary, args.target, args.sha256)
        files.update(generate(args.target))
    os.umask(0o077)
    args.out.mkdir(mode=0o700)
    archive(args.out, f"ZeroAgentMemory-{version}-{suffix}", files)


if __name__ == "__main__":
    main()
