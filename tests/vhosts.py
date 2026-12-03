"""Exercise the native vhost command, ZhQL, MCP stdio, HTTP-01 and SNI."""

import asyncio
import http.client
import json
import os
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from select import select
from urllib.parse import urlsplit

from mcp import StdioServerParameters
from mcp.client import Client
from streaming import BINARY, STREAM_PATH, WAIT_SECONDS, request, stop_server


OPERATOR = Path(__file__).resolve().parents[1] / "tools" / "vhosts.py"
CHALLENGE = "/.well-known/acme-challenge/"


def environment(root):
    registry = root / "hosts"
    registry.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("APERTURE_")}
    return {**env, "APERTURE_BIN": str(BINARY), "APERTURE_VHOST_DIR": str(registry)}


def line(stream):
    if not select([stream], [], [], WAIT_SECONDS)[0]:
        raise TimeoutError("Timed out waiting for Aperture")
    return stream.readline().decode().strip()


def gateway(stack, env):
    process = stack.enter_context(subprocess.Popen(
        [BINARY], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0,
    ))
    stack.callback(stop_server, process)
    ports = {}
    expected = {"stream", "admin", "acme"} if "APERTURE_CERTBOT_LIVE_DIR" in env else {"stream", "admin"}
    for _ in expected:
        announcement = line(process.stdout)
        if not announcement:
            raise RuntimeError(process.stderr.read().decode())
        name, address = announcement.split()
        url = urlsplit(address)
        assert url.hostname == "127.0.0.1"
        ports[name] = url.port
    assert ports.keys() == expected
    return process, ports


def certificate(directory, name):
    directory.mkdir(exist_ok=True)
    cert, key = directory / "fullchain.pem", directory / "privkey.pem"
    subprocess.run([
        "openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
        "-nodes", "-days", "1", "-subj", f"/CN={name}", "-addext", f"subjectAltName=DNS:{name}",
        "-keyout", key, "-out", cert,
    ], check=True, capture_output=True, timeout=5)
    return cert


def tls_request(port, name, ca, host=None):
    context = ssl.create_default_context(cafile=str(ca))
    with socket.create_connection(("127.0.0.1", port), WAIT_SECONDS) as sock:
        with context.wrap_socket(sock, server_hostname=name) as tls:
            serial = tls.getpeercert()["serialNumber"]
            tls.sendall(f"GET / HTTP/1.1\r\nHost: {host or name}\r\n\r\n".encode())
            with closing(http.client.HTTPResponse(tls)) as response:
                response.begin()
                return serial, response.status, response.read()


