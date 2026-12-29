"""Integration checks with synthetic data. Set ZAM_BINARY to an absolute release binary."""
import http.client
import json
import os
from pathlib import Path
import threading
import time
import unittest
from unittest.mock import patch

import dashboard
from backend import Backend, Problem, UNSAFE, _explain, private_mkdir
from test_support import access, scratch


class ViewerTests(unittest.TestCase):
    def setUp(self):
        base = self.enterContext(scratch("v-"))
        self.home = base / "private"
        private_mkdir(self.home)
        self.root = base / "Developer"
        for name in ("ZeroAgentMemory", "Other folder/child/.git"):
            (self.root / name).mkdir(parents=True)
        self.binary = Path(os.environ["ZAM_BINARY"])
        self.b = Backend(self.binary, self.home, self.root)
        self.projects = self.b.call({"op":"projects"})["projects"]
        self.key = self.projects[0]["key"]
        self.draft = dict(title="Cache lifetime", content="Keep data local for fast search.",
                          type="implementation_decision", tags=["cache","database"], importance=64)

    def call(self, op, **args):
        return self.b.call({"op":op, "key":self.key, **args})

    @unittest.skipUnless(os.name == "nt", "Windows access lists")
    def test_new_windows_folders_have_explicit_owner(self):
        for path in (self.home, self.b._make_folder("backups")):
            info = access(path)
            self.assertEqual(info.owner, info.user)
            self.assertTrue(info.protected)
            self.assertEqual({rule.sid for rule in info.rules},
                             {info.user, "S-1-5-18", "S-1-5-32-544"})

    def test_engine_creates_the_store_directory(self):
        target = self.b._target(self.key)
        original = self.b._cli
        def verify(target, *args, **kwargs):
            if args[0] == "init":
                self.assertFalse(target.store.exists())
            return original(target, *args, **kwargs)
        with patch.object(self.b, "_cli", side_effect=verify):
            self.call("save", draft=self.draft)
        self.assertTrue(target.store.is_dir())
        self.assertEqual(_explain(b'{"code":"unsafe_path"}'), UNSAFE)

    def test_isolation(self):
        self.assertEqual(len({p["key"] for p in self.projects}), 3)
        self.assertFalse(self.call("status")["exists"])
        self.assertFalse((self.home/"projects").exists())
        self.assertRaises(Problem, self.call, "list", key="../cache")
        self.assertRaises(Problem, self.call, "save", draft={**self.draft, "tags":["zam-auto-v1"]})
        self.assertRaises(Problem, self.call, "archive", enabled=True)
        self.assertRaises(Problem, self.call, "conversation", id="../unrelated")
        self.assertFalse((self.home/"archives").exists())
        rec = self.call("save", draft=self.draft)
        for p in self.projects[1:]:
            self.assertFalse(self.call("list",key=p["key"])["items"])
            self.assertRaises(Problem, self.call, "inspect", key=p["key"], id=rec["id"])
        manual = Backend(self.binary, self.home, self.root,
                         (self.home/"projects"/self.key, "developer", self.key))
        self.assertEqual(len(manual.call({"op":"projects"})["projects"]), 1)
        status=manual.call({"op":"status","key":"manual"})
        self.assertEqual(status["stats"]["total"],1)
        self.assertIsNone(status["archive"])
        self.assertFalse(status["archiveAvailable"])

    def test_isolated_developer_roots(self):
        other = self.root.parent / "other-root"
        (other / "ZeroAgentMemory").mkdir(parents=True)
        self.call("save",draft=self.draft)
        rows = Backend(self.binary,self.home,other).call({"op":"projects"})["projects"]
        self.assertEqual(len(rows),1)
        self.assertNotEqual(rows[0]["key"],self.key)
        self.assertFalse(rows[0]["exists"])

    def test_default_root_excludes_unmatched_stores(self):
        other = self.root.parent / "custom"
        (other / "ZeroAgentMemory").mkdir(parents=True)
        with patch.object(Path,"home",return_value=self.root.parent):
            custom = Backend(self.binary, self.home, other)
            key = custom.call({"op":"projects"})["projects"][0]["key"]
            custom.call({"op":"save","key":key,"draft":self.draft})
            rows = self.call("projects")["projects"]
            self.assertNotIn(key, {p["key"] for p in rows})
            self.assertRaises(Problem, self.call, "list", key=key)
            self.assertIsNone(next((p for p in rows if p["exists"]),None))

    def test_status_uncertainty(self):
        folder=self.home/"archives"/self.key
        folder.parent.mkdir(mode=0o700)
        folder.mkdir(mode=0o700)
        marker=folder/"enabled"
        marker.write_bytes(b"bad")
        marker.chmod(0o600)
        self.assertIsNone(self.call("status")["archive"])
        marker.write_bytes(b"1")
        self.assertTrue(self.call("status")["archive"])

    def test_revisions(self):
        rec = self.call("save", draft=self.draft)
        self.assertEqual(self.call("list",query="cache",tag="database")["items"][0]["id"],rec["id"])
        old = self.call("inspect", id=rec["id"])
        guard = dict(id=old["id"], revision=old["revision"], generation=old["generation"])
        self.call("update", **guard, draft={"content":"Updated the search cache."})
        latest = self.call("inspect", id=rec["id"])
        self.assertEqual(latest["importance"],64)
        self.assertEqual(latest["tags"],old["tags"])
        self.assertEqual(self.call("history",id=old["id"])["items"][0]["content"],old["content"])
        self.assertRaises(Problem,self.call,"update",**guard,draft={"title":"stale"})
        self.assertRaises(Problem,self.call,"delete",**guard,confirm="DELETE")
        self.assertRaises(Problem,self.call,"delete",id=rec["id"],revision=2)
        backup=self.call("backup")
        self.assertTrue(backup["ok"] and Path(backup["path"]).is_file())
        self.call("delete",id=rec["id"],revision=2,confirm="DELETE")
        self.assertEqual(self.call("status")["stats"]["total"],0)

    def test_archive(self):
        folder = self.home/"archives"/self.key
        folder.parent.mkdir(mode=0o700)
        folder.mkdir(mode=0o700)
        path = folder / ("a"*48 + ".jsonl")
        path.write_text(json.dumps(dict(role="user",text="Synthetic sample",other="omit"))+"\n")
        path.chmod(0o600)
        self.assertFalse(self.call("status")["archive"])
        row=self.call("conversations")["items"][0]
        msg=self.call("conversation",id=row["id"])["items"][0]
        self.assertEqual(msg["text"],"Synthetic sample")
        self.assertNotIn("other",msg)
        if os.name!="nt":
            path.chmod(0o644)
            self.assertRaises(Problem,self.call,"conversation",id=row["id"])
            self.assertFalse(self.call("conversations")["items"])

    @unittest.skipIf(os.name=="nt","symlink test requires privileges on Windows")
    def test_link(self):
        parent=self.home/"projects"
        parent.mkdir(mode=0o700)
        (parent/self.key).symlink_to(self.root)
        self.assertRaises(Problem,self.call,"status")
        self.assertRaises(Problem,self.call,"save",draft=self.draft)

    def test_private_launch(self):
        with patch.object(dashboard,"CLOSE_DELAY",0.15), dashboard.Dashboard(self.b) as server:
            server.timeout=0.03
            thread=threading.Thread(target=server.run,daemon=True)
            thread.start()
            def post(op, client="a"*32, **kwargs):
                c=http.client.HTTPConnection(*server.server_address,timeout=4)
                headers={"Host":server.host,"Origin":server.origin,"Authorization":"Bearer "+server.token,
                         "Content-Type":"application/json",**kwargs}
                c.request("POST","/api",json.dumps(dict(op=op,client=client)),headers)
                r=c.getresponse()
                r.read()
                c.close()
                return r.status
            self.assertEqual(post("join",Origin="https://example.com"),403)
            self.assertEqual(post("join",Host="example.com"),403)
            self.assertEqual(post("join",Authorization="Bearer invalid"),403)
            self.assertEqual(post("join"),200)
            self.assertEqual(post("projects"),200)
            self.assertEqual(post("join","b"*32),200)
            post("leave")
            time.sleep(.25)
            self.assertTrue(thread.is_alive())
            self.assertEqual(post("leave","b"*32),200)
            thread.join(2)
            self.assertFalse(thread.is_alive())


if __name__=="__main__":
    os.umask(0o077)
    unittest.main()
