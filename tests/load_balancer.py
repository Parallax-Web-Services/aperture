"""Data-plane, status, and trust-expiry checks against real HTTP sockets."""

import asyncio
import http.client
import json
import os
import socket
import ssl
import subprocess
import tempfile
import threading
import time
import unittest
from contextlib import ExitStack, closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

from protocols import H2Client, H2Data, H2Headers, H3_ALPN, H3Client, H3Headers, QuicConfiguration, connect, create_certificates
from static_site import gateway_environment
from streaming import BINARY, MAX_BODY_BYTES, STREAM_PATH, start_server
from vhosts import tls_request


def call(port, method, path, body=None, headers=None):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=6)) as client:
        try:
            client.request(method, path, body=body, headers=headers or {})
        except BrokenPipeError:
            # A 413 based on Content-Length can arrive before sendall finishes.
            # Still require the actual response, even on a fast loopback server.
            if not isinstance(body, bytes) or len(body) <= MAX_BODY_BYTES:
                raise
        response = client.getresponse()
        return response.status, response.getheaders(), response.read()


def eventually(test, seconds=12):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        value = test()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError("observation did not converge before the deadline")


class Origin(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/healthz":
            self.send_response(204 if self.server.ready else 503)
            self.end_headers()
            return
        if self.path in ("/custom-error", "/empty-error"):
            body = b"<h1>Our shop is closed</h1>" if self.path == "/custom-error" else b""
            self.send_response(503)
            if body:
                self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Retry-After", "7")
            self.send_header("Vary", "Accept-Encoding")
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path == "/api/v1/fabric":
            self.server.reads += 1
            assert self.headers["Authorization"] == "Bearer " + "d" * 64
            status, data = self.server.view()
            self.send_response(status)
            self.end_headers()
            self.wfile.write(json.dumps(data).encode())
            return
        self.send_response(200)
        self.send_header("Set-Cookie", "a=1")
        self.send_header("Set-Cookie", "b=2")
        self.send_header("Connection", "X-Hop")
        self.send_header("X-Hop", "local")
        self.end_headers()
        if self.path == "/hold":
            self.wfile.write(b"start\n")
            self.wfile.flush()
            self.server.release.wait(4)
        self.wfile.write(self.path.encode())

    def do_POST(self):
        if self.headers.get("Transfer-Encoding") == "chunked":
            while True:
                line = self.rfile.readline()
                if not line:
                    return
                size = int(line.split(b";")[0], 16)
                if not size:
                    break
                self.rfile.read(size)
                self.rfile.readline()
            body = b""
        else:
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.server.writes.append((self.path, self.headers, body))
        if self.path == "/commit":
            self.connection.shutdown(socket.SHUT_RDWR)
            return
        self.send_response(200)
        self.end_headers()
        self.wfile.write(body)


class BalancerTests(unittest.TestCase):
    def setUp(self):
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.directory = Path(self.stack.enter_context(tempfile.TemporaryDirectory()))

    def origin(self, tls=None):
        server = ThreadingHTTPServer(("127.0.0.1", 0), Origin)
        if tls:
            server.socket = tls.wrap_socket(server.socket, server_side=True)
        server.ready, server.reads, server.writes, server.release = True, 0, [], threading.Event()
        threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True).start()
        self.stack.callback(server.server_close)
        self.stack.callback(server.shutdown)
        self.stack.callback(server.release.set)
        return server

    @staticmethod
    def backend(server, name, **options):
        return {"name": name, "address": f"127.0.0.1:{server.server_port}", **options}

    def gateway(self, backends=None, frontend_tls=None, **options):
        variables = {"APERTURE_STREAM_BIND": "127.0.0.1", "APERTURE_TEST_MAP_TOKEN": "d" * 64}
        if backends is not None:
            path = self.directory / "balancer.json"
            path.write_text(json.dumps({"mode": "round_robin", "backends": backends, **options}))
            variables["APERTURE_BALANCER_CONFIG"] = str(path)
        with patch.dict(os.environ, variables):
            if backends is None:
                os.environ.pop("APERTURE_BALANCER_CONFIG", None)
            _, self.stream, self.admin = start_server(self.stack, frontend_tls)
        return self

    def report(self):
        return json.loads(call(self.admin, "GET", "/server-status?format=json")[2])

    def test_standalone_status_counts_served_bytes_and_protects_admin(self):
        self.gateway()
        self.assertEqual(call(self.stream, "POST", STREAM_PATH, b"aperture")[2], b"aperture")
        report = self.report()
        self.assertEqual((report["requests"], report["in_flight"], report["body_bytes"]), (1, 0, 8))
        self.assertEqual(call(self.admin, "GET", "/server-status", headers={"Host": "other.test"})[0], 403)
        self.assertEqual(call(self.stream, "GET", "/server-status")[0], 404)

    def test_builtin_html_preserves_status_formats_and_application_errors(self):
        origin = self.origin()
        self.gateway([self.backend(origin, "shop-1")])
        eventually(lambda: self.report()["backends"][0]["routing"] == "available")
        browser = {"Accept": "text/html, */*;q=0.8"}
        for path, body in [("/custom-error", b"<h1>Our shop is closed</h1>"), ("/empty-error", b"")]:
            status, fields, payload = call(self.stream, "GET", path, headers=browser)
            headers = {k.lower(): v for k, v in fields}
            self.assertEqual((status, payload, headers["retry-after"], headers["vary"]),
                             (503, body, "7", "Accept-Encoding"))
        for query, mime, marker in [("", "text/html", b"shop-1"), ("?auto", "text/plain", b"Backend: shop-1"),
                                    ("?format=json", "application/json", b'"name":"shop-1"')]:
            status, fields, body = call(self.admin, "GET", "/server-status" + query, headers=browser)
            headers = {k.lower(): v for k, v in fields}
            self.assertEqual((status, headers["content-type"].split(";")[0], headers["cache-control"]),
                             (200, mime, "no-store"))
            self.assertIn(marker, body)
        origin.ready = False
        eventually(lambda: self.report()["backends"][0]["health"] == "down")
        for port, path, code in [(self.stream, "/", 503), (self.admin, "/missing", 404)]:
            status, fields, body = call(port, "GET", path, headers=browser)
            self.assertEqual(status, code)
            self.assertIn(f"HTTP {code}".encode(), body)
            self.assertIn(b"<style>", body)
            headers = {k.lower(): v for k, v in fields}
            self.assertEqual(headers["vary"], "Accept")
            head, fields, empty = call(port, "HEAD", path, headers=browser)
            self.assertEqual((head, empty, dict((k.lower(), v) for k, v in fields)["content-length"]),
                             (code, b"", str(len(body))))
            for accept in ["*/*", "application/json", "application/json, text/html;q=0.2", "text/html;q=0"]:
                status, _, payload = call(port, "GET", path, headers={"Accept": accept})
                self.assertEqual((status, payload), (code, b""))
        status, fields, body = call(self.admin, "GET", "/healthz", headers=browser)
        self.assertEqual(status, 200)
        self.assertIn("x-request-id", {k.lower() for k, _ in fields})
        self.assertIn(b"Healthy", body)

    def test_raw_http_and_ambiguous_write_is_never_replayed(self):
        alpha, beta = self.origin(), self.origin()
        self.gateway([self.backend(alpha, "alpha"), self.backend(beta, "beta")])
        eventually(lambda: all(s["health"] == "ready" for s in self.report()["backends"]))
        path = "/a%2Fb//c?q=++%20&key=private"
        code, headers, data = call(self.stream, "GET", path)
        self.assertEqual((code, data), (200, path.encode()))
        self.assertEqual([v for k,v in headers if k.lower() == "set-cookie"], ["a=1", "b=2"])
        self.assertNotIn("x-hop", [k.lower() for k,v in headers])
        payload = b"value=++%20\x00\xff"
        self.assertEqual(call(self.stream, "POST", "/echo", payload, {"Connection": "x-drop", "X-Drop": "omit", "X-Forwarded-For": "omit"})[2], payload)
        forwarded = {k.lower(): v for k,v in beta.writes[0][1].items()}
        self.assertNotIn("x-drop", forwarded)
        self.assertNotIn("x-forwarded-for", forwarded)
        self.assertEqual(call(self.stream, "POST", "/commit", b"one write")[0], 502)
        self.assertEqual([p for s in (alpha,beta) for p,_,_ in s.writes].count("/commit"), 1)
        self.assertNotIn(b"key=private", call(self.admin, "GET", "/server-status?format=json")[2])

    def test_saturation_health_failure_and_recovery(self):
        origin = self.origin()
        self.gateway([self.backend(origin, "alpha")], max_in_flight_per_backend=1)
        eventually(lambda: self.report()["backends"][0]["health"] == "ready")
        with closing(http.client.HTTPConnection("127.0.0.1", self.stream, timeout=5)) as client:
            client.request("GET", "/hold")
            res = client.getresponse()
            self.assertEqual(res.read(6), b"start\n")
            self.assertEqual(self.report()["active"][0]["outcome"], "streaming")
            self.assertEqual(call(self.stream, "GET", "/busy")[0], 503)
            origin.release.set()
            res.read()
        origin.ready = False
        eventually(lambda: self.report()["backends"][0]["health"] == "down")
        self.assertEqual(call(self.stream, "GET", "/")[0], 503)
        origin.ready = True
        eventually(lambda: self.report()["backends"][0]["health"] == "ready")
        self.assertEqual(call(self.stream, "GET", "/")[0], 200)

    def test_named_application_public_authority_and_peer_across_protocols(self):
        origin = self.origin()
        pool = self.directory / "apps.json"
        registry = self.directory / "hosts"
        registry.mkdir()
        host = "localhost"
        ca, cert, key = create_certificates(self.directory)
        pool.write_text(json.dumps({"mode": "round_robin", "backends": [
            self.backend(origin, "shop-1", site="shop", application_host="probe.example.test"),
        ]}))
        with gateway_environment(pool, APERTURE_VHOST_DIR=str(registry)):
            subprocess.run([BINARY, "vhost:add", host, "--site", "shop"], check=True, capture_output=True, timeout=5)
            _, plain, _ = start_server(self.stack)
            _, secure, _ = start_server(self.stack, (cert, key))
        eventually(lambda: call(plain, "GET", "/", headers={"Host": host})[0] == 200)
        eventually(lambda: tls_request(secure, host, ca)[1] == 200)
        payload = b"raw\x00body"
        fields = [("x-forwarded-proto", "other"), ("client-ip", "192.0.2.1"),
                  ("x_forwarded_for", "192.0.2.2"), ("content-length", str(len(payload)))]
        cookies = "visit=1; cart=demo; lang=en"
        plain_fields = {**dict(fields), "Host": f"{host}:{plain}", "Cookie": cookies}
        self.assertEqual(call(plain, "POST", "/plain", payload, plain_fields)[2], payload)
        fields.extend([("cookie", "visit=1"), ("cookie", "cart=demo; lang=en")])

        tls = ssl.create_default_context(cafile=str(ca))
        tls.set_alpn_protocols(["h2"])
        with socket.create_connection(("127.0.0.1", secure), 4) as tcp:
            with tls.wrap_socket(tcp, server_hostname=host) as wire:
                client = H2Client(wire, secure, "https")
                stream = client.request("POST", "/h2", end_stream=False, headers=fields, host=host)
                client.send(stream, payload, end_stream=True)
                self.assertEqual(dict(client.event(stream, H2Headers).headers)[":status"], "200")
                self.assertEqual(client.event(stream, H2Data).data, payload)

        async def quic():
            config = QuicConfiguration(is_client=True, alpn_protocols=H3_ALPN, cafile=str(ca), server_name=host)
            async with connect("127.0.0.1", secure, configuration=config, create_protocol=H3Client) as client:
                stream = client.request(secure, "POST", "/h3", end_stream=False, headers=fields, host=host)
                client.send(stream, payload, end_stream=True)
                self.assertEqual(dict((await client.event(stream, H3Headers)).headers)[b":status"], b"200")
                self.assertEqual(await client.read(stream, len(payload)), payload)
        asyncio.run(quic())
        self.assertEqual([p for p, _, _ in origin.writes], ["/plain", "/h2", "/h3"])
        for path, raw, received in origin.writes:
            headers = {key.lower(): value for key, value in raw.items()}
            self.assertEqual(received, payload)
            self.assertEqual(raw.get_all("Cookie"), [cookies], path)
            self.assertEqual(headers["host"], f"{host}:{plain if path == '/plain' else secure}")
            self.assertEqual(headers["x-forwarded-proto"], "http" if path == "/plain" else "https")
            self.assertEqual(headers["x-forwarded-for"], "127.0.0.1")
            self.assertNotIn("x_forwarded_for", headers)
            self.assertNotIn("client-ip", headers)

    def test_application_host_requires_an_exact_dns_name_and_http_site(self):
        pool = self.directory / "invalid.json"
        registry = self.directory / "hosts"
        registry.mkdir()
        address = {"address": "127.0.0.1:12345"}
        for target, host, error in (
            (address, "shop.test", "named HTTP site"),
            ({**address, "site": "shop"}, "*.example.test", "exact DNS hostname"),
            ({"php_fpm_socket": "/tmp/php-fixture.sock", "site": "shop"}, "shop.test", "named HTTP site"),
        ):
            with self.subTest(target=target, host=host):
                pool.write_text(json.dumps({"mode": "round_robin", "backends": [
                    {**target, "name": "worker", "application_host": host},
                ]}))
                with gateway_environment(pool, APERTURE_VHOST_DIR=str(registry)):
                    result = subprocess.run([BINARY], capture_output=True, text=True, timeout=4)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(error, result.stderr)

    def test_verified_https_backend_and_upload_limit(self):
        ca, chain, key = create_certificates(self.directory)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(chain, key)
        trusted, mismatch = self.origin(tls), self.origin(tls)
        self.gateway([self.backend(trusted, "trusted", tls={"server_name":"localhost","ca_file":str(ca)}),
                      self.backend(mismatch, "mismatch", tls={"server_name":"wrong.test","ca_file":str(ca)})])
        eventually(lambda: [s["health"] for s in self.report()["backends"]] == ["ready","down"])
        self.assertEqual(call(self.stream, "GET", "/secure")[2], b"/secure")
        self.assertEqual(call(self.stream, "POST", "/", b"x" * (MAX_BODY_BYTES + 1))[0], 413)
        self.assertEqual(call(self.stream, "POST", "/", iter([b"x" * (16*1024)]*65))[0], 413)
        self.assertTrue(self.report()["backends"][0]["health"] == "ready")

    def test_http2_and_http3_route_to_the_same_backend_pool(self):
        ca, chain, key = create_certificates(self.directory)
        self.gateway([self.backend(self.origin(), "app")], frontend_tls=(chain, key))
        context = ssl.create_default_context(cafile=str(ca))
        def pool_ready():
            with closing(http.client.HTTPSConnection("127.0.0.1", self.admin, context=context, timeout=4)) as client:
                client.request("GET", "/server-status?format=json")
                return json.loads(client.getresponse().read())["backends"][0]["routing"] == "available"
        eventually(pool_ready)
        context.set_alpn_protocols(["h2"])
        with socket.create_connection(("127.0.0.1", self.stream), 4) as tcp:
            with context.wrap_socket(tcp, server_hostname="127.0.0.1") as wire:
                client = H2Client(wire, self.stream, "https")
                stream = client.request("GET", "/h2")
                self.assertEqual(dict(client.event(stream, H2Headers).headers)[":status"], "200")
                self.assertEqual(client.event(stream, H2Data).data, b"/h2")

        async def quic():
            config = QuicConfiguration(is_client=True, alpn_protocols=H3_ALPN, cafile=str(ca))
            async with connect("127.0.0.1", self.stream, configuration=config, create_protocol=H3Client) as client:
                stream = client.request(self.stream, "GET", "/h3")
                self.assertEqual(dict((await client.event(stream, H3Headers)).headers)[b":status"], b"200")
                self.assertEqual(await client.read(stream, 3), b"/h3")
        asyncio.run(quic())

    def test_control_outage_expires_and_auth_denial_excludes_immediately(self):
        node, owner, fabric = "a"*64, "b"*64, "c"*64
        origin, shop, control = self.origin(), self.origin(), self.origin()
        def live():
            now = int(time.time()*1000)
            return 200, {"schema_version":1, "fabric_id":fabric, "local_node_id":owner, "collected_at_ms":now, "nodes":[
                {"node_id":node,"kind":"peer","status":"online","last_seen_ms":now},
                {"node_id":owner,"kind":"local","status":"online","last_seen_ms":now}]}
        control.view = live
        registry = self.directory / "vhosts"
        registry.mkdir()
        with patch.dict(os.environ, {"APERTURE_VHOST_DIR": str(registry)}):
            self.gateway([self.backend(origin, "worker", node_id=node),
                          self.backend(shop, "shop-worker", node_id=node, site="shop")],
                         nucleus={"map_address": f"127.0.0.1:{control.server_port}", "token_env": "APERTURE_TEST_MAP_TOKEN",
                                  "fabric_id": fabric, "viewer_node_id": owner})
        readiness = "/_aperture/sites/shop/ready"
        eventually(lambda: call(self.admin, "HEAD", readiness)[0] == 204)
        control.view = lambda: (503, {})
        previous = control.reads
        eventually(lambda: control.reads > previous)
        self.assertEqual(call(self.stream, "GET", "/")[0], 200)
        eventually(lambda: self.report()["backends"][0]["membership"] == "expired")
        self.assertEqual(call(self.stream, "GET", "/")[0], 503)
        self.assertEqual(call(self.admin, "HEAD", readiness)[0], 503)
        control.view = live
        eventually(lambda: self.report()["backends"][0]["membership"] == "online")
        control.view = lambda: (401, {})
        eventually(lambda: self.report()["backends"][0]["membership"] == "unverified", seconds=3)
        self.assertEqual(call(self.stream, "GET", "/")[0], 503)
        self.assertEqual(call(self.admin, "HEAD", readiness)[0], 503)


if __name__ == "__main__":
    unittest.main()
