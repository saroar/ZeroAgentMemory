from __future__ import annotations

import copy
import shlex
import unittest
from pathlib import PurePosixPath, PureWindowsPath

import client_hooks as hooks

CMD = "'/dir with spaces/automation/memory.sh' codex"
OLD = "'/old dir/automation/memory.sh' codex"
PYTHON = PurePosixPath("/usr/bin/python3")


def handler(cmd=CMD, **extra):
    return {"type": "command", "command": cmd, "timeout": 8, **extra}


def group(*handlers, **extra):
    return {**extra, "hooks": list(handlers)}


def config(*groups):
    return {"hooks": {event: copy.deepcopy(list(groups)) for event in hooks.EVENTS}}


class CommandTests(unittest.TestCase):
    def test_posix(self):
        path = PurePosixPath("/dir with spaces/automation")
        self.assertEqual(hooks.command("codex", PYTHON, path, windows=False), CMD)
        tricky = hooks.command("claude", PYTHON, PurePosixPath("/it's $HOME"), windows=False)
        self.assertEqual(shlex.split(tricky), ["/it's $HOME/memory.sh", "claude"])

    def test_windows(self):
        python = PureWindowsPath("C:\\Program Files (x86)\\Py\\python.exe")
        automation = PureWindowsPath("C:\\Users\\Zo\u00eb\\automation")
        self.assertEqual(
            hooks.command("claude", python, automation, windows=True),
            '"C:/Program Files (x86)/Py/python.exe" -I -B -S '
            '"C:/Users/Zo\u00eb/automation/memory.py" claude')

    def test_rejects_unsafe_input(self):
        good = "C:/ok"
        bad_paths = [f"C:/a{char}b" for char in '%$`!^&|;"\r\n']
        for bad in bad_paths + ["rel", "C:rel", "/rooted", "//server/share/x"]:
            for python, automation in ((bad, good), (good, bad)):
                with self.subTest(python=python, automation=automation):
                    with self.assertRaises(ValueError):
                        hooks.command("codex", PureWindowsPath(python),
                                      PureWindowsPath(automation), windows=True)
        for bad in ("rel", "/a\nb", "/a\rb", "/a\0b"):
            with self.subTest(path=bad), self.assertRaises(ValueError):
                hooks.command("codex", PYTHON, PurePosixPath(bad), windows=False)
        for client in ("other", "codex\n", ""):
            with self.subTest(client=client), self.assertRaises(ValueError):
                hooks.command(client, PYTHON, PurePosixPath("/ok"), windows=False)


class ReadSettingsTests(unittest.TestCase):
    def test_valid(self):
        self.assertEqual(hooks.read_settings(None), {})
        self.assertEqual(hooks.read_settings(b'\xef\xbb\xbf{"a": [1.5, null]}'), {"a": [1.5, None]})

    def test_invalid_is_fixed_error_without_data(self):
        cases = (b"", b"[]", b"null", b'{"secret"', b'{"secret": "\xff"}', "{}",
                 b'{"secret":1,"secret":2}', b'{"o":{"secret":1,"secret":2}}',
                 b'{"secret":NaN}', b'{"secret":-Infinity}', b'{"secret":1e999}',
                 b'{"secret":' + b"[" * 100_000)
        for number, raw in enumerate(cases):
            with self.subTest(case=number):
                with self.assertRaises(ValueError) as caught:
                    hooks.read_settings(raw)
                self.assertNotIn("secret", str(caught.exception))
                self.assertIsNone(caught.exception.__context__)


class ReconcileTests(unittest.TestCase):
    def on(self, settings, **options):
        return hooks.reconcile(settings, CMD, enabled=True, **options)

    def off(self, settings, **options):
        return hooks.reconcile(settings, CMD, enabled=False, **options)

    def test_install_is_idempotent_and_reversible(self):
        for original in ({}, {"model": "x", "hooks": {"PreToolUse": "not validated"}}):
            with self.subTest(original=original):
                before = copy.deepcopy(original)
                result = self.on(original)
                for event in hooks.EVENTS:
                    self.assertEqual(result["hooks"][event], [group(handler())])
                self.assertTrue(hooks.installed(result, CMD))
                self.assertFalse(hooks.installed(original, CMD))
                self.assertEqual(self.on(result), result)
                self.assertEqual(self.off(result), before)
                self.assertEqual(self.off(original), before)
                self.assertEqual(original, before)

    def test_preserves_siblings_and_existing_fields(self):
        other = group(handler("echo b"), matcher="startup")
        current = config(group(handler("echo a"), handler(timeout=20), note="keep"), other)
        self.assertEqual(self.on(current), current)
        self.assertEqual(self.off(current), config(group(handler("echo a"), note="keep"), other))

    def test_only_exact_commands_are_managed(self):
        similar = config(group(handler(CMD + " --extra"), handler("echo " + CMD), handler(OLD)))
        self.assertEqual(self.off(similar), similar)
        self.assertEqual(self.on(similar)["hooks"]["Stop"],
                         similar["hooks"]["Stop"] + [group(handler())])

    def test_previous_command_migrates_in_place(self):
        first, last = group(handler("echo a")), group(handler("echo b"))
        old = config(first, group(handler(OLD, timeout=20)), last)
        self.assertEqual(self.on(old, previous=OLD), config(first, group(handler(timeout=20)), last))
        both = config(group(handler(OLD)), group(handler()))
        self.assertEqual(self.on(both, previous=OLD), config(group(), group(handler())))
        self.assertEqual(self.off(both, previous=OLD), {})

    def test_toggle_keeps_later_group_indices(self):
        later = group(handler("echo b"))
        start = config(group(handler()), later)
        self.assertEqual(self.off(start), config(group(), later))
        self.assertEqual(self.on(self.off(start)), start)

    def test_repairs_duplicates_and_rejects_restricted_handlers(self):
        self.assertEqual(self.on(config(group(handler(), handler()))), config(group(handler())))
        broken = (group(handler(), matcher="startup"),
                  group(handler(**{"if": "x"})), group(handler(**{"async": True})),
                  group({**handler(), "type": "prompt"}))
        for item in broken:
            with self.subTest(item=item):
                self.assertFalse(hooks.installed(config(item), CMD))
                self.assertRaises(ValueError, self.on, config(item))
        self.assertTrue(hooks.installed(config(group(handler(), matcher="*")), CMD))
        partial = config(group(handler()))
        del partial["hooks"]["Stop"]
        self.assertFalse(hooks.installed(partial, CMD))

    def test_disable_all_hooks_is_respected(self):
        disabled = {"disableAllHooks": True, **config(group(handler()))}
        with self.assertRaises(ValueError):
            self.on(disabled)
        self.assertEqual(self.off(disabled), {"disableAllHooks": True})

    def test_rejects_malformed_shapes_and_commands(self):
        stops = ({}, [1], [{}], [{"hooks": {}}], [{"hooks": [1]}])
        for bad in ([], {"hooks": None}, {"hooks": []}, *({"hooks": {"Stop": s}} for s in stops)):
            for action in (self.on, self.off, lambda value: hooks.installed(value, CMD)):
                with self.subTest(bad=bad), self.assertRaises(ValueError):
                    action(bad)
        for bad in ("", " ", "a\nb", "a\rb", 1):
            with self.subTest(command=bad):
                with self.assertRaises(ValueError):
                    hooks.reconcile({}, bad, enabled=True)
                with self.assertRaises(ValueError):
                    self.off({}, previous=bad)


if __name__ == "__main__":
    unittest.main()
