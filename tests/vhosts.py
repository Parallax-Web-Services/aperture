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
from contextlib import ExitStack, closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from select import select
from urllib.parse import urlsplit

from static_site import wait_for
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
        "-addext", "basicConstraints=critical,CA:FALSE",
        "-keyout", key, "-out", cert,
    ], check=True, capture_output=True, timeout=5)
    return cert


@contextmanager
def tls_connection(port, name, ca):
    context = ssl.create_default_context(cafile=str(ca))
    with socket.create_connection(("127.0.0.1", port), WAIT_SECONDS) as sock:
        with context.wrap_socket(sock, server_hostname=name) as tls:
            with closing(http.client.HTTPConnection(name, timeout=WAIT_SECONDS)) as client:
                client.sock = tls
                yield client, tls.getpeercert()["serialNumber"]


def tls_request(port, name, ca, host=None, *, method="GET", path="/"):
    with tls_connection(port, name, ca) as (client, serial):
        client.request(method, path, headers={"Host": host or name})
        with client.getresponse() as response:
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

    def bind(self, host, site, env=None):
        return subprocess.run([BINARY, "vhost:bind", "--site", site, "--", host],
                              env=self.env if env is None else env, capture_output=True, text=True, timeout=10)

    def test_stdio_and_zhql_activate_the_same_persistent_host(self):
        server, ports = gateway(self.stack, self.env)
        name = "shop.example.test"
        self.assertEqual(request(ports["stream"], "GET", "/", {"Host": name})[0], 404)

        async def operate():
            from mcp import StdioServerParameters
            from mcp.client import Client

            # Exercise a missing Certbot executable without contacting a CA.
            params = StdioServerParameters(command=sys.executable, args=[str(OPERATOR), "mcp"], env={**self.env, "PATH": str(self.root)})
            async with Client(params, read_timeout_seconds=10) as client:
                self.assertEqual({tool.name for tool in (await client.list_tools()).tools}, {"add_vhost", "bind_vhost", "apply_zhql"})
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
        status, page = request(ports["stream"], "GET", "/", {**headers, "Accept": "text/html"})
        self.assertEqual(status, 200)
        self.assertIn(b"Hostname parked", page)
        self.assertIn(name.encode(), page)
        status, missing = request(ports["admin"], "GET", "/missing", {"Accept": "text/html"})
        self.assertEqual(status, 404)
        self.assertIn(b"HTTP 404", missing)
        self.assertEqual(request(ports["stream"], "GET", CHALLENGE + "missing",
                                 {**headers, "Accept": "text/html"}), (404, b""))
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

    def configure_sites(self, **settings):
        class Origin(BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path == "/hold":
                    self.server.holding.set()
                    self.server.release.wait(5)
                self.send_response(503 if self.path == "/healthz" and not self.server.ready else 200)
                self.end_headers()
                self.wfile.write(self.server.site.encode())

            def log_message(self, *args):
                pass

        backends, origins = [], {}
        for site in ("shop", "blog"):
            origin = self.stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Origin))
            origin.site, origin.ready = site, True
            origin.holding, origin.release = threading.Event(), threading.Event()
            thread = threading.Thread(target=origin.serve_forever, daemon=True)
            thread.start()
            self.stack.callback(origin.shutdown)
            origins[site] = origin
            backends.append({"site": site, "name": site + "-worker", "address": "127.0.0.1:" + str(origin.server_port)})
        config = self.root / "pool.json"
        config.write_text(json.dumps({"mode": "round_robin", "backends": backends, **settings}))
        self.env["APERTURE_BALANCER_CONFIG"] = str(config)
        return origins

    def test_named_sites_only_route_to_their_eligible_backends(self):
        origins = self.configure_sites()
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

    def test_only_a_ready_site_can_claim_a_parked_host(self):
        origins = self.configure_sites()
        origins["shop"].ready = False
        _, ports = gateway(self.stack, self.env)
        self.env["APERTURE_ADMIN_PORT"] = str(ports["admin"])
        # The operator must use observations from the serving gateway even if its own pool file differs.
        del self.env["APERTURE_BALANCER_CONFIG"]
        self.assertEqual(request(ports["admin"], "HEAD", "/_aperture/sites/blog/ready", {"Host": "public.test"})[0], 403)
        name = "launch.test"
        self.add(name).check_returncode()
        host = self.registry / name
        hosted = {"Host": name}
        token = host / ".well-known" / "acme-challenge" / "in-flight"
        token.parent.mkdir(parents=True)
        token.write_bytes(b"pending.token")
        inode = host.stat().st_ino

        def zhql(text):
            return subprocess.run([sys.executable, OPERATOR, "zhql", text], env=self.env, capture_output=True, timeout=10)

        for command in (f"bind vhost {name}", f"bind vhost {name} for site blog",
                        f"bind vhost {name} to site blog, with certbot", f"bind vhost {name} to site blog, to site shop"):
            self.assertNotEqual(zhql(command).returncode, 0, command)
        for host_arg, site, message in ((name, "shop", "no eligible backend"), (name, "absent", "not declared"),
                                        ("unregistered.test", "blog", "not registered")):
            result = self.bind(host_arg, site)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(message, result.stdout + result.stderr)
        self.assertFalse((host / "site").exists())
        self.assertFalse((self.registry / "unregistered.test").exists())
        self.assertEqual(request(ports["stream"], "GET", "/", hosted), (200, f"Aperture vhost {name} is parked.\n".encode()))

        other = self.root / "other-registry"
        other.mkdir()
        (other / name).mkdir()
        foreign = self.bind(name, "blog", {**self.env, "APERTURE_VHOST_DIR": str(other)})
        self.assertNotEqual(foreign.returncode, 0)
        self.assertIn("this vhost registry", foreign.stdout + foreign.stderr)
        self.assertFalse((other / name / "site").exists())

        result = zhql(f"BIND VHOST {name.upper()} TO SITE blog")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(json.loads(result.stdout)["bound"])
        self.assertEqual(request(ports["stream"], "GET", "/", hosted), (200, b"blog"))
        self.assertEqual(request(ports["stream"], "GET", CHALLENGE + "in-flight", hosted), (200, b"pending.token"))
        self.assertEqual(host.stat().st_ino, inode)
        # An identical replay can recover its outcome even if the gateway is offline.
        replay = self.bind(name, "blog", {**self.env, "APERTURE_ADMIN_PORT": "0"})
        self.assertEqual(replay.returncode, 0, replay.stderr)
        self.assertFalse(json.loads(replay.stdout)["bound"])
        self.assertNotEqual(self.bind(name, "shop").returncode, 0)
        self.assertEqual((host / "site").read_text(), "blog")

    def test_saturated_site_cannot_claim_a_parked_host(self):
        origin = self.configure_sites(max_in_flight_per_backend=1)["shop"]
        _, ports = gateway(self.stack, self.env)
        self.env["APERTURE_ADMIN_PORT"] = str(ports["admin"])
        self.add("launch.test").check_returncode()
        subprocess.run([BINARY, "vhost:add", "shop.test", "--site", "shop"], env=self.env, check=True, capture_output=True, timeout=5)
        wait_for(lambda: request(ports["admin"], "HEAD", "/_aperture/sites/shop/ready")[0] == 204, "shop did not become ready")
        with ThreadPoolExecutor(max_workers=1) as executor:
            held = executor.submit(request, ports["stream"], "GET", "/hold", {"Host": "shop.test"})
            try:
                self.assertTrue(origin.holding.wait(3))
                denied = self.bind("launch.test", "shop")
                self.assertNotEqual(denied.returncode, 0)
                self.assertIn("no eligible backend", denied.stdout + denied.stderr)
                self.assertFalse((self.registry / "launch.test" / "site").exists())
            finally:
                origin.release.set()
            self.assertEqual(held.result(), (200, b"shop"))
        self.assertTrue(json.loads(self.bind("launch.test", "shop").stdout)["bound"])

    def test_concurrent_bind_and_verified_administration_tls(self):
        self.configure_sites()
        tls_name = "admin.example.test"
        cert = certificate(self.root / "admin", tls_name)
        self.env.update(APERTURE_TLS_CERT=str(cert), APERTURE_TLS_KEY=str(cert.with_name("privkey.pem")))
        _, ports = gateway(self.stack, self.env)
        self.env["APERTURE_ADMIN_PORT"] = str(ports["admin"])
        name = "race.test"
        self.add(name).check_returncode()
        self.assertNotEqual(self.bind(name, "shop").returncode, 0)
        self.env.update(APERTURE_ADMIN_CA_FILE=str(cert), APERTURE_ADMIN_TLS_NAME=tls_name)
        bad_name = self.bind(name, "shop", {**self.env, "APERTURE_ADMIN_TLS_NAME": "wrong.test"})
        self.assertNotEqual(bad_name.returncode, 0)
        self.assertFalse((self.registry / name / "site").exists())
        for site in ("shop", "blog"):
            wait_for(lambda: tls_request(ports["admin"], tls_name, cert, host="127.0.0.1", method="HEAD",
                                         path=f"/_aperture/sites/{site}/ready")[1] == 204, "site did not become ready")
        sites = ["shop", "blog"] * 4
        with ThreadPoolExecutor(max_workers=4) as executor:
            results = list(executor.map(lambda site: self.bind(name, site), sites))
        self.assertTrue(any(r.returncode == 0 for r in results), results[0].stderr or results[0].stdout)
        chosen = (self.registry / name / "site").read_text()
        winners = [r for r, site in zip(results, sites) if site == chosen]
        self.assertTrue(all(r.returncode == 0 for r in winners))
        self.assertEqual(sum(json.loads(r.stdout)["bound"] for r in winners), 1)
        self.assertTrue(all(r.returncode != 0 for r, site in zip(results, sites) if site != chosen))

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
            self.assertEqual(request(ports["acme"], "GET", "/", {"Host": name})[0], 503)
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
        self.assertEqual(request(ports["acme"], "GET", "/", {"Host": name})[0], 308)
        self.assertEqual(request(ports["acme"], "GET", "/", {"Host": "unknown.test"})[0], 404)


if __name__ == "__main__":
    unittest.main()
