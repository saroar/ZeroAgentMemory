"""On-demand, single-user loopback viewer. Run with Python 3.11+ in isolated mode."""
from __future__ import annotations

import argparse
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import secrets
import sys
import threading
import time
import webbrowser

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from backend import Backend, Problem, private_mkdir
import setup_manager

ASSETS = {"/": ("index.html", "text/html"), "/style.css": ("style.css", "text/css"),
          "/setup.js": ("setup.js", "text/javascript"),
          "/app.js": ("app.js", "text/javascript"), "/graph.js": ("graph.js", "text/javascript")}
CSP = ("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; "
       "connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; "
       "object-src 'none'; worker-src 'none'")
CLIENT = re.compile(r"[a-f0-9]{32}")
START_TIMEOUT, CLIENT_TIMEOUT, CLOSE_DELAY = 75, 150, 3


class Dashboard(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = False

    def __init__(self, backend):
        self.backend = backend
        self.serial = threading.Lock()
        self.state = threading.Lock()
        self.token = secrets.token_urlsafe(32)
        self.clients = {}
        self.deadline = time.monotonic() + START_TIMEOUT
        self.done = False
        self.active = 0
        super().__init__(("127.0.0.1", 0), Handler)
        self.host = "127.0.0.1:" + str(self.server_port)
        self.origin = "http://" + self.host
        self.url = self.origin + "/#" + self.token
        self.timeout = 0.4

    def track(self, op, client):
        with self.state:
            now = time.monotonic()
            if self.done:
                return False
            if op == "quit":
                self.done = True
            elif op == "leave":
                self.clients.pop(client, None)
                if not self.clients:
                    self.deadline = now + CLOSE_DELAY
            elif op == "join" or client in self.clients:
                self.clients[client] = now + CLIENT_TIMEOUT
                self.deadline = now
            else:
                return False
        return True

    def run(self):
        while True:
            with self.state:
                now = time.monotonic()
                self.clients = {k:v for k,v in self.clients.items() if v > now}
                if not self.active and (self.done or not self.clients and now >= self.deadline):
                    return
            self.handle_request()


class Handler(BaseHTTPRequestHandler):
    server: Dashboard

    def setup(self):
        super().setup()
        self.connection.settimeout(8)

    def log_message(self, *_):
        # Never log URLs, project contents, request headers or capability values.
        pass

    def send_data(self, code, payload, kind="application/json"):
        self.send_response(code)
        self.send_header("Content-Type", kind + "; charset=utf-8")
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Security-Policy", CSP)
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("X-Frame-Options", "DENY")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(payload)

    def respond(self, obj, status=200):
        self.send_data(status, json.dumps(obj, ensure_ascii=True, allow_nan=False).encode())

    def do_GET(self):
        if self.headers.get_all("Host") != [self.server.host] or self.path not in ASSETS:
            return self.respond({}, 404)
        name, kind = ASSETS[self.path]
        self.send_data(200, (HERE / name).read_bytes(), kind)

    def do_POST(self):
        s = self.server
        key = self.headers.get("Authorization", "")
        if (self.path != "/api" or self.headers.get_all("Host") != [s.host]
                or self.headers.get_all("Origin") != [s.origin]
                or self.headers.get_content_type() != "application/json"
                or self.headers.get("Sec-Fetch-Site", "same-origin") != "same-origin"
                or not key.isascii() or not hmac.compare_digest(key, "Bearer " + s.token)):
            return self.respond({"error":"Open the dashboard from the launcher."}, 403)
        sizes = self.headers.get_all("Content-Length", [])
        if (len(sizes) != 1 or not re.fullmatch(r"[0-9]{1,6}", sizes[0])
                or int(sizes[0]) > 131072 or "Transfer-Encoding" in self.headers):
            return self.respond({"error":"Invalid request size."}, 400)
        try:
            body = json.loads(self.rfile.read(int(sizes[0])).decode("utf-8"))
            if not isinstance(body, dict):
                raise ValueError
            client = body.pop("client")
            op = body["op"]
            if not isinstance(op, str) or not CLIENT.fullmatch(client):
                raise ValueError
        except (KeyError, TypeError, ValueError, RecursionError):
            return self.respond({"error":"Invalid viewer request."}, 400)
        if not s.track(op, client):
            return self.respond({"error":"This viewer session ended."}, 410)
        if op in ("join", "pulse", "leave", "quit"):
            return self.respond({"ok":True})
        with s.state:
            s.active += 1
        try:
            with s.serial:
                result = s.backend.call(body)
            self.respond(result)
        except Problem as exc:
            self.respond({"error":str(exc)}, 400)
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception:
            self.respond({"error":"Operation failed. Refresh to check the latest project state."}, 500)
        finally:
            with s.state:
                s.active -= 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    home = Path.home().resolve()
    base = setup_manager.location(home)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--setup", action="store_true", help="Open the setup wizard")
    group.add_argument("--config", type=Path, help="Preview a portable JSON setup file")
    group.add_argument("--show-config", action="store_true", help="Print portable setup choices")
    parser.add_argument("--apply", action="store_true", help="Apply --config and exit")
    parser.add_argument("--keep-recording", action="store_true", help="Acknowledge existing recording settings")
    parser.add_argument("--home", type=Path, default=base)
    parser.add_argument("--developer", type=Path)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--store", type=Path, help="Bind an existing CLI store instead of discovery")
    parser.add_argument("--workspace")
    parser.add_argument("--project")
    parser.add_argument("--no-open", action="store_true", help="Print a private launch URL instead")
    args = parser.parse_args()
    args.home = args.home.expanduser().absolute()
    if args.apply and not args.config or args.keep_recording and not args.apply:
        parser.error("--apply requires --config. --keep-recording requires --apply.")
    account = home if args.home == base and args.developer is None and not args.store else None
    if not account and (args.config or args.setup or args.show_config):
        parser.error("Setup requires the default data home. Choose the projects folder in setup.")
    if args.home.resolve() != args.home:
        parser.error("Use a private data directory without links.")
    exe = args.binary or args.home / "bin" / setup_manager.EXE
    if not args.binary and not exe.exists() and (HERE.parent / setup_manager.EXE).is_file():
        exe = HERE.parent / setup_manager.EXE
    if not args.show_config and (not args.config or args.apply) and (
            not exe.is_absolute() or not exe.is_file() or not os.access(exe, os.X_OK)):
        parser.error("Pass --binary with an absolute path to the release executable.")
    manual = None
    if any((args.store, args.workspace, args.project)):
        if not (args.store and args.store.is_absolute() and args.workspace and args.project):
            parser.error("Supply --store ABSOLUTE_PATH, --workspace and --project together.")
        manual = args.store, args.workspace, args.project
    if not manual and args.developer is not None and not args.developer.is_dir():
        parser.error("Choose --developer or provide an existing --store with its labels.")
    os.umask(0o077)
    if args.home.is_symlink() or (args.home.exists() and not args.home.is_dir()):
        parser.error("Use a private data directory.")
    if not args.show_config and (not args.config or args.apply):
        try:
            args.home.parent.mkdir(parents=True, mode=0o700, exist_ok=True)
            if not args.home.exists():
                private_mkdir(args.home)
        except OSError:
            parser.error("Cannot create the private application folder.")
    if args.home.exists() and os.name != 'nt' and (args.home.stat().st_uid != os.getuid() or args.home.stat().st_mode & 0o077):
        parser.error("Use a private --home directory owned by your account.")
    try:
        installed = setup_manager.saved(base) if account else None
        repair = False
        root = args.developer or home / "Developer"
        if account:
            try:
                root = setup_manager.project_root(home, base, installed or setup_manager.DEFAULT)
            except (Problem, OSError):
                repair = True
                root = base
        backend = Backend(exe, args.home, root.absolute(), manual, account=account)
        if account:
            backend.setup = setup_manager.Setup(backend, force=args.setup or repair)
            backend.setup.repair = repair
        if args.show_config:
            print(json.dumps(installed or backend.setup.status()["config"], indent=2))
            return
        if args.config:
            with args.config.open("rb") as source:
                data = source.read(8193)
            if len(data) > 8192:
                parser.error("Choose a small JSON file with setup choices only.")
            config = setup_manager.parse(data)
            setup_manager.project_root(home, base, config)
            if not args.apply:
                print(json.dumps(config, indent=2))
                print("Preview only. Add --apply to update local hooks. Changing folders resets default recording to off.")
                return
            result = backend.setup.apply(config, acknowledge=args.keep_recording)
            print("Updated", result["updated"], "files. Project recording choices are unchanged.")
            if result["moved"]:
                print("Default recording is off for the new folder.")
            if "codex" in config["clients"]:
                print("In Codex, open /hooks to review and trust the three commands.")
            print("Restart enabled clients and start a fresh session in a project folder.")
            return
        with Dashboard(backend) as server:
            if args.no_open or not webbrowser.open(server.url, new=2):
                print(server.url, flush=True)
            else:
                print("ZeroAgentMemory is open. Close the dashboard tab or choose Quit to stop.", flush=True)
            server.run()
    except KeyboardInterrupt:
        pass
    except Problem as exc:
        parser.error(str(exc))
    except (OSError, ValueError):
        parser.error("Check the configuration file, binary and local file permissions.")


if __name__ == "__main__":
    main()
