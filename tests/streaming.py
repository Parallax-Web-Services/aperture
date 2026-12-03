"""Exercise the built Aperture binary over real loopback HTTP connections."""

import http.client
import os
import socket
import subprocess
import unittest
from contextlib import ExitStack, closing
from pathlib import Path
from select import select
from urllib.parse import urlsplit


BINARY = Path(__file__).resolve().parents[1] / "target" / "debug" / "aperture"
STREAM_PATH = "/_aperture/stream"
MAX_BODY_BYTES = 1024 * 1024
MAX_CONNECTIONS = 32
WAIT_SECONDS = 5


def start_server(stack, tls=None):
    env = {**os.environ, "APERTURE_STREAM_PORT": "0", "APERTURE_ADMIN_PORT": "0"}
    env.pop("APERTURE_TLS_CERT", None)
    env.pop("APERTURE_TLS_KEY", None)
    if tls is not None:
        cert, key = tls
        env.update(APERTURE_TLS_CERT=str(cert), APERTURE_TLS_KEY=str(key))
    process = subprocess.Popen(
        [BINARY],
        env=env,
        stdout=subprocess.PIPE,
        bufsize=0,
    )
    stack.enter_context(process)
    stack.callback(stop_server, process)
    ports = {}
    for _ in range(2):
        if not select([process.stdout], [], [], WAIT_SECONDS)[0]:
            raise RuntimeError("Timed out waiting for Aperture to report its listeners")
        line = process.stdout.readline().decode()
        name, url = line.split()
        address = urlsplit(url)
        if address.hostname != "127.0.0.1":
            raise RuntimeError(f"Expected a loopback listener, got {url}")
        expected_scheme = "https" if tls is not None else "http"
        if address.scheme != expected_scheme:
            raise RuntimeError(f"Expected {expected_scheme}, got {url}")
        ports[name] = address.port
    return process, ports["stream"], ports["admin"]


def stop_server(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=WAIT_SECONDS)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def request(port, method, path, headers=None):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=WAIT_SECONDS)) as client:
        client.request(method, path, headers=headers or {})
        response = client.getresponse()
        return response.status, response.read()


def start_upload(stack, port):
    client = stack.enter_context(socket.create_connection(("127.0.0.1", port), WAIT_SECONDS))
    client.sendall(
        f"POST {STREAM_PATH} HTTP/1.1\r\n"
        "Host: localhost\r\n"
        "Transfer-Encoding: chunked\r\n"
        "Content-Type: application/x-www-form-urlencoded\r\n"
        "Cookie: session=fixture; XSRF-TOKEN=fixture\r\n\r\n"
        .encode("ascii")
    )
    response = stack.enter_context(http.client.HTTPResponse(client))
    return client, response


def send_chunk(client, data):
    client.sendall(f"{len(data):x}\r\n".encode("ascii") + data + b"\r\n")


class StreamingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cleanup = ExitStack()
        cls.addClassCleanup(cleanup.close)
        _, cls.stream_port, cls.admin_port = start_server(cleanup)

    def test_laravel_health_has_a_separate_listener(self):
        self.assertEqual(request(self.admin_port, "GET", "/healthz")[0], 200)
        self.assertEqual(request(self.stream_port, "GET", "/healthz")[0], 404)
        self.assertEqual(request(self.admin_port, "POST", STREAM_PATH)[0], 404)
        self.assertEqual(request(self.stream_port, "GET", STREAM_PATH)[0], 405)

    def test_form_bytes_arrive_before_upload_finishes(self):
        with ExitStack() as stack:
            client, response = start_upload(stack, self.stream_port)
            first = b"_method=DELETE&_token=fixture&name=++%20"
            second = b"&raw=\x00\xff\r\n"

            send_chunk(client, first)
            response.begin()
            self.assertEqual(response.status, 200)
            self.assertEqual(response.getheader("Content-Type"), "application/octet-stream")
            self.assertIsNone(response.getheader("Set-Cookie"))
            self.assertEqual(response.read(len(first)), first)

            send_chunk(client, second)
            self.assertEqual(response.read(len(second)), second)
            send_chunk(client, b"")
            self.assertEqual(response.read(), b"")

    def test_declared_oversize_is_rejected_before_upload(self):
        status, _ = request(
            self.stream_port, "POST", STREAM_PATH, {"Content-Length": str(MAX_BODY_BYTES + 1)}
        )
        self.assertEqual(status, 413)

    def test_chunked_limit_midstream(self):
        block = b"x" * (64 * 1024)
        for exceeds_limit in (False, True):
            with self.subTest(exceeds_limit=exceeds_limit), ExitStack() as stack:
                client, response = start_upload(stack, self.stream_port)
                send_chunk(client, block)
                response.begin()
                self.assertEqual(response.status, 200)
                self.assertEqual(response.read(len(block)), block)

                for _ in range(MAX_BODY_BYTES // len(block) - 1):
                    send_chunk(client, block)
                    self.assertEqual(response.read(len(block)), block)

                if exceeds_limit:
                    send_chunk(client, b"!")
                    with self.assertRaises(http.client.IncompleteRead) as error:
                        response.read()
                    self.assertEqual(error.exception.partial, b"")
                else:
                    send_chunk(client, b"")
                    self.assertEqual(response.read(), b"")

    def test_disconnect_frees_capacity_and_admin_stays_available(self):
        with ExitStack() as connections:
            active = []
            for _ in range(MAX_CONNECTIONS + 1):
                client, response = start_upload(connections, self.stream_port)
                send_chunk(client, b"x")
                active.append(client)
                if len(active) <= MAX_CONNECTIONS:
                    response.begin()
                    self.assertEqual(response.read(1), b"x")

            self.assertEqual(select([active[-1]], [], [], 0.2)[0], [])
            self.assertEqual(request(self.admin_port, "GET", "/healthz")[0], 200)
            # Drop a stalled upload while the next connection still waits in the backlog.
            active[0].shutdown(socket.SHUT_RDWR)
            response.begin()
            self.assertEqual(response.read(1), b"x")

    def test_sigterm_drains_an_accepted_stream(self):
        with ExitStack() as stack:
            process, stream_port, _ = start_server(stack)
            client, response = start_upload(stack, stream_port)
            send_chunk(client, b"first")
            response.begin()
            self.assertEqual(response.read(5), b"first")
            process.terminate()
            send_chunk(client, b"second")
            self.assertEqual(response.read(6), b"second")
            send_chunk(client, b"")
            self.assertEqual(response.read(), b"")
            self.assertEqual(process.wait(timeout=WAIT_SECONDS), 0)


if __name__ == "__main__":
    unittest.main()
