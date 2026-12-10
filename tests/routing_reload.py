"""Exercise routing generations and idle deadlines against isolated loopback origins."""

import base64
import hashlib
import http.client
import json
import os
import signal
import socket
import subprocess
import tempfile
import threading
import time
import unittest
from contextlib import ExitStack, closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from static_site import wait_for
from streaming import BINARY, request
from vhosts import gateway
from worker_drain import control_environment, worker


class Origin(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, body, status=200):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/healthz":
            self.reply(b"", 200 if self.server.ready else 503)
        elif self.path == "/api/v1/fabric" and hasattr(self.server, "view"):
            if self.headers.get("Authorization") == "Bearer " + "d" * 64:
                self.reply(json.dumps(self.server.view()).encode())
            else:
                self.reply(b"", 401)
        elif self.path == "/hold":
            self.send_response(200)
            self.send_header("Content-Length", str(1 + len(self.server.label)))
            self.end_headers()
            self.wfile.write(b"!")
            self.server.release.wait(12)
            self.wfile.write(self.server.label)
        elif self.path == "/ws":
            self.websocket()
        else:
            self.reply(self.server.label)

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.writes.append(body)
        if self.path == "/pending":
            self.server.release.wait(12)
        try:
            self.reply(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def websocket(self):
        guid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        accept = hashlib.sha1((self.headers["Sec-WebSocket-Key"] + guid).encode()).digest()
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", base64.b64encode(accept).decode())
        self.end_headers()
        self.close_connection = True
        # The fixture exchanges single-byte binary messages in both directions.
        while self.rfile.read(2) == b"\x82\x81":
            mask, payload = self.rfile.read(4), self.rfile.read(1)
            if len(mask) != 4 or len(payload) != 1:
                break
            self.wfile.write(b"\x82\x01" + bytes([payload[0] ^ mask[0]]))


class RoutingReload(unittest.TestCase):
    def setUp(self):
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        root = Path(self.stack.enter_context(tempfile.TemporaryDirectory()))
        self.file = root / "routes.json"
        self.env = {
            **control_environment(root),
            "APERTURE_BALANCER_CONFIG": str(self.file),
            "APERTURE_CONNECTION_TIMEOUT_SECS": "24",
            "APERTURE_UPSTREAM_RESPONSE_TIMEOUT_SECS": "15",
            "APERTURE_REQUEST_IDLE_TIMEOUT_SECS": "12",
        }
        self.host = {"Host": "shop.example.test"}
        self.other = {"Host": "other.example.test"}
        self.origins = {}
        for label in ("a", "b", "c"):
            server = self.stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Origin))
            server.label, server.ready, server.writes = label.encode(), True, []
            server.release = threading.Event()
            threading.Thread(target=server.serve_forever, kwargs={"poll_interval": .05}, daemon=True).start()
            self.stack.callback(server.shutdown)
            self.stack.callback(server.release.set)
            self.origins[label] = server

    def config(self, workers, idle=10, lifetime=22):
        backends = [
            {"name": name, "site": "other" if name == "c" else "shop",
             "address": f"127.0.0.1:{self.origins[name].server_port}", "websocket": True}
            for name in workers
        ]
        return {"mode": "round_robin", "max_in_flight_per_backend": 1,
                "site_timeouts": {"shop": {"idle_secs": idle, "request_lifetime_secs": lifetime}},
                "backends": backends}

    def save(self, value, preserve_mtime=False):
        staged = self.file.with_suffix(".new")
        staged.write_text(value if isinstance(value, str) else json.dumps(value))
        if preserve_mtime:
            stamp = self.file.stat()
            os.utime(staged, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
        staged.replace(self.file)

    def start(self, config):
        self.save(config)
        for name, host in (("shop", self.host), ("other", self.other)):
            subprocess.run([BINARY, "vhost:add", host["Host"], "--site", name], env=self.env,
                           check=True, capture_output=True, timeout=6)
        self.process, ports = gateway(self.stack, self.env)
        self.port, self.admin = ports["stream"], ports["admin"]
        wait_for(lambda: all(b["routing"] == "available" for b in self.report()["backends"]), "initial probes")

    def report(self):
        status, body = request(self.admin, "GET", "/server-status?format=json")
        self.assertEqual(status, 200)
        return json.loads(body)

    def generation(self, expected):
        wait_for(lambda: self.report()["routing_generation"] == expected, f"routing generation {expected}")

    def test_save_rejection_inflight_and_rollback(self):
        original = self.config("ac")
        self.start(original)
        with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=12)) as client:
            client.request("GET", "/hold", headers=self.host)
            held = client.getresponse()
            self.assertEqual(held.read(1), b"!")
            self.save('{"mode":')
            wait_for(lambda: self.report()["routing_reload_error"], "invalid save rejected")
            self.assertEqual(self.report()["routing_generation"], 1)
            self.assertEqual(request(self.port, "GET", "/", self.other), (200, b"c"))
            self.origins["b"].ready = False
            self.save(self.config("bc"))
            wait_for(lambda: "readiness" in (self.report()["routing_reload_error"] or ""), "unready replacement")
            self.assertEqual(self.report()["routing_generation"], 1)
            self.origins["b"].ready = True
            self.process.send_signal(signal.SIGHUP)
            self.generation(2)
            self.assertEqual(request(self.port, "GET", "/", self.host), (200, b"b"))
            self.origins["a"].release.set()
            self.assertEqual(held.read(), b"a")
        self.process.send_signal(signal.SIGUSR1)
        self.generation(3)
        self.assertEqual(request(self.port, "GET", "/", self.host), (200, b"a"))
        time.sleep(1.3)
        self.assertEqual(self.report()["routing_generation"], 3)
        self.assertIsNone(self.report()["previous_routing_generation"])
        self.process.send_signal(signal.SIGHUP)
        self.generation(4)
        # Same length, same timestamp, new inode and different content.
        self.save(original, preserve_mtime=True)
        self.generation(5)
        self.assertEqual(request(self.port, "GET", "/", self.host), (200, b"a"))

    def test_drain_and_capacity_survive_reload(self):
        cfg = self.config("abc")
        self.start(cfg)
        self.assertEqual(worker(self.env, "drain", "b")["revision"], 1)
        with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=8)) as client:
            client.request("GET", "/hold", headers=self.host)
            held = client.getresponse()
            self.assertEqual(held.read(1), b"!")
            cfg["backends"].reverse()
            cfg["mode"] = "least_connections"
            self.save(cfg)
            self.generation(2)
            self.assertEqual(request(self.port, "GET", "/", self.host)[0], 503)
            self.assertEqual(request(self.port, "GET", "/", self.other), (200, b"c"))
            self.process.send_signal(signal.SIGUSR1)
            self.generation(3)
            self.assertEqual(worker(self.env, "status", "b")["routing"], "drained")
            self.origins["a"].release.set()
            self.assertEqual(held.read(), b"a")
        self.assertEqual(request(self.port, "GET", "/", self.host), (200, b"a"))

    def test_busy_endpoint_rename_and_tenant_transfer(self):
        cfg = self.config("ac")
        self.start(cfg)
        with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=12)) as client:
            client.request("POST", "/pending", body=b"order-1", headers=self.host)
            wait_for(lambda: self.origins["a"].writes == [b"order-1"], "origin accepted the POST")
            cfg["backends"][0]["name"] = "renamed"
            self.save(cfg)
            self.generation(2)
            self.assertEqual(request(self.port, "GET", "/", self.host)[0], 503)
            transfer = self.config("bca")
            transfer["backends"][-1]["site"] = "other"
            self.save(transfer)
            wait_for(lambda: "another site" in (self.report()["routing_reload_error"] or ""), "busy tenant transfer")
            self.assertEqual(self.report()["routing_generation"], 2)
            self.assertEqual(request(self.port, "GET", "/", self.other), (200, b"c"))
            self.origins["a"].release.set()
            self.assertEqual(client.getresponse().read(), b"order-1")
        self.process.send_signal(signal.SIGHUP)
        self.generation(3)
        self.assertEqual(request(self.port, "GET", "/", self.host), (200, b"b"))
        self.assertEqual([s.writes for s in self.origins.values()], [[b"order-1"], [], []])

    def test_fabric_revocation_cuts_off_old_stream_and_survives_rollback(self):
        cfg = self.config("ac")
        control = self.origins["c"]
        peer, neighbor, viewer, fabric = (c * 64 for c in "abef")
        admitted = threading.Event()
        admitted.set()

        def view():
            now = int(time.time() * 1000)
            nodes = [{"node_id": viewer, "kind": "local", "status": "online", "last_seen_ms": now},
                     {"node_id": neighbor, "kind": "peer", "status": "online", "last_seen_ms": now}]
            if admitted.is_set():
                nodes.append({"node_id": peer, "kind": "peer", "status": "online", "last_seen_ms": now})
            return {"schema_version": 1, "fabric_id": fabric, "local_node_id": viewer,
                    "collected_at_ms": now, "nodes": nodes}

        control.view = view
        self.env["APERTURE_TEST_MAP_TOKEN"] = "d" * 64
        cfg["nucleus"] = {"map_address": f"127.0.0.1:{control.server_port}", "token_env": "APERTURE_TEST_MAP_TOKEN",
                          "fabric_id": fabric, "viewer_node_id": viewer}
        for backend, node in zip(cfg["backends"], (peer, neighbor)):
            backend["node_id"] = node
        self.start(cfg)
        with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)) as client:
            client.request("GET", "/hold", headers=self.host)
            response = client.getresponse()
            self.assertEqual(response.read(1), b"!")
            cfg["mode"] = "least_connections"
            self.save(cfg)
            self.generation(2)
            admitted.clear()
            wait_for(lambda: self.report()["backends"][0]["membership"] == "absent", "revocation observed")
            self.process.send_signal(signal.SIGUSR1)
            self.generation(3)
            self.assertEqual(request(self.port, "GET", "/", self.host)[0], 503)
            self.assertEqual(request(self.port, "GET", "/", self.other), (200, b"c"))
            admitted.set()
            wait_for(lambda: self.report()["backends"][0]["routing"] == "available", "fresh membership admitted")
            self.assertEqual(request(self.port, "GET", "/", self.host), (200, b"a"))
            with self.assertRaises(http.client.IncompleteRead):
                response.read()

    def test_upload_progress_stall_and_single_execution(self):
        self.start(self.config("ac", idle=1))
        with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)) as client:
            client.putrequest("POST", "/", skip_host=True)
            client.putheader("Host", self.host["Host"])
            client.putheader("Content-Length", "5")
            client.endheaders()
            for byte in b"12345":
                client.send(bytes([byte]))
                time.sleep(.32)
            response = client.getresponse()
            self.assertEqual((response.status, response.read()), (200, b"12345"))
        with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)) as client:
            client.request("POST", "/pending", body=b"once", headers=self.host)
            self.assertEqual(client.getresponse().status, 504)
        self.assertEqual(self.origins["a"].writes, [b"12345", b"once"])
        self.assertEqual(request(self.port, "GET", "/", self.host), (200, b"a"))
        self.assertEqual(request(self.port, "GET", "/", self.other), (200, b"c"))
        with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)) as client:
            client.request("GET", "/hold", headers=self.host)
            response = client.getresponse()
            self.assertEqual((response.status, response.read(1)), (200, b"!"))
            wait_for(lambda: request(self.port, "GET", "/", self.host) == (200, b"a"), "idle permit released")
            with self.assertRaises(http.client.IncompleteRead):
                response.read()

    def tunnel(self):
        wire = self.stack.enter_context(socket.create_connection(("127.0.0.1", self.port), timeout=4))
        reader = self.stack.enter_context(wire.makefile("rb"))
        key = base64.b64encode(os.urandom(16)).decode()
        wire.sendall((f"GET /ws HTTP/1.1\r\nHost: {self.host['Host']}\r\nConnection: Upgrade\r\n"
                      f"Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\r\n").encode())
        self.assertIn(b" 101 ", reader.readline(1024))
        while (line := reader.readline(4096)) != b"\r\n":
            self.assertTrue(line)
        return wire, reader

    def test_websocket_progress_idle_and_hard_cap(self):
        self.start(self.config("ac", idle=1))
        wire, reader = self.tunnel()
        def echo():
            mask = os.urandom(4)
            wire.sendall(b"\x82\x81" + mask + bytes([mask[0] ^ 42]))
            self.assertEqual(reader.read(3), b"\x82\x01*")
        for _ in range(6):
            echo()
            time.sleep(.30)
        self.assertEqual(reader.read(1), b"")
        self.assertEqual(request(self.port, "GET", "/", self.other), (200, b"c"))
        self.save(self.config("ac", idle=1, lifetime=2))
        self.generation(2)
        wire, reader = self.tunnel()
        end = time.monotonic() + 4
        while time.monotonic() < end:
            mask = os.urandom(4)
            try:
                wire.sendall(b"\x82\x81" + mask + bytes([mask[0] ^ 42]))
                if reader.read(3) == b"": break
            except (BrokenPipeError, ConnectionResetError):
                break
            time.sleep(.25)
        else:
            self.fail("active WebSocket exceeded its hard request lifetime")


if __name__ == "__main__":
    unittest.main()
