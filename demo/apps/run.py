"""Exercise six real HTTP frameworks through a single Aperture HTTPS listener."""
import argparse
from contextlib import ExitStack, closing
import http.client
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit

from prepare import ROOT, SITES

sys.path.insert(0, str(ROOT / "tests"))
from static_site import wait_for
from streaming import BINARY, request, stop_server
from vhosts import certificate, environment, gateway, tls_connection, tls_request

BODY = bytes(range(256)) * 64
QUERY = "mark=%2B&tag=one&tag=two&literal=a?b"


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def check_isolation(release, bwrap):
    probe = """
import os, resource, socket, sys
assert (os.geteuid(), os.getegid()) == (65534, 65534)
assert os.statvfs('/app').f_flag & os.ST_RDONLY
assert os.statvfs('/proc').f_flag & os.ST_RDONLY
assert 'APERTURE_HOST_MARKER' not in os.environ
for namespace, host_id in zip(('net', 'pid', 'mnt'), sys.argv[1:]):
    assert os.readlink('/proc/self/ns/' + namespace) != host_id
for path, limit in [('/tmp', 32 << 20), ('/dev/shm', 8 << 20)]:
    fs = os.statvfs(path)
    assert 0 < fs.f_blocks * fs.f_frsize <= limit
    with open(path + '/site-write-check', 'x') as scratch:
        scratch.write('ok')
assert resource.getrlimit(resource.RLIMIT_NOFILE)[1] <= 256
assert os.environ['LISTEN_PID'] == str(os.getpid()) and os.environ['LISTEN_FDS'] == '1'
with socket.socket(fileno=3) as listener:
    address = listener.getsockname()
    assert address[0] == '127.0.0.1' and listener.getsockopt(socket.SOL_SOCKET, socket.SO_ACCEPTCONN)
    with socket.socket() as outbound:
        outbound.settimeout(1)
        assert outbound.connect_ex(address) != 0
"""
    namespaces = [os.readlink(f"/proc/self/ns/{name}") for name in ("net", "pid", "mnt")]
    subprocess.run([BINARY.with_name("aperture-app"), release, "--bwrap", bwrap, "--",
                    "/usr/local/bin/python", "-c", probe, *namespaces], check=True, timeout=5,
                   env={**os.environ, "APERTURE_HOST_MARKER": "outside"}, stdout=subprocess.DEVNULL)
    print("PASS  private namespaces, read-only release, bounded scratch and activated socket", flush=True)


def start_site(stack, release, bwrap, log, port=0):
    output = stack.enter_context(log.open("wb"))
    process = stack.enter_context(subprocess.Popen(
        [BINARY.with_name("aperture-app"), release, "--bwrap", bwrap, "--port", str(port)],
        stdout=output, stderr=subprocess.STDOUT,
    ))
    stack.callback(stop_server, process)

    def listener():
        if process.poll() is not None:
            raise RuntimeError(f"{release.name} exited: {log.read_text(errors='replace')[-2000:]}")
        with log.open() as reader:
            return reader.readline().startswith("app http://")

    wait_for(listener, f"{release.name} did not announce a listener")
    with log.open() as reader:
        address = urlsplit(reader.readline().split()[1])
    require(address.hostname == "127.0.0.1" and address.port, f"unexpected site listener {address}")
    return process, address.port


def rows(admin):
    status, body = request(admin, "GET", "/server-status?format=json")
    require(status == 200, f"status page returned {status}")
    return {row["name"]: row for row in json.loads(body)["backends"]}


def echo(client, authority, forwarded):
    client.request("POST", f"/echo?{QUERY}", BODY, {
        "Host": authority, "Content-Type": "application/octet-stream", **forwarded,
    })
    with client.getresponse() as reply:
        return (reply.status, *(reply.getheader("X-Site" + suffix) for suffix in
                ("", "-Host", "-Scheme", "-Client", "-Query")), reply.read())


