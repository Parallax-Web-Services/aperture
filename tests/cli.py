"""Use the installed-style CLI, with no build directory or port variables in the shell."""
from contextlib import contextmanager
from pathlib import Path
from select import select
import http.client
import os
import signal
import socket
import subprocess
import tempfile
import unittest
from urllib.parse import urlsplit

from streaming import BINARY


class HumanCli(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("APERTURE_")}
        self.env["PATH"] = str(BINARY.parent) + os.pathsep + self.env["PATH"]

    def cli(self, *args, success=True):
        result = subprocess.run(["aperture", *args], capture_output=True, text=True,
                                env=self.env, cwd=self.root, timeout=15)
        self.assertEqual(result.returncode == 0, success, result)
        return result.stdout if success else result.stderr

    @contextmanager
    def serve(self, *args, defaults=False):
        ports = [] if defaults else ["--port", "0", "--admin-port", "0"]
        with subprocess.Popen(["aperture", "serve", *args, *ports],
                              env=self.env, cwd=self.root, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, bufsize=0) as process:
            try:
                urls = []
                for name in ["Site", "Status", "Press"]:
                    self.assertTrue(select([process.stdout], [], [], 15)[0], "startup timed out")
                    line = process.stdout.readline().decode()
                    if not line:
                        self.fail(process.stderr.read().decode())
                    self.assertTrue(line.startswith(name), line)
                    if name != "Press":
                        urls.append(urlsplit(line.split()[1]).port)
                yield urls
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGINT)
                    try:
                        process.wait(timeout=8)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        raise
            self.assertEqual(process.returncode, 0, process.stderr.read())
        for port in urls:
            with self.assertRaises(ConnectionRefusedError):
                socket.create_connection(("127.0.0.1", port), timeout=2).close()

    def get(self, port, path="/", host="127.0.0.1"):
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            conn.request("GET", path, headers={"Host": host})
            response = conn.getresponse()
            return response.status, response.read()
        finally:
            conn.close()

    def test_help_version_and_usage_errors_work_without_valid_server_settings(self):
        self.env["APERTURE_MAX_CONNECTIONS"] = "invalid"
        self.assertIn("aperture serve", self.cli("--help"))
        self.assertIn("aperture serve", self.cli("list"))
        self.assertIn("--port", self.cli("help", "serve"))
        self.assertIn("hostname", self.cli("help", "vhost", "add").lower())
        self.assertTrue(self.cli("--version").startswith("aperture "))
        self.assertIn("serve", self.cli("sevre", success=False))
        self.assertIn("--port", self.cli("serve", "--port", "invalid", success=False))

    def test_welcome_and_status_with_no_implicit_file_serving(self):
        (self.root / "index.html").write_text("private")
        with self.serve() as (site, admin):
            self.assertIn(b"Aperture is running", self.get(site)[1])
            self.assertEqual(404, self.get(site, "/index.html")[0])
            self.assertIn("Uptime", self.cli("status", "--admin-port", str(admin)))
            self.assertIn("--port 0", self.cli("serve", "--port", str(site), success=False))
        self.assertIn("Cannot read", self.cli("status", "--admin-port", str(admin), success=False))

    def test_busy_default_ports_select_free_listeners_but_environment_ports_stay_strict(self):
        # A busy default on the test host should also trigger the fallback.
        import errno
        for port in (8080, 8081):
            listener = self.enterContext(socket.socket())
            try:
                listener.bind(("127.0.0.1", port))
                listener.listen()
            except OSError as exc:
                if exc.errno != errno.EADDRINUSE:
                    raise
        with self.serve(defaults=True) as (site, admin):
            self.assertNotIn(site, [8080, 8081])
            self.assertNotIn(admin, [8080, 8081])
            self.assertIn(b"Aperture is running", self.get(site)[1])
            self.assertIn("Uptime", self.cli("status", "--admin-port", str(admin)))
            self.env["APERTURE_STREAM_PORT"] = str(site)
            self.assertIn("in use", self.cli("serve", success=False))

    def test_public_directory_runs_in_the_static_worker(self):
        folder = self.root / "my public files"
        folder.mkdir()
        (folder / "index.html").write_text("my site")
        (self.root / "private").write_text("secret")
        (folder / "escape").symlink_to(self.root / "private")
        with self.serve(folder.name) as (site, admin):
            self.assertEqual((200, b"my site"), self.get(site))
            self.assertNotEqual(200, self.get(site, "/escape")[0])
            self.assertEqual(403, self.get(site, host="not-local.test")[0])
            self.assertIn("static", self.cli("status", "--admin-port", str(admin)))

    def test_wrong_directory_and_mixed_launch_modes_are_rejected(self):
        self.assertIn("index.html", self.cli("serve", ".", success=False))
        (self.root / "index.php").write_text("<?php echo 'private';")
        self.assertIn("--laravel", self.cli("serve", ".", success=False))
        self.assertIn("artisan", self.cli("serve", "--laravel", ".", success=False))
        self.assertIn("--config", self.cli("serve", ".", "--config", "pool.json", success=False))

    def test_register_a_hostname_without_exporting_shell_variables(self):
        self.assertIn("shop.test is parked", self.cli("vhost", "add", "shop.test", "--registry", "hosts"))
        with self.serve("--registry", "hosts") as (site, admin):
            self.assertIn(b"shop.test is parked", self.get(site, host="shop.test")[1])
            self.assertIn("not declared", self.cli("vhost", "bind", "shop.test", "--site",
                          "shop", "--registry", "hosts", "--admin-port", str(admin), success=False))


if __name__ == "__main__":
    unittest.main()