class VirtualHosts(unittest.TestCase):
    def setUp(self):
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.root = Path(self.stack.enter_context(tempfile.TemporaryDirectory()))
        self.env = environment(self.root)
        self.registry = Path(self.env["APERTURE_VHOST_DIR"])

    def add(self, host):
        return subprocess.run([BINARY, "vhost:add", "--", host], env=self.env, capture_output=True, timeout=10)

    def test_stdio_and_zhql_activate_the_same_persistent_host(self):
        server, ports = gateway(self.stack, self.env)
        name = "shop.example.test"
        self.assertEqual(request(ports["stream"], "GET", "/", {"Host": name})[0], 404)

        async def operate():
            # Exercise a missing Certbot executable without contacting a CA.
            params = StdioServerParameters(command=sys.executable, args=[str(OPERATOR), "mcp"], env={**self.env, "PATH": str(self.root)})
            async with Client(params, read_timeout_seconds=10) as client:
                self.assertEqual({tool.name for tool in (await client.list_tools()).tools}, {"add_vhost", "apply_zhql"})
                result = await client.call_tool("apply_zhql", {"request": "ADD VHOST Shop.Example.Test."})
                self.assertFalse(result.is_error, result.content)
                first = result.structured_content
                self.assertEqual(first, {"created": True, "hostname": name, "site": None, "certbot_webroot": str(self.registry / name), "certificate": "not_requested"})
                duplicate = await client.call_tool("add_vhost", {"hostname": name})
                self.assertFalse(duplicate.structured_content["created"])
                for bad in ("clone other.test", "add vhost other.test with unknown", "add vhost other.test, then ingest file"):
                    with self.subTest(bad=bad):
                        rejected = await client.call_tool("apply_zhql", {"request": bad})
                        self.assertTrue(rejected.is_error)
                self.assertFalse((self.registry / "other.test").exists())
                failed = await client.call_tool("add_vhost", {"hostname": "cert-failure.test", "certbot": True})
                self.assertTrue(failed.is_error)
                self.assertIn("cert-failure.test is registered", failed.content[0].text)

        asyncio.run(operate())
        headers = {"Host": "SHOP.Example.Test.:8000"}
        self.assertEqual(request(ports["stream"], "GET", "/", headers), (200, f"Aperture vhost {name} is parked.\n".encode()))
        self.assertEqual(request(ports["stream"], "HEAD", "/", headers), (200, b""))
        self.assertEqual(request(ports["stream"], "POST", STREAM_PATH, headers)[0], 404)
        self.assertEqual(request(ports["admin"], "GET", "/", headers)[0], 404)
        stop_server(server)
        _, restarted = gateway(self.stack, self.env)
        self.assertEqual(request(restarted["stream"], "GET", "/", headers)[0], 200)

    def test_concurrent_registration_and_invalid_names(self):
        with ThreadPoolExecutor(max_workers=4) as pool:
            results = list(pool.map(self.add, ["one.test"] * 8))
        self.assertEqual(sum(json.loads(result.stdout)["created"] for result in results), 1)
        (self.registry / "link.test").symlink_to(self.root, target_is_directory=True)
        for value in ("link.test", "-bad.test", "*.test", "../root", "a/b", "a..test", "x:80", "127.0.0.1", "bad_name", "a" * 64 + ".test"):
            with self.subTest(value=value):
                self.assertNotEqual(self.add(value).returncode, 0)

    def test_named_sites_only_route_to_their_eligible_backends(self):
        class Origin(BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(503 if self.path == "/healthz" and not self.server.ready else 200)
                self.end_headers()
                self.wfile.write(self.server.site.encode())

            def log_message(self, *args):
                pass

        backends, origins = [], {}
        for site in ("shop", "blog"):
            origin = self.stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Origin))
            origin.site, origin.ready = site, True
            thread = threading.Thread(target=origin.serve_forever, daemon=True)
            thread.start()
            self.stack.callback(origin.shutdown)
            origins[site] = origin
            backends.append({"site": site, "name": site + "-worker", "address": "127.0.0.1:" + str(origin.server_port)})
        config = self.root / "pool.json"
        config.write_text(json.dumps({"mode": "round_robin", "backends": backends}))
        self.env["APERTURE_BALANCER_CONFIG"] = str(config)
        _, ports = gateway(self.stack, self.env)

        def zhql(text):
            return subprocess.run([sys.executable, OPERATOR, "zhql", text], env=self.env, capture_output=True, timeout=10)

        def expect(host, expected):
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                result = request(ports["stream"], "GET", "/cart?id=1", {"Host": host})
                if result == expected:
                    return
                time.sleep(0.05)
            self.assertEqual(result, expected)

        for site in origins:
            result = zhql(f"add vhost {site}.test for site {site}")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout)["site"], site)
            expect(site + ".test", (200, site.encode()))
        self.assertNotEqual(zhql("add vhost shop.test for site blog").returncode, 0)
        self.assertNotEqual(zhql("add vhost unknown.test for site missing").returncode, 0)
        self.assertFalse((self.registry / "unknown.test").exists())
        expect("unknown.test", (503, b""))
        origins["shop"].ready = False
        expect("shop.test", (503, b""))
        expect("blog.test", (200, b"blog"))
        self.assertEqual(request(ports["stream"], "GET", CHALLENGE + "missing", {"Host": "blog.test"})[0], 404)

    def test_webroot_only_serves_the_registered_hosts_token(self):
        _, ports = gateway(self.stack, self.env)
        for name in ("one.test", "two.test"):
            self.add(name).check_returncode()
        host = self.registry / "one.test"
        tokens = host / ".well-known" / "acme-challenge"
        tokens.mkdir(parents=True)
        (tokens / "abc_DEF-123").write_bytes(b"abc_DEF-123.thumbprint")
        (host / "secret").write_text("private")
        (tokens / "link").symlink_to(host / "secret")
        (tokens / "large").write_bytes(b"x" * 1025)
        os.mkfifo(tokens / "pipe")
        (self.registry / "two.test" / ".well-known").symlink_to(host / ".well-known")
        headers = {"Host": "one.test"}
        self.assertEqual(request(ports["stream"], "GET", CHALLENGE + "abc_DEF-123", headers), (200, b"abc_DEF-123.thumbprint"))
        for name in ("two.test", "unknown.test"):
            self.assertEqual(request(ports["stream"], "GET", CHALLENGE + "abc_DEF-123", {"Host": name})[0], 404)
        for path in ("/secret", CHALLENGE + "%2e%2e", CHALLENGE + "a%2fb", CHALLENGE + "link", CHALLENGE + "large", CHALLENGE + "pipe"):
            self.assertEqual(request(ports["stream"], "GET", path, headers)[0], 404, path)
        self.assertEqual(request(ports["stream"], "POST", CHALLENGE + "abc_DEF-123", headers)[0], 405)
        self.assertEqual(request(ports["admin"], "GET", CHALLENGE + "abc_DEF-123", headers)[0], 404)

    def test_sni_reload_and_rejected_replacement(self):
        live = self.root / "live"
        live.mkdir()
        self.env["APERTURE_CERTBOT_LIVE_DIR"] = str(live)
        server, ports = gateway(self.stack, self.env)
        names = ("one.test", "two.test")
        for name in names:
            self.add(name).check_returncode()
            certificate(live / name, name)
        server.send_signal(signal.SIGHUP)
        self.assertIn("certificates reloaded", line(server.stderr))
        for name in names:
            ca = live / name / "fullchain.pem"
            self.assertEqual(tls_request(ports["stream"], name, ca)[1], 200)
        name = names[0]
        ca = live / name / "fullchain.pem"
        self.assertEqual(tls_request(ports["stream"], name, ca, host=names[1])[1], 421)
        serial = tls_request(ports["stream"], name, ca)[0]
        (live / name / "privkey.pem").write_bytes((live / names[1] / "privkey.pem").read_bytes())
        server.send_signal(signal.SIGHUP)
        self.assertIn("reload rejected", line(server.stderr))
        self.assertEqual(tls_request(ports["stream"], name, ca)[0], serial)
        self.assertEqual(request(ports["acme"], "GET", "/", {"Host": name})[0], 404)


if __name__ == "__main__":
    unittest.main()
