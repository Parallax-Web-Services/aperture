"""Verify the public transport metadata delivered to the isolated Laravel PHP worker."""

import asyncio
import http.client
import json
import os
import socket
import ssl
import sys
import tempfile
import unittest
from contextlib import ExitStack, closing
from pathlib import Path

from protocols import (H2Client, H2Data, H2Headers, H3_ALPN, H3Client, H3Headers,
                       QuicConfiguration, connect, create_certificates)
from static_site import gateway_environment, wait_for
from streaming import start_server

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from demo.php.run import start_php


class PhpTransportTests(unittest.TestCase):
    def test_https_http2_and_http3_deliver_the_same_laravel_request(self):
        with ExitStack() as stack:
            directory = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            ca, cert, key = create_certificates(directory)
            endpoint = directory / "php.sock"
            start_php(stack, endpoint, os.environ.get("APERTURE_TEST_BWRAP", "/usr/bin/bwrap"))
            pool = directory / "pool.json"
            pool.write_text(json.dumps({"mode": "round_robin", "backends": [
                {"name": "php", "php_fpm_socket": str(endpoint), "health_path": "/healthz"},
            ]}))
            with gateway_environment(pool):
                _, port, _ = start_server(stack, (cert, key))
            tls = ssl.create_default_context(cafile=str(ca))
            path = "/inspect/secure?v=%2B"
            # Application scheme and peer come from the connection observed by Aperture.
            forwarded = [("x-forwarded-proto", "http"), ("x-real-ip", "192.0.2.1")]

            def https(path):
                with closing(http.client.HTTPSConnection("127.0.0.1", port, timeout=4, context=tls)) as client:
                    client.request("GET", path, headers=dict(forwarded))
                    response = client.getresponse()
                    return response.status, response.read()

            wait_for(lambda: https("/healthz") == (200, b"ready"), "TLS gateway did not admit the PHP worker")
            status, body = https(path)
            self.assertEqual(status, 200)
            app = json.loads(body)
            self.assertEqual((app["sapi"], app["scheme"], app["client"], app["host"], app["query"], app["protocol"]),
                             ("fpm-fcgi", "https", "127.0.0.1", "127.0.0.1", {"v": "+"}, "HTTP/1.1"))
            tls.set_alpn_protocols(["h2"])
            with socket.create_connection(("127.0.0.1", port), 4) as tcp:
                with tls.wrap_socket(tcp, server_hostname="127.0.0.1") as wire:
                    self.assertEqual(wire.selected_alpn_protocol(), "h2")
                    client = H2Client(wire, port, "https")
                    stream = client.request("GET", path, headers=forwarded)
                    self.assertEqual(dict(client.event(stream, H2Headers).headers)[":status"], "200")
                    payload = bytearray()
                    while len(payload) < len(body):
                        payload.extend(client.event(stream, H2Data).data)
                    self.assertEqual(json.loads(payload), {**app, "protocol": "HTTP/2.0"})

            async def quic():
                config = QuicConfiguration(is_client=True, alpn_protocols=H3_ALPN, cafile=str(ca))
                async with connect("127.0.0.1", port, configuration=config, create_protocol=H3Client) as client:
                    stream = client.request(port, "GET", path, headers=forwarded)
                    self.assertEqual(dict((await client.event(stream, H3Headers)).headers)[b":status"], b"200")
                    self.assertEqual(json.loads(await client.read(stream, len(body))), {**app, "protocol": "HTTP/3.0"})
            asyncio.run(quic())


if __name__ == "__main__":
    unittest.main()
