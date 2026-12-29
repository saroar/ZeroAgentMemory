"""Exercise packaging checks with synthetic headers and the reviewed source list."""
from hashlib import sha256
from pathlib import Path
import stat
from struct import pack_into
import tempfile
import unittest
from zipfile import ZipFile

import package


def elf(*, kind=2, cpu=183, second=0):
    data = bytearray(256)
    data[:7] = b"\x7fELF\x02\x01\x01"
    pack_into("<HHIQQ", data, 16, kind, cpu, 1, 0x4010, 64)
    pack_into("<HHH", data, 52, 64, 56, 2)
    pack_into("<IIQQQQQQ", data, 64, 1, 5, 0, 0x4000, 0, 256, 256, 4096)
    pack_into("<I", data, 120, second)
    return bytes(data)


def pe(*, cpu=0x8664, flags=0x22, subsystem=3, entry=0x1010, attrs=0x60000020):
    data = bytearray(1024)
    data[:2] = b"MZ"
    pack_into("<I", data, 60, 128)
    pack_into("<4sHH12xHH", data, 128, b"PE\0\0", cpu, 1, 240, flags)
    pack_into("<H14xI48xH", data, 152, 0x20B, entry, subsystem)
    pack_into("<IIII12xI", data, 400, 512, 0x1000, 512, 512, attrs)
    return bytes(data)


class Packaging(unittest.TestCase):
    def test_windows_console_only(self):
        self.assertTrue(package.windows_console(pe()))
        for body in (pe()[:63], pe()[:151], pe()[:396], pe()[:-1], pe(flags=0x2002),
                     pe(flags=0), pe(cpu=0xaa64), pe(subsystem=2), pe(attrs=0),
                     pe(entry=0), pe(entry=0x1200), elf()):
            self.assertFalse(package.windows_console(body))
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder).resolve() / "zeroagentmemory.exe"
            path.write_bytes(pe())
            digest = sha256(pe()).hexdigest()
            for target in package.WINDOWS:
                self.assertEqual(package.binary(path, target, digest), pe())
            with self.assertRaises(ValueError):
                package.binary(path, "x86_64-apple-darwin", digest)
            self.assertEqual(stat.S_IMODE(package.file_mode(path.name)), 0o755)

    def test_only_static_executables_for_the_selected_machine(self):
        for cpu in (183, 62):
            self.assertTrue(package.static_linux(elf(cpu=cpu), cpu))
        for data in (elf(cpu=62), elf(kind=3), elf(second=2), elf(second=3),
                     elf()[:60], elf()[:164], elf()[:-1]):
            self.assertFalse(package.static_linux(data, 183))

    def test_archive_round_trip_and_permissions(self):
        files = package.sources()
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            executable = root / "example"
            executable.write_bytes(elf())
            target = "aarch64-unknown-linux-musl"
            with self.assertRaises(ValueError):
                package.binary(executable, target, "0" * 64)
            files["zeroagentmemory"] = package.binary(executable, target, sha256(elf()).hexdigest())
            package.archive(root, "first", files)
            package.archive(root, "second", files)
            self.assertEqual((root / "first.zip").read_bytes(), (root / "second.zip").read_bytes())
            with ZipFile(root / "first.zip") as archive:
                self.assertIsNone(archive.testzip())
                runnable = {entry.filename for entry in archive.infolist()
                            if stat.S_IMODE(entry.external_attr >> 16) & 0o111}
                self.assertEqual(runnable, {"ZeroAgentMemory/scripts/debug.sh",
                                            "ZeroAgentMemory/scripts/release.sh",
                                            "ZeroAgentMemory/viewer/dashboard.sh",
                                            "ZeroAgentMemory/zeroagentmemory"})


if __name__ == "__main__":
    unittest.main()
