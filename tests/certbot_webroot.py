"""Issue and renew a vhost certificate with real Certbot and a local Pebble CA."""

import asyncio
import json
import os
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.request
from contextlib import ExitStack
from pathlib import Path

from mcp import StdioServerParameters
from mcp.client import Client
from static_site import start_worker
from streaming import stop_server
from vhosts import OPERATOR, certificate, environment, gateway, line, tls_request


def ports(count):
    with ExitStack() as stack:
        sockets = [stack.enter_context(socket.socket()) for _ in range(count)]
        for sock in sockets:
            sock.bind(("127.0.0.1", 0))
        return [sock.getsockname()[1] for sock in sockets]


def launch(stack, command, env):
    process = stack.enter_context(subprocess.Popen(command, stdin=subprocess.DEVNULL,
                                                  stdout=subprocess.DEVNULL, env=env))
    stack.callback(stop_server, process)
    return process


class CertbotWebroot(unittest.TestCase):
    def test_issue_and_renew_with_http_validation(self):
        for tool in ("pebble", "pebble-challtestsrv", "certbot"):
            self.assertIsNotNone(shutil.which(tool), f"{tool} must be on PATH for the ACME integration test")
        with ExitStack() as stack:
            root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            env = environment(root)
            config_dir = root / "letsencrypt"
            live = config_dir / "live"
            live.mkdir(parents=True)
            env["APERTURE_CERTBOT_LIVE_DIR"] = str(live)
            release = root / "release"
            release.mkdir()
            page = b"shop release one\n"
            (release / "index.html").write_bytes(page)
            origin = start_worker(stack, release)
            pool = root / "pool.json"
            pool.write_text(json.dumps({"mode": "round_robin", "backends": [
                {"name": "shop-1", "site": "shop", "address": f"127.0.0.1:{origin}", "health_path": "/index.html"}
            ]}))
            env["APERTURE_BALANCER_CONFIG"] = str(pool)
            gateway_process, listeners = gateway(stack, env)
            directory_port, management, dns = ports(3)
            pebble_cert = certificate(root / "pebble", "localhost")
            pebble_config = root / "pebble.json"
            pebble_config.write_text(json.dumps({"pebble": {
                "listenAddress": f"127.0.0.1:{directory_port}",
                "managementListenAddress": f"127.0.0.1:{management}",
                "certificate": str(pebble_cert), "privateKey": str(pebble_cert.with_name("privkey.pem")),
                "httpPort": listeners["acme"],
            }}))
            # All DNS answers point at this fixture. Pebble performs the HTTP-01 fetch itself.
            pebble_env = {k: v for k, v in env.items() if not k.startswith("PEBBLE_")}
            pebble_env.update(PEBBLE_VA_NOSLEEP="1", PEBBLE_WFE_NONCEREJECT="0")
            dns_address = f"127.0.0.1:{dns}"
            launch(stack, ["pebble-challtestsrv", "-dns01", dns_address, "-management", "127.0.0.1:0",
                           "-http01", "", "-https01", "", "-tlsalpn01", "", "-defaultIPv6", ""], pebble_env)
            ca_process = launch(stack, ["pebble", "-config", pebble_config, "-dnsserver", dns_address], pebble_env)
            ca = root / "acme-root.pem"
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                        urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=str(pebble_cert))))
            deadline = time.monotonic() + 12
            while True:
                try:
                    with opener.open(f"https://localhost:{management}/roots/0", timeout=2) as response:
                        ca.write_bytes(response.read())
                    break
                except OSError:
                    if time.monotonic() >= deadline or ca_process.poll() is not None:
                        raise
                    time.sleep(0.1)
            config = root / "certbot.ini"
            config.write_text("\n".join([
                f"server = https://localhost:{directory_port}/dir", f"config-dir = {config_dir}",
                f"work-dir = {root / 'work'}", f"logs-dir = {root / 'logs'}",
                "register-unsafely-without-email = true", "agree-tos = true",
                f"deploy-hook = /bin/kill -HUP {gateway_process.pid}",
            ]) + "\n")
            env.update(APERTURE_CERTBOT_CONFIG=str(config), REQUESTS_CA_BUNDLE=str(pebble_cert),
                       NO_PROXY="*", no_proxy="*")
            name = "shop.aperture.test"
            issue = subprocess.run([sys.executable, OPERATOR, "zhql", f"add vhost {name} with certbot"],
                                   env=env, capture_output=True, text=True, timeout=135)
            self.assertEqual(issue.returncode, 0, issue.stderr)
            self.assertEqual(json.loads(issue.stdout)["certificate"], "certbot_succeeded")
            self.assertIn("certificates reloaded", line(gateway_process.stderr))
            old, status, body = tls_request(listeners["stream"], name, ca)
            self.assertEqual(status, 200)
            self.assertIn(b"is parked", body)

            async def bind():
                params = StdioServerParameters(command=sys.executable, args=[str(OPERATOR), "mcp"],
                                              env={**env, "APERTURE_ADMIN_PORT": str(listeners["admin"])})
                async with Client(params, read_timeout_seconds=10) as client:
                    result = await client.call_tool("bind_vhost", {"hostname": name, "site": "shop"})
                    self.assertFalse(result.is_error, result.content)
                    self.assertTrue(result.structured_content["bound"])

            asyncio.run(bind())
            self.assertEqual(tls_request(listeners["stream"], name, ca), (old, 200, page))
            renewal = subprocess.run(["certbot", "renew", "--config", config, "--cert-name", name,
                                      "--force-renewal", "--no-random-sleep-on-renew"],
                                     env=env, capture_output=True, text=True, timeout=120)
            self.assertEqual(renewal.returncode, 0, renewal.stderr)
            self.assertIn("certificates reloaded", line(gateway_process.stderr))
            new, status, body = tls_request(listeners["stream"], name, ca)
            self.assertEqual((status, body), (200, page))
            self.assertNotEqual(new, old)


if __name__ == "__main__":
    unittest.main()
