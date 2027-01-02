"""Serve the same unmodified site fragment through Aperture and each reference server."""
from contextlib import contextmanager
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import unittest

from static_site import fetch, wait_for
from streaming import BINARY, stop_server


def unused_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


class StaticConfiguration(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.root.chmod(0o755)
        self.site = self.root / "public files"
        self.site.mkdir()
        (self.site / "index.html").write_text("one unchanged site")
        (self.site / "guide").mkdir()
        (self.site / "guide/index.html").write_text("guide")
        self.config = self.root / "site.conf"
        self.port = unused_port()
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("APERTURE_")}
        self.command = [BINARY, "serve", "--config", self.config, "--admin-port", "0"]
        self.apache = f"""# A single default virtual host
Listen 127.0.0.1:{self.port}
<VirtualHost *:{self.port}>
    ServerName localhost
    DocumentRoot "{self.site}"
    DirectoryIndex index.html
    <Directory "{self.site}">
        Options None
        AllowOverride None
        Require all granted
    </Directory>
</VirtualHost>
"""
        self.nginx = f"""# Existing Nginx server block
server {{
    listen 127.0.0.1:{self.port} default_server;
    server_name localhost;
    root "{self.site}"; # quoted paths and trailing comments
    index index.html;
    location / {{ try_files $uri $uri/ =404; }}
}}
"""

    @contextmanager
    def running(self, command, port, index=b"one unchanged site"):
        with subprocess.Popen(command, env=self.env, cwd=self.root,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            def ready():
                if proc.poll() is not None:
                    self.fail(proc.stderr.read().decode())
                return fetch(port, "/")[2] == index

            try:
                wait_for(ready, f"no response from {command[0]}")
                yield
            finally:
                stop_server(proc)

    def test_both_dialects_use_their_listener_without_rewriting_the_file(self):
        for content in [self.apache, self.nginx, f"events {{}} http {{ {self.nginx} }}"]:
            with self.subTest(content=content):
                self.config.write_text(content)
                before = self.config.stat().st_mtime_ns
                with self.running(self.command, self.port):
                    self.assertEqual(fetch(self.port, "/guide/")[2], b"guide")
                    self.assertEqual(fetch(self.port, "/missing")[0], 404)
                    self.assertEqual(fetch(self.port, "/", headers={"Host": "other.example"})[0], 403)
                self.assertEqual(self.config.read_text(), content)
                self.assertEqual(self.config.stat().st_mtime_ns, before)

    def test_explicit_port_can_preview_a_site_without_taking_its_port(self):
        with socket.socket() as occupied:
            occupied.bind(("127.0.0.1", 0))
            occupied.listen()
            self.config.write_text(self.nginx.replace(str(self.port), str(occupied.getsockname()[1])))
            with self.running([*self.command, "--port", str(self.port)], self.port):
                self.assertEqual(fetch(self.port, "/")[0], 200)

    def test_restart_uses_edits_to_the_original_apache_file(self):
        source = self.root / "httpd.conf"
        self.config.symlink_to(source)
        second = self.root / "second"
        second.mkdir()
        (second / "index.html").write_bytes(b"another site")
        for root, expected in [(self.site, b"one unchanged site"), (second, b"another site")]:
            source.write_text(f'Listen {self.port}\ndocumentroot "{root}"\n')
            with self.running(self.command, self.port, expected):
                self.assertEqual(fetch(self.port, "/index.html")[2], expected)
            self.assertTrue(self.config.is_symlink())

    def test_unsupported_or_ambiguous_config_fails_closed_with_source_location(self):
        for content, line, reason in [
            (self.nginx.replace("index index.html;", "deny all;"), 6, "deny"),
            (self.nginx.replace("index index.html;", "include rules.conf;"), 6, "include"),
            (self.nginx.replace("$uri/ =404", "$uri/ /index.html"), 7, "try_files"),
            (self.nginx.replace(str(self.site), "$prefix/public"), 5, "literal"),
            (self.nginx.replace("default_server", "ssl"), 3, "listen"),
            (self.nginx.replace("location /", "location /private"), 7, "location"),
            (self.nginx.replace("index index.html;", "root /other;"), 6, "multiple"),
            (self.nginx + "server {}", 9, "server"),
            (self.nginx.replace("index index.html;", "index index.php;"), 6, "index"),
            (self.nginx.rstrip()[:-1], 7, "unclosed"),
            (self.apache.replace("all granted", "all denied"), 10, "Require"),
            (self.apache.replace("AllowOverride None", "AllowOverride All"), 9, "AllowOverride"),
            (self.apache.replace("DirectoryIndex", "RewriteRule"), 6, "RewriteRule"),
            (self.apache.replace("DirectoryIndex", "Include"), 6, "Include"),
            (self.apache.replace("<Directory ", "<Directory /private"), 7, "quote"),
            (self.apache.replace(f'<Directory "{self.site}">', "<Directory /private>"), 7, "match"),
            (self.apache.replace(f"*:{self.port}", "*:1"), 3, "same port"),
            (self.apache.rstrip().rsplit("\n", 1)[0], 11, "unclosed"),
        ]:
            with self.subTest(reason=reason):
                self.reject(content, line, reason)
        (self.site / ".htaccess").write_text("Require all denied")
        self.reject(self.apache.replace("AllowOverride None", ""), 5, ".htaccess")

    def reject(self, content, line, reason):
        self.config.write_text(content)
        result = subprocess.run(self.command, env=self.env, cwd=self.root,
                                capture_output=True, timeout=5, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"{self.config}:{line}:", result.stderr)
        self.assertIn(reason, result.stderr)

    def compare(self, site, reference):
        self.config.write_text(site)
        cases = [("/", "GET"), ("/guide/", "GET"), ("/index.html?q=1", "HEAD"),
                 ("/missing.html", "GET")]

        def observations():
            results = []
            for path, method in cases:
                status, headers, body = fetch(self.port, path, method=method)
                fields = ("content-type", "content-length", "last-modified")
                results.append((status, [headers.get(h) for h in fields], body) if status == 200
                               else status)
            return results

        with self.running(reference, self.port):
            expected = observations()
        with self.running(self.command, self.port):
            self.assertEqual(observations(), expected)
        self.assertEqual(self.config.read_text(), site)

    def test_apache_reference(self):
        binary = "/usr/sbin/apache2"
        if not Path(binary).is_file():
            self.skipTest("Ubuntu Apache 2.4.52 is unavailable")
        self.assertIn("Apache/2.4.52 (Ubuntu)", subprocess.check_output([binary, "-v"], text=True))
        wrapper = self.root / "httpd.conf"
        modules = "/usr/lib/apache2/modules"
        wrapper.write_text(f"""
ServerRoot "{self.root}"
DefaultRuntimeDir "{self.root}"
ServerName localhost
PidFile "{self.root}/httpd.pid"
LoadModule mpm_event_module {modules}/mod_mpm_event.so
LoadModule authz_core_module {modules}/mod_authz_core.so
LoadModule mime_module {modules}/mod_mime.so
LoadModule dir_module {modules}/mod_dir.so
User #{os.geteuid() or 65534}
Group #{os.getegid() or 65534}
ErrorLog "{self.root}/httpd.log"
TypesConfig /dev/null
AddType text/html .html
Include "{self.config}"
""")
        self.compare(self.apache, [binary, "-X", "-f", wrapper])

    def test_nginx_reference(self):
        binary = os.environ.get("NGINX_REFERENCE", "/usr/sbin/nginx")
        if not Path(binary).is_file():
            self.skipTest("Set NGINX_REFERENCE to the Ubuntu Nginx 1.18.0 executable")
        version = subprocess.check_output([binary, "-v"], stderr=subprocess.STDOUT, text=True)
        self.assertIn("nginx/1.18.0 (Ubuntu)", version)
        wrapper = self.root / "nginx.conf"
        wrapper.write_text(f"""
daemon off;
master_process off;
pid {self.root}/nginx.pid;
error_log stderr;
events {{}}
http {{
    access_log off;
    client_body_temp_path {self.root}/client;
    proxy_temp_path {self.root}/proxy;
    fastcgi_temp_path {self.root}/fastcgi;
    scgi_temp_path {self.root}/scgi;
    uwsgi_temp_path {self.root}/uwsgi;
    include "{self.config}";
}}
""")
        self.compare(self.nginx, [binary, "-p", str(self.root), "-c", wrapper])


if __name__ == "__main__":
    unittest.main()