def inspect(stream, name, cert, endpoint):
    host = f"{name}.apps.test"
    authority = f"{host}:{stream}"
    require(tls_request(stream, host, cert)[1:] == (200, f"{name}\n".encode()), f"{host} GET failed")
    with tls_connection(stream, host, cert) as (client, _):
        actual = echo(client, authority, {
            "X-Forwarded-Proto": "http", "X-Forwarded-Host": "client-supplied.invalid",
            "X-Forwarded-For": "192.0.2.1", "Client-IP": "192.0.2.1",
            "X_Forwarded_Proto": "http",
            "Forwarded": 'proto=http;host="client-supplied.invalid"',
        })
    expected = (201, name, authority, "https", "127.0.0.1", QUERY, BODY)
    require(actual == expected, f"{host} POST returned {actual[:-1]} and {len(actual[-1])} bytes")
    with closing(http.client.HTTPConnection("127.0.0.1", endpoint, timeout=5)) as direct:
        reference = echo(direct, authority, {"X-Forwarded-Proto": "https", "X-Forwarded-For": "127.0.0.1"})
    require(actual == reference, f"{host} differed from the site's direct HTTP response")
    print(f"PASS  {host} verified TLS, GET and binary POST matched the direct application", flush=True)


def run(releases, bwrap):
    check_isolation(releases / "django", bwrap)
    with ExitStack() as stack:
        scratch = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="aperture-apps-")))
        env = environment(scratch)
        live = scratch / "live"
        live.mkdir()
        workers, endpoints, certs = {}, {}, {}
        backends = []
        for name in SITES:
            host = f"{name}.apps.test"
            workers[name], endpoints[name] = start_site(stack, releases / name, bwrap, scratch / f"{name}.log")
            certs[name] = certificate(live / host, host)
            backends.append({"name": f"{name}-1", "site": name, "application_host": host,
                             "address": f"127.0.0.1:{endpoints[name]}", "health_path": "/healthz"})
        pool = scratch / "pool.json"
        pool.write_text(json.dumps({"mode": "round_robin", "backends": backends}))
        env.update(APERTURE_BALANCER_CONFIG=str(pool), APERTURE_CERTBOT_LIVE_DIR=str(live))
        for backend in backends:
            subprocess.run([BINARY, "vhost:add", backend["application_host"], "--site", backend["site"]],
                           check=True, env=env, timeout=5, stdout=subprocess.DEVNULL)
        _, ports = gateway(stack, env)
        stream, admin = ports["stream"], ports["admin"]

        deadline = time.monotonic() + 30
        while True:
            snapshot = rows(admin)
            waiting = [name for name in SITES if snapshot[f"{name}-1"]["routing"] != "available"]
            if not waiting:
                break
            if time.monotonic() >= deadline or any(workers[name].poll() is not None for name in waiting):
                for name in waiting:
                    print((scratch / f"{name}.log").read_text(errors="replace")[-2000:], file=sys.stderr)
                raise RuntimeError(f"sites failed readiness: {waiting}")
            time.sleep(0.1)
        for name in SITES:
            inspect(stream, name, certs[name], endpoints[name])
        snapshot = rows(admin)
        require(all(snapshot[f"{n}-1"]["answered"] >= 2 for n in SITES), "status did not credit every worker")
        stop_server(workers["node"])
        wait_for(lambda: rows(admin)["node-1"]["routing"] == "excluded", "stopped Node worker stayed eligible")
        require(tls_request(stream, "node.apps.test", certs["node"])[1] == 503, "offline Node site did not return 503")
        for name in SITES:
            if name != "node":
                require(tls_request(stream, f"{name}.apps.test", certs[name])[1:] == (200, f"{name}\n".encode()),
                        f"{name} failed during Node outage")
        start_site(stack, releases / "node", bwrap, scratch / "node-replacement.log", endpoints["node"])
        wait_for(lambda: rows(admin)["node-1"]["routing"] == "available", "replacement Node site did not become eligible")
        require(tls_request(stream, "node.apps.test", certs["node"])[1:] == (200, b"node\n"), "replacement Node GET failed")
        print("PASS  Node returned 503 during its outage, five neighbors served 200, replacement served 200", flush=True)


def terminate(_signal, _frame):
    raise SystemExit(1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--releases", type=Path, default=ROOT / "target/runtime-sites")
    parser.add_argument("--bwrap", type=Path, default=Path(os.environ.get("APERTURE_TEST_BWRAP", "/usr/bin/bwrap")))
    args = parser.parse_args()
    signal.signal(signal.SIGTERM, terminate)
    run(args.releases.resolve(), args.bwrap.resolve())
