"""Compare a sandboxed Aperture site over its public gateway with Apache 2.4.52."""

import asyncio
import http.client
import importlib.util
import json
import os
import socket
import ssl
import subprocess
import tempfile
import time
import unittest
from contextlib import ExitStack, closing
from pathlib import Path
from select import select
from unittest.mock import patch
from urllib.parse import urlsplit

from streaming import BINARY, start_server, stop_server


def fetch(port, path, method="GET", headers=None):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=4)) as client:
        client.request(method, path, headers=headers or {})
        response = client.getresponse()
        return response.status, dict((k.lower(), v) for k, v in response.getheaders()), response.read()


def wait_for(check, message, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            if check():
                return
        except (ConnectionError, http.client.HTTPException, TimeoutError):
            pass
        time.sleep(0.05)
    raise AssertionError(message)


def gateway_environment(config, **settings):
    base = {key: value for key, value in os.environ.items() if not key.startswith("APERTURE_")}
    return patch.dict(os.environ, {**base, "APERTURE_BALANCER_CONFIG": str(config),
                                   "APERTURE_STREAM_BIND": "127.0.0.1", **settings}, clear=True)


def start_worker(stack, public):
    log = stack.enter_context(tempfile.TemporaryFile())
    proc = stack.enter_context(subprocess.Popen(
        [BINARY.with_name("aperture-static"), public], stdout=subprocess.PIPE, stderr=log
    ))
    stack.callback(stop_server, proc)
    if select([proc.stdout], [], [], 8)[0]:
        name, _, url = proc.stdout.readline().decode().strip().partition(" ")
        address = urlsplit(url)
        if name == "static" and address.hostname == "127.0.0.1" and address.port:
            return address.port
    log.seek(0)
    raise AssertionError("Static sandbox did not start: " + log.read().decode())


def start_apache(stack, directory, public, *, extra_config="", readiness_path="/index.html"):
    binary = "/usr/sbin/apache2"
    version = subprocess.check_output([binary, "-v"], text=True)
    if "Apache/2.4.52 (Ubuntu)" not in version:
        raise RuntimeError("This differential fixture requires Ubuntu Apache 2.4.52")
    with closing(socket.socket()) as reserved:
        reserved.bind(("127.0.0.1", 0))
        port = reserved.getsockname()[1]
    modules = "/usr/lib/apache2/modules"
    config = directory / "httpd.conf"
    config.write_text(f"""
ServerRoot "{directory}"
DefaultRuntimeDir "{directory}"
PidFile "{directory}/httpd.pid"
Listen 127.0.0.1:{port}
ServerName localhost
LoadModule mpm_event_module {modules}/mod_mpm_event.so
LoadModule authz_core_module {modules}/mod_authz_core.so
LoadModule mime_module {modules}/mod_mime.so
LoadModule dir_module {modules}/mod_dir.so
LoadModule autoindex_module {modules}/mod_autoindex.so
User #{os.geteuid() or 65534}
Group #{os.getegid() or 65534}
ErrorLog "{directory}/httpd.log"
ServerLimit 1
StartServers 1
ThreadsPerChild 8
MaxRequestWorkers 8
KeepAlive Off
FileETag None
MaxRanges 1
TypesConfig /dev/null
AddType text/html .html
AddType text/plain .txt
AddType image/png .png
DirectoryIndex index.html
DocumentRoot "{public}"
<Directory />
    AllowOverride None
    Require all denied
</Directory>
<Directory "{public}">
    Options None
    AllowOverride None
    Require all granted
</Directory>
<FilesMatch "(^\\.|\\.php$)">
    Require all denied
</FilesMatch>
<DirectoryMatch "/\\.">
    Require all denied
</DirectoryMatch>
{extra_config}
""")
    subprocess.run([binary, "-t", "-f", config], check=True, capture_output=True)
    proc = stack.enter_context(subprocess.Popen([binary, "-X", "-f", config]))
    stack.callback(stop_server, proc)
    wait_for(lambda: fetch(port, readiness_path)[0] == 200, "Apache reference failed to serve the release")
    return port


class StaticSiteTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        stack = ExitStack()
        cls.addClassCleanup(stack.close)
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        directory.chmod(0o755)
        public = directory / "public"
        public.mkdir()
        for name in ["assets", "guide", "empty", ".private"]:
            (public / name).mkdir()
        files = {
            "index.html": b"<h1>Aperture static site</h1>\n",
            "guide/index.html": b"<h1>Guide</h1>\n",
            "assets/release notes.txt": b"release notes\n",
            "assets/blank.txt": b"",
            "assets/data.png": bytes(range(256)) * 4097,
            ".private/note.txt": b"private fixture",
            ".htaccess": b"# inactive with AllowOverride None\n",
            "index.php": b"<?php /* private fixture */",
        }
        for name, data in files.items():
            path = public / name
            path.write_bytes(data)
            os.utime(path, (1700000000, 1700000000))
        private = directory / "other-site.txt"
        private.write_text("sibling fixture")
        (public / "linked.txt").symlink_to(private)
        (public / "linked-directory").symlink_to(public / "guide", target_is_directory=True)
        os.link(private, public / "hardlink.txt")
        os.mkfifo(public / "pipe.txt")
        cls.origin = start_worker(stack, public)
        cls.reference = start_apache(stack, directory, public)
        config = directory / "pool.json"
        cls.config = config
        config.write_text(json.dumps({"mode": "round_robin", "backends": [
            {"name": "static-a", "address": f"127.0.0.1:{cls.origin}", "health_path": "/index.html"}
        ]}))
        with gateway_environment(config):
            _, cls.gateway, cls.admin = start_server(stack)
        wait_for(lambda: fetch(cls.gateway, "/")[0] == 200, "Gateway did not admit the site")

    def compare(self, path, expected_status, method="GET", headers=None):
        status, actual, body = fetch(self.gateway, path, method, headers)
        reference_status, reference, reference_body = fetch(self.reference, path, method, headers)
        self.assertEqual(reference_status, expected_status, path)
        self.assertEqual(status, reference_status, path)
        if status in (200, 206):
            self.assertEqual(body, reference_body, path)
            for field in ("content-type", "content-length", "last-modified", "content-range"):
                self.assertEqual(actual.get(field), reference.get(field), (path, field))
        elif status == 301:
            target, expected = urlsplit(actual["location"]), urlsplit(reference["location"])
            self.assertEqual((target.path, target.query), (expected.path, expected.query))
            self.assertFalse(target.netloc)
        elif status == 304 or method == "HEAD":
            self.assertEqual((body, reference_body), (b"", b""))
        else:
            self.assertNotIn(b"sibling fixture", body)
        return actual

    def test_file_bytes_head_and_query(self):
        for path in ["/", "/index.html?campaign=sample", "/guide/", "/assets/release%20notes.txt", "/assets/data.png"]:
            for method in ("GET", "HEAD"):
                with self.subTest(path=path, method=method):
                    self.compare(path, 200, method)

    def test_directory_redirect_and_access(self):
        self.compare("/guide?print=1", 301)
        for path, status in [
            ("/empty/", 403), ("/missing.txt", 404), ("/assets%2Fdata.png", 404),
            ("/linked.txt", 403), ("/linked-directory/index.html", 403),
            ("/.htaccess", 403), ("/.private/note.txt", 403), ("/index.php", 403)
        ]:
            with self.subTest(path=path):
                self.compare(path, status)

    def test_ranges_and_validators(self):
        path = "/assets/data.png"
        modified = self.compare(path, 200, "HEAD")["last-modified"]
        for request_headers, status in [
            ({"Range": "bytes=10-27"}, 206),
            ({"Range": "bytes=-16"}, 206),
            ({"Range": "bytes=1048800-"}, 206),
            ({"Range": "bytes=1048832-"}, 416),
            ({"Range": "bytes=1-2", "If-Range": modified}, 206),
            ({"Range": "bytes=1-2", "If-Range": "Thu, 01 Jan 1970 00:00:00 GMT"}, 200),
            ({"If-Modified-Since": modified}, 304),
            ({"If-Unmodified-Since": "Thu, 01 Jan 1970 00:00:00 GMT"}, 200),
            ({"If-Unmodified-Since": "Tue, 01 Jan 2019 00:00:00 GMT"}, 412),
            ({"If-Modified-Since": "Fri, 01 Jan 2100 00:00:00 GMT"}, 200),
            ({"Range": "bytes=0-"}, 206),
            ({"If-Match": '"other"'}, 412),
            ({"If-None-Match": "*"}, 304),
        ]:
            with self.subTest(request_headers=request_headers):
                self.compare(path, status, headers=request_headers)
        self.compare(path, 206, "HEAD", headers={"Range": "bytes=1-12"})

    def test_empty_file_and_read_only_profile(self):
        self.compare("/assets/blank.txt", 200)
        self.compare("/assets/blank.txt", 200, headers={"Range": "bytes=0-"})
        for path in ["/hardlink.txt", "/pipe.txt"]:
            with self.subTest(path=path):
                self.assertEqual(fetch(self.gateway, path)[0], 403)
        status, headers, _ = fetch(self.gateway, "/index.html", "POST")
        self.assertEqual(status, 405)
        self.assertEqual(headers["allow"], "GET, HEAD")
        self.compare("/index.html", 200)

    def test_admin_status_names_the_responding_worker(self):
        self.assertEqual(fetch(self.gateway, "/guide/index.html?private=omit")[2], b"<h1>Guide</h1>\n")
        report = json.loads(fetch(self.admin, "/server-status?format=json")[2])
        self.assertEqual(report["recent"][0]["backend"], "static-a")
        self.assertEqual(report["recent"][0]["path"], "/guide/index.html")
        self.assertEqual(report["recent"][0]["status"], 200)

    def test_running_worker_keeps_its_admitted_release(self):
        with ExitStack() as stack:
            directory = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            public = directory / "current"
            public.mkdir()
            (public / "index.html").write_bytes(b"first release")
            old_port = start_worker(stack, public)
            public.rename(directory / "retired")
            public.mkdir()
            (public / "index.html").write_bytes(b"second release")
            new_port = start_worker(stack, public)
            self.assertEqual(fetch(old_port, "/")[2], b"first release")
            self.assertEqual(fetch(new_port, "/")[2], b"second release")

    def test_registered_hostnames_serve_separate_releases(self):
        with ExitStack() as stack:
            directory = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            second = directory / "shop"
            second.mkdir()
            (second / "index.html").write_text("shop home")
            shop = start_worker(stack, second)
            registry = directory / "hosts"
            registry.mkdir()
            pool = directory / "sites.json"
            pool.write_text(json.dumps({"mode": "round_robin", "backends": [
                {"name": site + "-1", "site": site, "address": f"127.0.0.1:{port}", "health_path": "/index.html"}
                for site, port in [("docs", self.origin), ("shop", shop)]
            ]}))
            with gateway_environment(pool, APERTURE_VHOST_DIR=str(registry)):
                for site in ["docs", "shop"]:
                    subprocess.run([BINARY, "vhost:add", f"{site}.example.test", "--site", site],
                                   check=True, capture_output=True, timeout=5)
                _, gateway, admin = start_server(stack)
            def ready():
                report = json.loads(fetch(admin, "/server-status?format=json")[2])
                return all(row["routing"] == "available" for row in report["backends"])
            wait_for(ready, "both static sites did not become ready")
            docs_host = {"Host": "docs.example.test"}
            shop_host = {"Host": "shop.example.test"}
            self.assertEqual(fetch(gateway, "/", headers=shop_host)[2], b"shop home")
            self.assertEqual(fetch(gateway, "/guide/", headers=docs_host)[2], b"<h1>Guide</h1>\n")
            self.assertEqual(fetch(gateway, "/guide/", headers=shop_host)[0], 404)
            self.assertEqual(fetch(gateway, "/", headers={"Host": "unregistered.example.test"})[0], 503)

    def test_generated_error_html_preserves_method_and_range_headers(self):
        browser = {"Accept": "text/html"}
        status, headers, body = fetch(self.gateway, "/index.html", "POST", browser)
        self.assertEqual((status, headers["allow"]), (405, "GET, HEAD"))
        self.assertIn(b"Method Not Allowed", body)
        status, headers, body = fetch(self.gateway, "/index.html", headers={**browser, "Range": "bytes=999999-"})
        self.assertEqual(status, 416)
        self.assertTrue(headers["content-range"].startswith("bytes */"))
        self.assertIn(b"HTTP 416", body)

    @unittest.skipUnless(importlib.util.find_spec("aioquic") and importlib.util.find_spec("h2"),
                         "install the protocol test dependencies for the TLS transports")
    def test_static_ranges_over_http2_and_http3(self):
        from protocols import (H2Client, H2Data, H2Headers, H3_ALPN, H3Client, H3Headers,
                               QuicConfiguration, connect, create_certificates)
        with ExitStack() as stack:
            directory = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            ca, cert, key = create_certificates(directory)
            with gateway_environment(self.config):
                _, port, _ = start_server(stack, (cert, key))
            tls = ssl.create_default_context(cafile=str(ca))

            def ready():
                with closing(http.client.HTTPSConnection("127.0.0.1", port, timeout=3, context=tls)) as client:
                    client.request("HEAD", "/index.html")
                    return client.getresponse().status == 200

            wait_for(ready, "TLS gateway did not admit the static release")
            tls.set_alpn_protocols(["h2"])
            path = "/assets/data.png"
            requested = [("range", "bytes=10-27")]
            with socket.create_connection(("127.0.0.1", port), 4) as tcp:
                with tls.wrap_socket(tcp, server_hostname="127.0.0.1") as wire:
                    client = H2Client(wire, port, "https")
                    stream = client.request("GET", path, headers=requested)
                    headers = dict(client.event(stream, H2Headers).headers)
                    self.assertEqual((headers[":status"], headers["content-length"]), ("206", "18"))
                    payload = bytearray()
                    while len(payload) < 18:
                        payload.extend(client.event(stream, H2Data).data)
                    self.assertEqual(payload, bytes(range(10, 28)))

            async def quic():
                conf = QuicConfiguration(is_client=True, alpn_protocols=H3_ALPN, cafile=str(ca))
                async with connect("127.0.0.1", port, configuration=conf, create_protocol=H3Client) as client:
                    stream = client.request(port, "GET", path, headers=requested)
                    headers = dict((await client.event(stream, H3Headers)).headers)
                    self.assertEqual((headers[b":status"], headers[b"content-length"]), (b"206", b"18"))
                    self.assertEqual(await client.read(stream, 18), bytes(range(10, 28)))
            asyncio.run(quic())


if __name__ == "__main__":
    unittest.main()
