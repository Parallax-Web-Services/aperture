"""Run a two-slot Node site through a code edit, drain, rollback and broken release."""

import http.client
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from contextlib import ExitStack, closing
from http.server import ThreadingHTTPServer
from pathlib import Path

from static_site import wait_for
from streaming import BINARY, request, stop_server
from vhosts import gateway
from worker_drain import ControlOrigin, control_environment, worker

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from site_source import scan


SITE = """const http = require('node:http');
const fs = require('node:fs');
const version = () => fs.readFileSync('/app/release.txt');
let held;
http.createServer((req, res) => {
  if (req.url === '/hold') {
    held = res;
    res.writeHead(200, {'Content-Length': 1 + version().length});
    res.write('!');
  } else if (req.url === '/finish') {
    if (held) held.end(version());
    held = undefined;
    res.end();
  } else {
    res.end(version());
  }
}).listen({fd: 3});
"""


def save(path, contents):
    staged = path.with_suffix(".new")
    staged.write_text(contents)
    staged.replace(path)


class SiteHotReload(unittest.TestCase):
    def test_named_site_changes_code_with_an_inflight_response(self):
        runtime = Path(os.environ.get("APERTURE_TEST_NODE_ROOTFS", ROOT / "target/runtime-sites/node"))
        self.assertTrue((runtime / "usr/local/bin/node").is_file(), "prepare the Node fixture with demo/apps/prepare.py node")
        with ExitStack() as stack:
            root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            source = root / "editable"
            source.mkdir()
            (source / "start").write_text("#!/bin/sh\nexec /usr/local/bin/node /app/site.cjs\n")
            (source / "start").chmod(0o755)
            (source / "site.cjs").write_text(SITE)
            (source / "release.txt").write_text("one")
            neighbor = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), ControlOrigin))
            neighbor.name, neighbor.healthy, neighbor.probe_gate = "neighbor", True, None
            threading.Thread(target=neighbor.serve_forever, kwargs={"poll_interval": .05}, daemon=True).start()
            stack.callback(neighbor.shutdown)

            env = control_environment(root)
            with ExitStack() as reservations:
                slots = []
                for name in ("code-a", "code-b"):
                    reserved = reservations.enter_context(socket.socket())
                    reserved.bind(("127.0.0.1", 0))
                    slots.append({"name": name, "site": "shop", "address": f"127.0.0.1:{reserved.getsockname()[1]}"})
                config = root / "routes.json"
                config.write_text(json.dumps({"mode": "round_robin", "backends": [
                    *slots, {"name": "other", "site": "neighbor", "address": f"127.0.0.1:{neighbor.server_port}"}
                ]}))
                env.update(APERTURE_BALANCER_CONFIG=str(config), APERTURE_CONNECTION_TIMEOUT_SECS="50")
                for site in ("shop", "neighbor"):
                    subprocess.run([BINARY, "vhost:add", site + ".test", "--site", site], check=True,
                                   env=env, capture_output=True, timeout=5)
                server, ports = gateway(stack, env)

            messages = root / "watch.log"
            log = stack.enter_context(messages.open("wb"))
            watcher = stack.enter_context(subprocess.Popen([
                sys.executable, ROOT / "tools/watch_site.py", "--bin-dir", BINARY.parent,
                "--site", "shop", "--workers", "code-a", "code-b", "--runtime", "http",
                "--bwrap", os.environ.get("APERTURE_TEST_BWRAP", "/usr/bin/bwrap"),
                "--rootfs", runtime, "--source", source,
            ], env=env, stdout=log, stderr=log))
            stack.callback(stop_server, watcher)

            def fetch(site):
                return request(ports["stream"], "GET", "/", {"Host": site + ".test"})

            def observed(message):
                return message in messages.read_text(errors="replace")

            wait_for(lambda: fetch("shop") == (200, b"one"), "first site release", timeout=20)
            self.assertEqual(fetch("neighbor"), (200, b"neighbor"))
            # A caller with an outdated assignment cannot change this worker.
            mismatch = worker(env, "drain", "code-a", "--expect-site", "neighbor", check=False)
            self.assertNotEqual(mismatch.returncode, 0)
            self.assertIn("assignment changed", mismatch.stderr + mismatch.stdout)
            original_pool = config.read_text()
            reassigned = json.loads(original_pool)
            reassigned["backends"][0]["site"] = "neighbor"
            save(config, json.dumps(reassigned))

            def routing_status():
                status, body = request(ports["admin"], "GET", "/server-status?format=json")
                self.assertEqual(status, 200)
                return json.loads(body)

            wait_for(lambda: "site watcher owns" in (routing_status()["routing_reload_error"] or ""),
                     "watcher retained its site's slot")
            self.assertEqual(routing_status()["routing_generation"], 1)
            save(config, original_pool)
            wait_for(lambda: routing_status()["routing_reload_error"] is None, "original assignments restored")
            with closing(http.client.HTTPConnection("127.0.0.1", ports["stream"], timeout=40)) as client:
                client.request("GET", "/hold", headers={"Host": "shop.test"})
                response = client.getresponse()
                self.assertEqual((response.status, response.read(1)), (200, b"!"))
                save(source / "release.txt", "two")
                wait_for(lambda: worker(env, "status", "code-a")["routing"] == "draining",
                         "retiring slot still owns the admitted response", timeout=20)
                self.assertEqual(fetch("shop"), (200, b"two"))
                self.assertEqual(fetch("neighbor"), (200, b"neighbor"))
                self.assertEqual(request(int(slots[0]["address"].split(":")[1]), "GET", "/finish"), (200, b""))
                self.assertEqual(response.read(), b"one")
            wait_for(lambda: worker(env, "status", "code-a")["routing"] == "drained", "old requests finished")

            watcher.send_signal(signal.SIGUSR1)
            wait_for(lambda: observed("restored release"), "previous sandbox readmitted", timeout=15)
            self.assertEqual(fetch("shop"), (200, b"one"))
            time.sleep(1.3)
            self.assertEqual(fetch("shop"), (200, b"one"))
            save(source / "site.cjs", "const invalid = ;")
            wait_for(lambda: observed("exited or did not become ready"), "failed startup observed", timeout=20)
            self.assertEqual(fetch("shop"), (200, b"one"))
            self.assertEqual(fetch("neighbor"), (200, b"neighbor"))
            save(source / "release.txt", "tri")
            save(source / "site.cjs", SITE)
            wait_for(lambda: fetch("shop") == (200, b"tri"), "fixed release admitted", timeout=20)
            self.assertIsNone(server.poll())
            self.assertIsNone(watcher.poll())
            self.assertEqual(fetch("neighbor"), (200, b"neighbor"))


class SiteSnapshot(unittest.TestCase):
    def test_staged_tree_is_immutable_and_same_size_saves_are_detected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "source"
            source.mkdir()
            script = source / "start"
            script.write_text("one")
            script.chmod(0o755)
            (source / "alias").symlink_to("start")
            original = scan(source)
            staged = root / "release"
            self.assertEqual(scan(source, staged), original)
            times = script.stat()
            save(script, "two")
            script.chmod(0o755)
            os.utime(script, ns=(times.st_atime_ns, times.st_mtime_ns))
            self.assertNotEqual(scan(source), original)
            self.assertEqual((staged / "alias").read_text(), "one")
            self.assertTrue(os.access(staged / "start", os.X_OK))

    def test_snapshot_rejects_external_links_and_special_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "source"
            source.mkdir()
            outside = root / "operator-file"
            outside.write_text("private")
            entry = source / "entry"
            (source / "here").symlink_to(".")
            for create in (lambda: entry.symlink_to("../operator-file"),
                           lambda: entry.symlink_to("here/../operator-file"),
                           lambda: os.link(outside, entry), lambda: os.mkfifo(entry)):
                create()
                with self.assertRaises(OSError):
                    scan(source)
                entry.unlink()


if __name__ == "__main__":
    unittest.main()
