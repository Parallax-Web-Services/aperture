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

    def test_explicit_welcome_and_status_skip_project_detection(self):
        (self.root / "index.html").write_text("private")
        with self.serve("--welcome") as (site, admin):
            self.assertIn(b"Aperture is running", self.get(site)[1])
            self.assertEqual(404, self.get(site, "/index.html")[0])
            self.assertIn("Uptime", self.cli("status", "--admin-port", str(admin)))
            self.assertIn("--port 0", self.cli("serve", "--welcome", "--port", str(site), success=False))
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

    def test_auto_static_uses_only_the_public_site_and_keeps_the_sandbox(self):
        (self.root / ".env").write_text("secret")
        (self.root / "index.html").write_text("top level")
        with self.serve() as (site, admin):
            self.assertEqual((200, b"top level"), self.get(site))
            self.assertNotEqual(200, self.get(site, "/.env")[0])
            self.assertIn("static", self.cli("status", "--admin-port", str(admin)))
        (self.root / "package.json").write_text("{}")
        self.assertIn("source tree", self.cli("serve", success=False))
        for name in ["public", "dist", "build"]:
            folder = self.root / name
            folder.mkdir()
            (folder / "index.html").write_text(name)
            with self.serve() as (site, _):
                self.assertEqual((200, name.encode()), self.get(site))
                self.assertNotEqual(200, self.get(site, "/package.json")[0])
            folder.rename(self.root / ("old-" + name))
        for name in ["dist", "public"]:
            (self.root / ("old-" + name)).rename(self.root / name)
        self.assertIn("Multiple static sites", self.cli("serve", success=False))
        with self.serve("dist") as (site, _):
            self.assertEqual((200, b"dist"), self.get(site))

    def test_auto_laravel_uses_public_and_preserves_application_routes(self):
        for name in ["artisan", "bootstrap/app.php", "public/index.php"]:
            file = self.root / name
            file.parent.mkdir(exist_ok=True)
            file.touch()
        self.assertIn("composer install", self.cli("serve", success=False))
        (self.root / "vendor").mkdir()
        (self.root / "vendor/autoload.php").touch()
        (self.root / ".env").write_text("private")
        (self.root / "public/index.php").write_text(
            "<?php echo $_SERVER['REQUEST_URI'].' '.$_SERVER['HTTP_HOST'];")
        (self.root / "public/demo.css").write_text("body {}")
        (self.root / "public/escape.css").symlink_to(self.root / ".env")
        with self.serve() as (site, admin):
            self.assertEqual((200, b"/forum?sort=new 127.0.0.1"), self.get(site, "/forum?sort=new"))
            self.assertEqual((200, b"body {}"), self.get(site, "/demo.css"))
            for path in ["/.env", "/%2eenv", "/vendor/autoload.php", "/escape.css"]:
                self.assertEqual(404, self.get(site, path)[0])
            self.assertEqual(403, self.get(site, host="other.test")[0])
            self.assertIn("laravel", self.cli("status", "--admin-port", str(admin)))
        (self.root / "wp-config.php").touch()
        self.assertIn("Laravel and WordPress", self.cli("serve", success=False))
        with self.serve("--laravel", ".") as (site, _):
            self.assertEqual((200, b"/ 127.0.0.1"), self.get(site))

    def test_wordpress_routes_pages_scripts_and_assets_without_serving_private_files(self):
        for name in ["wp-load.php", "wp-blog-header.php", "wp-admin/index.php", "wp-includes/demo.js"]:
            file = self.root / name
            file.parent.mkdir(exist_ok=True)
            file.write_text("asset")
        (self.root / "index.php").write_text("<?php echo 'page '.$_SERVER['REQUEST_URI'];")
        (self.root / "wp-login.php").write_text("<?php echo 'login';")
        (self.root / "wp-config.php.bak").write_text("secret")
        (self.root / "wp-config.php.html").write_text("secret")
        self.assertIn("wp-config.php", self.cli("serve", success=False))
        (self.root / "wp-config.php").write_text("<?php echo 'secret';")
        for args in [(), ("--wordpress", ".")]:
            with self.serve(*args) as (site, admin):
                self.assertEqual((200, b"page /hello/?q=1"), self.get(site, "/hello/?q=1"))
                self.assertEqual((200, b"login"), self.get(site, "/wp-login.php"))
                self.assertEqual((200, b"asset"), self.get(site, "/wp-includes/demo.js"))
                for path in ["/wp-config.php", "/wp-config.php.bak", "/wp-config.php.html", "/.git/config", "/wp-load.php"]:
                    self.assertEqual(404, self.get(site, path)[0])
                self.assertIn("wordpress", self.cli("status", "--admin-port", str(admin)))
        self.assertIn("--wordpress", self.cli("serve", "--wordpress", ".", "--registry", "hosts", success=False))

    def test_detection_never_overrides_gateway_settings_or_runs_unknown_php(self):
        (self.root / "index.html").write_text("private")
        (self.root / "index.php").write_text("<?php touch('executed');")
        self.assertIn("Unrecognized PHP", self.cli("serve", success=False))
        self.env["APERTURE_STREAM_BIND"] = "127.0.0.1"
        with self.serve() as (site, _):
            self.assertIn(b"Aperture is running", self.get(site)[1])
        self.assertFalse((self.root / "executed").exists())

    def test_register_a_hostname_without_exporting_shell_variables(self):
        self.assertIn("shop.test is parked", self.cli("vhost", "add", "shop.test", "--registry", "hosts"))
        with self.serve("--registry", "hosts") as (site, admin):
            self.assertIn(b"shop.test is parked", self.get(site, host="shop.test")[1])
            self.assertIn("not declared", self.cli("vhost", "bind", "shop.test", "--site",
                          "shop", "--registry", "hosts", "--admin-port", str(admin), success=False))


if __name__ == "__main__":
    unittest.main()
