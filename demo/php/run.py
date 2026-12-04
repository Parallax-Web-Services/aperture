"""Compare Aperture with Apache against one Laravel release, then take PHP offline."""

import argparse
import base64
import http.client
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
from static_site import fetch, gateway_environment, start_apache, start_worker, wait_for
from streaming import BINARY, MAX_BODY_BYTES, start_server, stop_server

RELEASE = Path(__file__).resolve().parent / "laravel"
PHP_HOST = "php.localhost"
STATIC_HOST = "static.localhost"
NEIGHBOR = b"Aperture static neighbor\n"


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def start_php(stack, socket, bwrap):
    process = stack.enter_context(subprocess.Popen([
        BINARY.with_name("aperture-php"), RELEASE, "--socket", socket, "--bwrap", bwrap,
    ]))
    stack.callback(stop_server, process)
    def listening():
        require(process.poll() is None, "PHP-FPM sandbox exited during startup")
        return socket.is_socket()
    wait_for(listening, "PHP-FPM launcher did not create the site socket")
    return process


def request(port, method, target, body=None, mime=None, chunked=False):
    headers = {"Host": PHP_HOST, "Accept": "application/json"}
    if mime:
        headers["Content-Type"] = mime
    if chunked:
        body = iter((body[:3], body[3:]))
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
        client.request(method, target, body, headers, encode_chunked=chunked)
        response = client.getresponse()
        cookies = [value for name, value in response.getheaders() if name.lower() == "set-cookie"]
        return response.status, cookies, response.read(), response.getheader("Content-Type")


def compare(gateway, apache, admin):
    target = "/inspect/spring%20sale?tag=first&tag=last&term=one+two&mark=%2B"
    for method, body, mime, chunked in [
        ("GET", None, None, False),
        ("POST", b"item=tea+leaves&count=2", "application/x-www-form-urlencoded", False),
        ("POST", b"\x00A\xff\x80\r\n" * 12000, "application/octet-stream", False),
        ("POST", b"chunked\x00\xffbody", "application/octet-stream", True),
    ]:
        actual = request(gateway, method, target, body, mime, chunked)
        reference = request(apache, method, target, body, mime, chunked)
        status, cookies, payload, content_type = actual
        require(status == (201 if method == "POST" else 200), f"Aperture returned {status}: {payload[:200]!r}")
        require(actual == reference, f"Apache and Aperture responses differ for {method} {mime}")
        require(content_type == "application/json", f"Unexpected Laravel content type {content_type}")
        app = json.loads(payload)
        expected_form = {"item": "tea leaves", "count": "2"} if mime == "application/x-www-form-urlencoded" else []
        require(app == {
            "laravel": "13.44.1", "sapi": "fpm-fcgi", "method": method,
            "label": "spring sale", "host": PHP_HOST, "scheme": "http", "client": "127.0.0.1",
            "protocol": "HTTP/1.1",
            "uri": target, "raw_query": target.partition("?")[2],
            "query": {"tag": "last", "term": "one two", "mark": "+"},
            "form": expected_form, "body_base64": base64.b64encode(body or b"").decode(),
            "script": "/index.php",
        }, f"Unexpected Laravel request data for {method} {mime}")
        require([v.split(";", 1)[0] for v in cookies] == ["first=one", "second=two"], "Lost response cookies")
        kind = "chunked" if chunked else mime or "query string"
        print(f"PASS  Aperture = Apache   {method} {kind}   {status}   {len(body or b'')} request bytes", flush=True)
    missing = "/missing.php"
    require(request(gateway, "GET", missing)[0] == request(apache, "GET", missing)[0] == 404,
            "An unknown script path must reach the front controller and return 404")
    for method, body in [("HEAD", b""), ("GET", b"ready")]:
        completed = report(admin)["laravel-1"]["completed"]
        results = [fetch(port, "/healthz", method, {"Host": PHP_HOST}) for port in (gateway, apache)]
        require(all((status, headers.get("content-length"), data) == (200, None, body)
                    for status, headers, data in results), f"Incorrect {method} response: {results!r}")
        wait_for(lambda: report(admin)["laravel-1"]["completed"] > completed,
                 "A completed fixed-length response was missing from server status")
    # This body has no Content-Length, so the gateway must enforce its streaming limit.
    require(request(gateway, "POST", target, bytes(MAX_BODY_BYTES + 1), "application/octet-stream", True)[0] == 413,
            "Oversized chunked PHP request did not return 413")


def report(admin):
    status, _, body = fetch(admin, "/server-status?format=json")
    require(status == 200, "The gateway status page is unavailable")
    return {row["name"]: row for row in json.loads(body)["backends"]}


