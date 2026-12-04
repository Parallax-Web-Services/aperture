"""Interoperability checks using Python TLS, hyper-h2, and aioquic clients."""

import asyncio
import http.client
import os
import socket
import ssl
import subprocess
import unittest
from collections import defaultdict, deque
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory

from aioquic.asyncio import QuicConnectionProtocol, connect
from aioquic.buffer import Buffer
from aioquic.h3.connection import H3_ALPN, FrameType, H3Connection
from aioquic.h3.events import DataReceived as H3Data, HeadersReceived as H3Headers
from aioquic.quic.configuration import QuicConfiguration
from aioquic.quic.events import ConnectionTerminated, StreamDataReceived, StreamReset
from h2.config import H2Configuration
from h2.connection import H2Connection
from h2.events import DataReceived as H2Data, ResponseReceived as H2Headers, StreamEnded

from streaming import BINARY, MAX_BODY_BYTES, STREAM_PATH, WAIT_SECONDS, start_server


HOST = "127.0.0.1"
FIRST = b"_method=DELETE&_token=fixture&name=++%20"
SECOND = b"&raw=\x00\xff\r\n"


def create_certificates(directory):
    ca = directory / "ca.pem"
    ca_key = directory / "ca.key"
    issuer = directory / "issuer.pem"
    issuer_key = directory / "issuer.key"
    leaf = directory / "leaf.pem"
    key = directory / "server.key"
    chain = directory / "server.pem"
    request = directory / "request.pem"
    extensions = directory / "extensions.cnf"

    def openssl(*arguments):
        subprocess.run(
            ["openssl", *arguments], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE
        )

    openssl(
        "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
        "-nodes", "-subj", "/CN=Aperture Test Root", "-days", "1",
        "-addext", "basicConstraints=critical,CA:TRUE,pathlen:1",
        "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-keyout", ca_key, "-out", ca,
    )
    openssl(
        "req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
        "-nodes", "-subj", "/CN=Aperture Test Issuer", "-keyout", issuer_key, "-out", request,
    )
    extensions.write_text(
        "basicConstraints=critical,CA:TRUE,pathlen:0\nkeyUsage=critical,keyCertSign,cRLSign\n"
        "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n"
    )
    openssl(
        "x509", "-req", "-in", request, "-CA", ca, "-CAkey", ca_key,
        "-CAcreateserial", "-days", "1", "-extfile", extensions, "-out", issuer,
    )
    openssl(
        "req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
        "-nodes", "-subj", "/CN=localhost", "-keyout", key, "-out", request,
    )
    extensions.write_text(
        "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n"
        "extendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n"
        "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n"
    )
    openssl(
        "x509", "-req", "-in", request, "-CA", issuer, "-CAkey", issuer_key,
        "-CAcreateserial", "-days", "1", "-extfile", extensions, "-out", leaf,
    )
    chain.write_bytes(leaf.read_bytes() + issuer.read_bytes())
    return ca, chain, key


def request_headers(port, scheme, method, path, host=HOST):
    return [
        (":method", method), (":scheme", scheme),
        (":authority", f"{host}:{port}"), (":path", path),
    ]


class H2Client:
    def __init__(self, wire, port, scheme):
        self.wire = wire
        self.port = port
        self.scheme = scheme
        self.events = defaultdict(deque)
        self.http = H2Connection(config=H2Configuration(header_encoding="utf-8"))
        self.http.initiate_connection()
        self.wire.sendall(self.http.data_to_send())

    def request(self, method, path, *, end_stream=True, headers=(), host=HOST):
        stream = self.http.get_next_available_stream_id()
        self.http.send_headers(
            stream, request_headers(self.port, self.scheme, method, path, host) + list(headers),
            end_stream=end_stream,
        )
        self.wire.sendall(self.http.data_to_send())
        return stream

    def send(self, stream, data, *, end_stream=False):
        self.http.send_data(stream, data, end_stream=end_stream)
        self.wire.sendall(self.http.data_to_send())

    def event(self, stream, event_type):
        while True:
            while self.events[stream]:
                event = self.events[stream].popleft()
                if isinstance(event, event_type):
                    return event
            data = self.wire.recv(65536)
            if not data:
                raise EOFError("HTTP/2 closed before the expected event")
            for event in self.http.receive_data(data):
                if isinstance(event, H2Data):
                    self.http.acknowledge_received_data(event.flow_controlled_length, event.stream_id)
                if hasattr(event, "stream_id"):
                    self.events[event.stream_id].append(event)
            self.wire.sendall(self.http.data_to_send())


