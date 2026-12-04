"""Activate a parked TLS hostname and compare Laravel on Aperture and Apache."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import ExitStack
from pathlib import Path

from certbot_webroot import ports
from static_site import start_apache, start_worker, wait_for
from streaming import BINARY, request, stop_server
from vhosts import OPERATOR, certificate, environment, gateway, tls_connection, tls_request

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))


@unittest.skipUnless((ROOT / "demo/php/run.py").is_file(), "requires the Laravel PHP-FPM demo fixture")
class PhpVhostBinding(unittest.TestCase):
    def test_activate_over_https_and_isolate_php_outage(self):
        from demo.php.run import start_php

        with ExitStack() as stack:
            root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            env = environment(root)
            live = root / "live"
            live.mkdir()
            name, neighbor = "shop.example.test", "static.example.test"
            cert = certificate(live / name, name)
            neighbor_cert = certificate(live / neighbor, neighbor)
            public = root / "public"
            public.mkdir()
            page = b"static neighbor\n"
            (public / "index.html").write_bytes(page)
            static = start_worker(stack, public)
            endpoint = root / "php.sock"
            pool = root / "pool.json"
            pool.write_text(json.dumps({"mode": "round_robin", "backends": [
                {"name": "laravel-1", "site": "shop", "php_fpm_socket": str(endpoint), "health_path": "/healthz"},
                {"name": "static-1", "site": "static", "address": f"127.0.0.1:{static}", "health_path": "/index.html"},
            ]}))
            env.update(APERTURE_BALANCER_CONFIG=str(pool), APERTURE_CERTBOT_LIVE_DIR=str(live))
            subprocess.run([BINARY, "vhost:add", name], env=env, check=True, capture_output=True, timeout=5)
            subprocess.run([BINARY, "vhost:add", neighbor, "--site", "static"], env=env, check=True, capture_output=True, timeout=5)
            _, listeners = gateway(stack, env)
            stream, admin = listeners["stream"], listeners["admin"]
            env["APERTURE_ADMIN_PORT"] = str(admin)
            bind = [sys.executable, OPERATOR, "zhql", f"bind vhost {name} to site shop"]
            self.assertNotEqual(subprocess.run(bind, env=env, capture_output=True, timeout=10).returncode, 0)
            serial, status, parked = tls_request(stream, name, cert)
            self.assertEqual((status, parked), (200, f"Aperture vhost {name} is parked.\n".encode()))

            php = start_php(stack, endpoint, os.environ.get("APERTURE_TEST_BWRAP", "/usr/bin/bwrap"))
            ready = "/_aperture/sites/shop/ready"
            wait_for(lambda: request(admin, "HEAD", ready)[0] == 204, "PHP-FPM did not become eligible")
            bound = subprocess.run(bind, env=env, check=True, capture_output=True, timeout=10)
            self.assertTrue(json.loads(bound.stdout)["bound"])

            apache, = ports(1)
            start_apache(stack, root, public, extra_config=f"""
LoadModule ssl_module /usr/lib/apache2/modules/mod_ssl.so
LoadModule proxy_module /usr/lib/apache2/modules/mod_proxy.so
LoadModule proxy_fcgi_module /usr/lib/apache2/modules/mod_proxy_fcgi.so
Listen 127.0.0.1:{apache} https
<VirtualHost 127.0.0.1:{apache}>
    ServerName {name}
    SSLEngine on
    SSLCertificateFile "{cert}"
    SSLCertificateKeyFile "{cert.with_name('privkey.pem')}"
    ProxyPassMatch "^/.*$" "unix:{endpoint}|fcgi://localhost/app/public/index.php" timeout=5
    ProxyFCGISetEnvIf "true" SCRIPT_FILENAME "/app/public/index.php"
    ProxyFCGISetEnvIf "true" SCRIPT_NAME "/index.php"
    ProxyFCGISetEnvIf "true" DOCUMENT_ROOT "/app/public"
</VirtualHost>
""")

            def inspect(port, method, body):
                with tls_connection(port, name, cert) as (client, current):
                    client.request(method, "/inspect/spring%20sale?item=tea&mark=%2B", body,
                                   {"Host": name, "Content-Type": "application/x-www-form-urlencoded"})
                    with client.getresponse() as response:
                        return current, response.status, response.headers.get_all("Set-Cookie"), response.read()

            for method, body, expected in [("GET", None, 200), ("POST", b"color=blue+green", 201)]:
                with self.subTest(method=method):
                    actual = inspect(stream, method, body)
                    self.assertEqual(actual, inspect(apache, method, body))
                    current, status, cookies, payload = actual
                    self.assertEqual((current, status), (serial, expected))
                    self.assertEqual([cookie.split(";", 1)[0] for cookie in cookies], ["first=one", "second=two"])
                    app = json.loads(payload)
                    self.assertEqual((app["host"], app["scheme"], app["sapi"]), (name, "https", "fpm-fcgi"))

            neighbor_response = tls_request(stream, neighbor, neighbor_cert)
            self.assertEqual(neighbor_response[1:], (200, page))
            stop_server(php)
            wait_for(lambda: request(admin, "HEAD", ready)[0] == 503, "stopped PHP-FPM stayed eligible")
            self.assertEqual(tls_request(stream, name, cert), (serial, 503, b""))
            self.assertEqual(tls_request(stream, neighbor, neighbor_cert), neighbor_response)


if __name__ == "__main__":
    unittest.main()
