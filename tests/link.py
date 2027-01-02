"""Verify local links over loopback TLS without changing DNS or trusting a CA globally."""

from contextlib import contextmanager
from pathlib import Path
from select import select
from urllib.parse import urlsplit
import http.client
import os
import shutil
import signal
import socket
import ssl
import stat
import subprocess
import tempfile
import unittest

from streaming import BINARY


class LocalHttps(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.project = self.home / "My Local Site"
        self.project.mkdir()
        self.data = self.home / "data"
        self.cache = self.data / "parallax/aperture/https"
        self.ca = self.home / "test-ca"
        # Exercise the OpenSSL fallback even on machines with mkcert installed.
        tools = self.home / "bin"
        tools.mkdir()
        for command in ("openssl", "bwrap", "php"):
            (tools / command).symlink_to(shutil.which(command))
        self.env = dict(PATH=str(tools), HOME=str(self.home), CAROOT=str(self.ca),
                        XDG_DATA_HOME=str(self.data))

    @contextmanager
    def link(self, *args):
        command = [BINARY, "link", *args, "--port", "0", "--admin-port", "0"]
        with subprocess.Popen(command, env=self.env, cwd=self.project, bufsize=0,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
            try:
                urls = []
                for key in ("Site", "Status"):
                    self.assertTrue(select([process.stdout], [], [], 25)[0], "link timed out")
                    line = process.stdout.readline().decode()
                    if not line:
                        self.fail(process.stderr.read().decode())
                    self.assertTrue(line.startswith(key), line)
                    urls.append(urlsplit(line.split()[1]))
                self.assertEqual("https", urls[0].scheme)
                self.assertEqual("http", urls[1].scheme)
                self.assertEqual("127.0.0.1", urls[1].hostname)
                yield urls
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGINT)
                    try:
                        process.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        raise
            self.assertEqual(0, process.returncode, process.stderr.read())
            for url in urls:
                with self.assertRaises(ConnectionRefusedError):
                    socket.create_connection(("127.0.0.1", url.port), timeout=2).close()

    def request(self, site, host=None, sni=None, ca=None):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.load_verify_locations(cafile=ca or self.cache / site.hostname / "self.pem")
        if sni:
            # Send a different SNI to test server-side rejection while still verifying the chain.
            context.check_hostname = False
        with socket.create_connection(("127.0.0.1", site.port), timeout=5) as sock:
            with context.wrap_socket(sock, server_hostname=sni or site.hostname) as wire:
                wire.sendall(f"GET / HTTP/1.1\r\nHost: {host or site.netloc}\r\n"
                             "X-Forwarded-Proto: http\r\nConnection: close\r\n\r\n".encode())
                with http.client.HTTPResponse(wire) as response:
                    response.begin()
                    return response.status, response.read()

    def test_folder_name_https_cache_and_authority_checks(self):
        (self.project / "index.html").write_text("local site")
        with self.link() as (site, status):
            self.assertEqual("my-local-site.localhost", site.hostname)
            identity = self.cache / site.hostname
            cert = (identity / "self.pem").read_bytes()
            self.assertEqual(0o700, stat.S_IMODE(identity.stat().st_mode))
            self.assertEqual(0o600, stat.S_IMODE((identity / "self-key.pem").stat().st_mode))
            self.assertEqual((200, b"local site"), self.request(site))
            self.assertEqual(421, self.request(site, host="elsewhere.localhost")[0])
            self.assertEqual(421, self.request(site, host=site.hostname)[0])
            self.assertEqual(421, self.request(site, sni="elsewhere.localhost")[0])
            report = subprocess.check_output([BINARY, "status", "--admin-port", str(status.port)],
                                             env=self.env, cwd=self.project, timeout=10)
            self.assertIn(b"static", report)
        with self.link("my-local-site") as (site, _):
            self.assertEqual(cert, (self.cache / site.hostname / "self.pem").read_bytes())
        self.assertEqual(["index.html"], os.listdir(self.project))
        self.assertFalse(self.ca.exists())

    def test_linked_php_receives_public_host_port_and_scheme(self):
        for path in ["artisan", "bootstrap/app.php", "vendor/autoload.php", "public/index.php"]:
            target = self.project / path
            target.parent.mkdir(exist_ok=True)
            target.touch()
        (self.project / "public/index.php").write_text("""<?php
            echo $_SERVER['HTTP_HOST'].' '.$_SERVER['HTTPS'].' '.$_SERVER['SERVER_PORT'];
        """)
        with self.link("shop.test") as (site, _):
            self.assertEqual("shop.test", site.hostname)
            self.assertEqual((200, f"{site.netloc} on {site.port}".encode()), self.request(site))

    def test_invalid_names_and_external_bind_are_rejected_before_issuance(self):
        for name in ("shop.example.com", "*.test", "shop:9443", "../shop.test", "127.0.0.1"):
            result = subprocess.run([BINARY, "link", name], env=self.env, cwd=self.project,
                                    capture_output=True, timeout=5)
            self.assertNotEqual(0, result.returncode)
            self.assertIn(b"local name", result.stderr)
        result = subprocess.run([BINARY, "link"], cwd=self.project, capture_output=True,
                                env={**self.env, "APERTURE_STREAM_BIND": "0.0.0.0"}, timeout=5)
        self.assertNotEqual(0, result.returncode)
        self.assertIn(b"APERTURE_STREAM_BIND", result.stderr)
        self.assertFalse(self.data.exists())

    def test_no_certificate_is_created_when_a_site_is_missing(self):
        result = subprocess.run([BINARY, "link"], env=self.env, cwd=self.project,
                                capture_output=True, timeout=5)
        self.assertNotEqual(0, result.returncode)
        self.assertIn(b"aperture link", result.stderr)
        self.assertFalse(self.data.exists())

    def test_cache_must_be_outside_the_project(self):
        (self.project / "index.html").write_text("local site")
        self.data.symlink_to(self.project)
        result = subprocess.run([BINARY, "link"], env=self.env, cwd=self.project,
                                capture_output=True, timeout=5)
        self.assertNotEqual(0, result.returncode)
        self.assertIn(b"outside the project", result.stderr)
        self.assertEqual(["index.html"], os.listdir(self.project))

    @unittest.skipUnless(shutil.which("mkcert"), "mkcert unavailable")
    def test_mkcert_issues_for_the_current_local_authority(self):
        (self.project / "index.html").write_text("shop")
        self.env["PATH"] = os.environ["PATH"]
        with self.link("shop") as (site, _):
            self.assertEqual("shop.localhost", site.hostname)
            self.assertEqual((200, b"shop"), self.request(site, ca=self.ca / "rootCA.pem"))
            cert = (self.cache / site.hostname / "mkcert.pem").read_bytes()
        with self.link("shop") as (site, _):
            self.assertEqual(cert, (self.cache / site.hostname / "mkcert.pem").read_bytes())
        self.ca = self.home / "replacement-ca"
        self.env["CAROOT"] = str(self.ca)
        with self.link("shop") as (site, _):
            self.assertNotEqual(cert, (self.cache / site.hostname / "mkcert.pem").read_bytes())
            self.assertEqual((200, b"shop"), self.request(site, ca=self.ca / "rootCA.pem"))


if __name__ == "__main__":
    unittest.main()