class H3WithGoAway(H3Connection):
    def __init__(self, quic):
        self.goaway = asyncio.Queue()
        super().__init__(quic)

    def _handle_control_frame(self, frame_type, frame_data):
        super()._handle_control_frame(frame_type, frame_data)
        if frame_type == FrameType.GOAWAY:
            self.goaway.put_nowait(Buffer(data=frame_data).pull_uint_var())


class H3Client(QuicConnectionProtocol):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.http = H3WithGoAway(self._quic)
        self.events = defaultdict(asyncio.Queue)
        self.finished = defaultdict(asyncio.Event)

    def quic_event_received(self, event):
        if isinstance(event, ConnectionTerminated):
            for queue in self.events.values():
                queue.put_nowait(event)
        if isinstance(event, StreamReset):
            self.events[event.stream_id].put_nowait(event)
        if isinstance(event, StreamDataReceived) and event.end_stream:
            self.finished[event.stream_id].set()
        for http_event in self.http.handle_event(event):
            self.events[http_event.stream_id].put_nowait(http_event)

    def request(self, port, method, path, *, end_stream=True, headers=(), host=HOST):
        stream = self._quic.get_next_available_stream_id()
        fields = request_headers(port, "https", method, path, host) + list(headers)
        self.http.send_headers(
            stream, [(name.encode(), value.encode()) for name, value in fields],
            end_stream=end_stream,
        )
        self.transmit()
        return stream

    def send(self, stream, data, *, end_stream=False):
        self.http.send_data(stream, data, end_stream=end_stream)
        self.transmit()

    async def event(self, stream, event_type):
        async with asyncio.timeout(WAIT_SECONDS):
            while True:
                event = await self.events[stream].get()
                if isinstance(event, event_type):
                    return event
                if isinstance(event, (StreamReset, ConnectionTerminated)):
                    raise AssertionError(f"HTTP/3 closed before the expected event: {event}")

    async def read(self, stream, length):
        result = bytearray()
        while len(result) < length:
            event = await self.event(stream, H3Data)
            result.extend(event.data)
            if event.stream_ended:
                break
        return bytes(result)