def wait_ready(admin, process):
    def ready():
        require(process.poll() is None, "PHP-FPM sandbox exited before readiness")
        rows = report(admin)
        return all(rows[name]["routing"] == "available" for name in ("laravel-1", "static-1"))
    wait_for(ready, "The Laravel route and its static neighbor did not both become ready")


def exercise_outage(stack, php, socket, bwrap, gateway, admin):
    finish = threading.Event()
    first = threading.Event()

    def sample():
        count = 0
        while True:
            status, _, data = fetch(gateway, "/", headers={"Host": STATIC_HOST})
            require(status == 200 and data == NEIGHBOR, f"Static neighbor failed during PHP outage ({status})")
            count += 1
            first.set()
            if finish.wait(0.04):
                return count

    with ThreadPoolExecutor(max_workers=1) as executor:
        neighbor = executor.submit(sample)
        try:
            require(first.wait(5), "The static site did not begin answering")
            stop_server(php)
            wait_for(lambda: report(admin)["laravel-1"]["health"] == "down", "PHP stayed ready after stopping FPM")
            rows = report(admin)
            require(rows["laravel-1"]["routing"] == "excluded" and rows["static-1"]["routing"] == "available",
                    "The status page did not isolate the PHP outage")
            require(request(gateway, "GET", "/inspect/offline")[0] == 503, "Offline PHP site did not return 503")
            require(fetch(gateway, "/", headers={"Host": STATIC_HOST})[2] == NEIGHBOR, "Static site lost its release")
            replacement = start_php(stack, socket, bwrap)
            wait_ready(admin, replacement)
            require(request(gateway, "GET", "/inspect/recovered")[0] == 200, "Laravel failed after replacement")
        finally:
            finish.set()
        count = neighbor.result()
    print(f"PASS  PHP stopped (503, excluded). Static neighbor served {count}/{count} samples. "
          "PHP replacement answered (200, available).", flush=True)


def run(seconds, bwrap):
    require((RELEASE / "vendor/autoload.php").is_file(),
            "Install the locked PHP fixture with composer install --working-dir=demo/php/laravel --no-dev --no-plugins --no-scripts")
    with ExitStack() as stack:
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="aperture-php-")))
        socket = directory / "site.sock"
        php = start_php(stack, socket, bwrap)
        public = directory / "neighbor"
        public.mkdir()
        (public / "index.html").write_bytes(NEIGHBOR)
        static = start_worker(stack, public)
        registry = directory / "vhosts"
        registry.mkdir(mode=0o700)
        pool = directory / "sites.json"
        pool.write_text(json.dumps({"mode": "round_robin", "backends": [
            {"name": "laravel-1", "site": "php", "php_fpm_socket": str(socket), "health_path": "/healthz"},
            {"name": "static-1", "site": "static", "address": f"127.0.0.1:{static}", "health_path": "/index.html"},
        ]}))
        with gateway_environment(pool, APERTURE_VHOST_DIR=str(registry)):
            for host, site in [(PHP_HOST, "php"), (STATIC_HOST, "static")]:
                subprocess.run([BINARY, "vhost:add", host, "--site", site], check=True, timeout=5, stdout=subprocess.DEVNULL)
            _, gateway, admin = start_server(stack)
        wait_ready(admin, php)
        apache = start_apache(stack, directory, public, readiness_path="/healthz", extra_config=f"""
LoadModule proxy_module /usr/lib/apache2/modules/mod_proxy.so
LoadModule proxy_fcgi_module /usr/lib/apache2/modules/mod_proxy_fcgi.so
ProxyPassMatch "^/.*$" "unix:{socket}|fcgi://localhost/app/public/index.php" timeout=5
ProxyFCGISetEnvIf "true" SCRIPT_FILENAME "/app/public/index.php"
ProxyFCGISetEnvIf "true" SCRIPT_NAME "/index.php"
ProxyFCGISetEnvIf "true" DOCUMENT_ROOT "/app/public"
""")
        compare(gateway, apache, admin)
        exercise_outage(stack, php, socket, bwrap, gateway, admin)
        if seconds:
            print(f"Serving for {seconds}s\nLaravel    http://{PHP_HOST}:{gateway}/inspect/demo?item=tea"
                  f"\nNeighbor   http://{STATIC_HOST}:{gateway}/\nStatus     http://127.0.0.1:{admin}/server-status", flush=True)
            time.sleep(seconds)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serve", type=int, default=0, metavar="SECONDS", help="keep the demonstration up after verification (max 3600)")
    parser.add_argument("--bwrap", type=Path, default=Path("/usr/bin/bwrap"), help="trusted Bubblewrap executable with --size")
    args = parser.parse_args()
    if not 0 <= args.serve <= 3600:
        parser.error("--serve must be between 0 and 3600 seconds")
    if os.geteuid() == 0:
        parser.error("run as an ordinary user so Apache and Aperture can access the same private socket")
    run(args.serve, args.bwrap)