class ProtocolTests(unittest.IsolatedAsyncioTestCase):
    @classmethod
    def setUpClass(cls):
        cleanup = ExitStack()
        cls.addClassCleanup(cleanup.close)
        directory = Path(cleanup.enter_context(TemporaryDirectory()))
        cls.ca, cls.cert, cls.key = create_certificates(directory)
        _, cls.stream_port, cls.admin_port = start_server(cleanup, (cls.cert, cls.key))
        _, cls.clear_port, _ = start_server(cleanup)

    def tls_context(self, alpn):
        context = ssl.create_default_context(cafile=str(self.ca))
        context.set_alpn_protocols(alpn)
        return context

    def h3(self, port):
        config = QuicConfiguration(is_client=True, alpn_protocols=H3_ALPN, cafile=str(self.ca))
        return connect(HOST, port, configuration=config, create_protocol=H3Client)

    def test_https_http1_negotiates_tls12_and_tls13(self):
        for version, name in (
            (ssl.TLSVersion.TLSv1_2, "TLSv1.2"),
            (ssl.TLSVersion.TLSv1_3, "TLSv1.3"),
        ):
            with self.subTest(version=version):
                context = self.tls_context(["http/1.1"])
                context.minimum_version = context.maximum_version = version
                with socket.create_connection((HOST, self.admin_port), WAIT_SECONDS) as wire:
                    with context.wrap_socket(wire, server_hostname=HOST) as tls:
                        self.assertEqual(tls.version(), name)
                        self.assertEqual(tls.selected_alpn_protocol(), "http/1.1")
                        tls.sendall(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n")
                        with http.client.HTTPResponse(tls) as response:
                            response.begin()
                            self.assertEqual(response.status, 200)
                            self.assertIn(f'h3=":{self.admin_port}"', response.getheader("Alt-Svc"))

    def test_https_requires_trust_and_matching_hostname(self):
        for context, name in (
            (ssl.create_default_context(), HOST),
            (self.tls_context(["http/1.1"]), "wrong.example"),
        ):
            with self.subTest(name=name):
                with socket.create_connection((HOST, self.admin_port), WAIT_SECONDS) as wire:
                    with self.assertRaises(ssl.SSLCertVerificationError):
                        context.wrap_socket(wire, server_hostname=name)

    def test_partial_tls_configuration_fails_startup(self):
        env = {**os.environ, "APERTURE_TLS_CERT": str(self.cert)}
        env.pop("APERTURE_TLS_KEY", None)
        result = subprocess.run([BINARY], env=env, capture_output=True, timeout=WAIT_SECONDS)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"APERTURE_TLS_CERT and APERTURE_TLS_KEY", result.stderr)
        self.assertEqual(result.stdout, b"")

    def test_mismatched_tls_key_fails_startup(self):
        env = {**os.environ, "APERTURE_TLS_CERT": str(self.cert), "APERTURE_TLS_KEY": str(self.ca.with_suffix(".key"))}
        result = subprocess.run([BINARY], env=env, capture_output=True, timeout=WAIT_SECONDS)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"Invalid TLS certificate or private key", result.stderr)
        self.assertEqual(result.stdout, b"")

    def test_unavailable_udp_port_fails_https_startup(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as occupied:
            occupied.bind((HOST, 0))
            env = {
                **os.environ,
                "APERTURE_STREAM_PORT": str(occupied.getsockname()[1]),
                "APERTURE_ADMIN_PORT": "0",
                "APERTURE_TLS_CERT": str(self.cert),
                "APERTURE_TLS_KEY": str(self.key),
            }
            result = subprocess.run([BINARY], env=env, capture_output=True, timeout=WAIT_SECONDS)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"Could not bind QUIC on UDP", result.stderr)
        self.assertEqual(result.stdout, b"")

    def test_http2_prior_knowledge_keeps_the_cleartext_listener(self):
        with socket.create_connection((HOST, self.clear_port), WAIT_SECONDS) as wire:
            client = H2Client(wire, self.clear_port, "http")
            request = client.request("GET", STREAM_PATH)
            headers = dict(client.event(request, H2Headers).headers)
            self.assertEqual(headers[":status"], "405")
            self.assertNotIn("alt-svc", headers)

    def test_https_http2_multiplexes_a_streaming_upload(self):
        with socket.create_connection((HOST, self.stream_port), WAIT_SECONDS) as wire:
            with self.tls_context(["h2", "http/1.1"]).wrap_socket(wire, server_hostname=HOST) as tls:
                self.assertEqual(tls.selected_alpn_protocol(), "h2")
                client = H2Client(tls, self.stream_port, "https")
                upload = client.request("POST", STREAM_PATH, end_stream=False)
                client.send(upload, FIRST)
                headers = dict(client.event(upload, H2Headers).headers)
                self.assertEqual(headers[":status"], "200")
                self.assertIn(f'h3=":{self.stream_port}"', headers["alt-svc"])
                self.assertNotIn("set-cookie", headers)
                self.assertEqual(client.event(upload, H2Data).data, FIRST)

                sibling = client.request("GET", "/healthz")
                self.assertEqual(dict(client.event(sibling, H2Headers).headers)[":status"], "404")
                client.event(sibling, StreamEnded)
                oversized = client.request(
                    "POST", STREAM_PATH, end_stream=False,
                    headers=[("content-length", str(MAX_BODY_BYTES + 1))],
                )
                self.assertEqual(dict(client.event(oversized, H2Headers).headers)[":status"], "413")
                client.send(upload, SECOND, end_stream=True)
                self.assertEqual(client.event(upload, H2Data).data, SECOND)
                client.event(upload, StreamEnded)

    async def test_http3_multiplexes_a_streaming_upload(self):
        async with self.h3(self.stream_port) as client:
            upload = client.request(self.stream_port, "POST", STREAM_PATH, end_stream=False)
            client.send(upload, FIRST)
            headers = dict((await client.event(upload, H3Headers)).headers)
            self.assertEqual(headers[b":status"], b"200")
            self.assertNotIn(b"set-cookie", headers)
            self.assertEqual(await client.read(upload, len(FIRST)), FIRST)

            sibling = client.request(self.stream_port, "GET", "/healthz")
            self.assertEqual(dict((await client.event(sibling, H3Headers)).headers)[b":status"], b"404")
            client.send(upload, SECOND)
            self.assertEqual(await client.read(upload, len(SECOND)), SECOND)
            client.send(upload, b"", end_stream=True)
            await asyncio.wait_for(client.finished[upload].wait(), WAIT_SECONDS)

        async with self.h3(self.admin_port) as client:
            request = client.request(self.admin_port, "GET", "/healthz")
            self.assertEqual(dict((await client.event(request, H3Headers)).headers)[b":status"], b"200")

    async def test_http3_enforces_both_upload_limits(self):
        async with self.h3(self.stream_port) as client:
            request = client.request(
                self.stream_port, "POST", STREAM_PATH, end_stream=False,
                headers=[("content-length", str(MAX_BODY_BYTES + 1))],
            )
            self.assertEqual(dict((await client.event(request, H3Headers)).headers)[b":status"], b"413")

            upload = client.request(self.stream_port, "POST", STREAM_PATH, end_stream=False)
            block = b"x" * (64 * 1024)
            client.send(upload, block)
            self.assertEqual(dict((await client.event(upload, H3Headers)).headers)[b":status"], b"200")
            self.assertEqual(await client.read(upload, len(block)), block)
            for _ in range(MAX_BODY_BYTES // len(block) - 1):
                client.send(upload, block)
                self.assertEqual(await client.read(upload, len(block)), block)
            client.send(upload, b"!", end_stream=True)
            self.assertEqual((await client.event(upload, StreamReset)).error_code, 0x10C)

            sibling = client.request(self.stream_port, "GET", STREAM_PATH)
            self.assertEqual(dict((await client.event(sibling, H3Headers)).headers)[b":status"], b"405")

    async def test_http3_resets_a_body_that_disagrees_with_content_length(self):
        async with self.h3(self.stream_port) as client:
            request = client.request(
                self.stream_port, "POST", STREAM_PATH, end_stream=False,
                headers=[("content-length", "5")],
            )
            client.send(request, b"abc", end_stream=True)
            self.assertEqual((await client.event(request, StreamReset)).error_code, 0x10E)

    async def test_sigterm_drains_http3_without_dropping_the_upload(self):
        with ExitStack() as stack:
            process, port, _ = start_server(stack, (self.cert, self.key))
            async with self.h3(port) as client:
                upload = client.request(port, "POST", STREAM_PATH, end_stream=False)
                client.send(upload, FIRST)
                self.assertEqual(await client.read(upload, len(FIRST)), FIRST)
                process.terminate()
                first_rejected = await asyncio.wait_for(client.http.goaway.get(), WAIT_SECONDS)
                self.assertEqual(first_rejected, upload + 4)
                client.send(upload, SECOND, end_stream=True)
                self.assertEqual(await client.read(upload, len(SECOND)), SECOND)
                await asyncio.wait_for(client.finished[upload].wait(), WAIT_SECONDS)
            self.assertEqual(process.wait(timeout=WAIT_SECONDS), 0)


if __name__ == "__main__":
    unittest.main()
