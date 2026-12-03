"""Run the local Aperture, Nucleus and Nebula demonstration from matched source revisions."""

import argparse
import http.client
import json
import os
import re
import shutil
import socket
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
NUCLEUS = Path(os.environ.get("NUCLEUS_SOURCE", ROOT.parent / "nucleus")).resolve()
NEBULA = Path(os.environ.get("NEBULA_SOURCE", ROOT.parent / "nebula")).resolve()
BINARY = ROOT / "target/debug/aperture"


def wait(check, message, seconds=25):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        try:
            result = check()
            if result:
                return result
        except (ConnectionError, TimeoutError, http.client.HTTPException):
            pass
        time.sleep(0.1)
    raise RuntimeError(message)


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=4)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def command(args, **kwargs):
    result = subprocess.run(args, check=True, text=True, stdout=subprocess.PIPE, timeout=120, **kwargs)
    return result.stdout.strip()


def build(directory):
    for path, revision in [(NUCLEUS, "3da01eecab8caf2849823f50df1c9ef618ba7197"), (NEBULA, "b5fccdec54e949bbac3407c9a1361aa42f51ee7c")]:
        if command(["git", "-C", path, "rev-parse", "HEAD"]) != revision:
            raise RuntimeError(f"This demo is qualified with {path.name} at {revision}")
    go = shutil.which("go") or NUCLEUS / ".tools/go/bin/go"
    workspace = directory / "go.work"
    workspace.write_text("go 1.23\n\nuse (\n" + "".join(f"    {json.dumps(str(path))}\n" for path in [ROOT / "demo", NUCLEUS, NEBULA]) + ")\n")
    env = {**os.environ, "GOWORK": str(workspace), "CGO_ENABLED": "0", "GOTOOLCHAIN": "local"}
    for name, package in [
        ("nucleus", "github.com/Parallax-Web-Services/nucleus/cmd/nucleus"),
        ("nebula", "github.com/Parallax-Web-Services/nebula/cmd/nebula"),
        ("fabric", "./fabric"), ("origin", "./origin"),
    ]:
        command([go, "build", "-o", directory / name, package], cwd=ROOT / "demo", env=env)


def start(stack, root, label, args, *, env=None, stdin=subprocess.DEVNULL):
    log_path = root / f"{label}.log"
    with log_path.open("wb") as log:
        proc = subprocess.Popen(args, stdin=stdin, stdout=log, stderr=log, env=env)
    stack.callback(stop, proc)

    def output(pattern):
        text = log_path.read_text(errors="replace")
        if proc.poll() is not None:
            text = re.sub(r"#token=[a-f0-9]+", "#token=[redacted]", text)
            raise RuntimeError(f"{label} exited ({proc.returncode}): {text[-1000:]}")
        return re.search(pattern, text)

    return proc, output


def free_socket():
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    return sock


def request(port, path, method="GET", body=None):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as conn:
        conn.request(method, path, body=body)
        response = conn.getresponse()
        return response.status, response.read()


def run_demo(args):
    if not BINARY.is_file():
        raise RuntimeError("Build Aperture with cargo build --locked first")
    with tempfile.TemporaryDirectory(prefix="aperture-fabric-") as tmp, ExitStack() as stack:
        root = Path(tmp)
        build(root)
        homes = {name: root / ("state-" + name) for name in ["alpha", "beta", "observer"]}

        def cli(name, binary, *args):
            return command([root / binary, *args], env={**os.environ, "NUCLEUS_HOME": str(homes[name]), "NEBULA_HOME": str(homes[name])})

        with closing(free_socket()) as sock:
            owner_port = sock.getsockname()[1]
        for site in homes:
            cli(site, "nebula", "machine", "init", "--name", site)
        for peer in ["beta", "observer"]:
            invite, join, grant = [root / f"{peer}-{stage}.json" for stage in ["invite", "request", "grant"]]
            cli("alpha", "nebula", "fabric", "invite", "--endpoint", f"https://127.0.0.1:{owner_port}", "--out", invite)
            cli(peer, "nucleus", "join", invite, "--out", join)
            cli("alpha", "nebula", "fabric", "accept", join, "--out", grant)
            cli(peer, "nucleus", "join", "--accept", grant)
        identities = {name: json.loads(cli(name, "nebula", "machine", "identity")) for name in homes}
        _, fabric_log = start(stack, root, "relay", [root / "fabric", homes["alpha"], homes["beta"]])
        wait(lambda: fabric_log("Member heartbeat accepted"), "Nebula heartbeat did not reach Nucleus")
        print("Nucleus accepted beta's authenticated heartbeat over the local Nebula relay.", flush=True)
        _, observer_log = start(stack, root, "observer", [root / "nucleus", "run", "--no-open"],
                                env={**os.environ, "NUCLEUS_HOME": str(homes["observer"])})
        map_url = wait(lambda: observer_log(r"Resource map: (http://127\.0\.0\.1:\d+/#token=[a-f0-9]+)"), "Nucleus resource map did not start")[1]
        observer = urlsplit(map_url)
        config = {"nucleus": {"map_address": observer.netloc, "token_env": "APERTURE_DEMO_MAP_TOKEN",
                              "fabric_id": identities["alpha"]["fabric_id"], "viewer_node_id": identities["observer"]["node_id"]},
                  "backends": []}
        env = {**os.environ, "APERTURE_DEMO_MAP_TOKEN": observer.fragment.removeprefix("token="),
               "APERTURE_BALANCER_CONFIG": str(root / "pool.json"), "APERTURE_STREAM_BIND": "127.0.0.1",
               "APERTURE_STREAM_PORT": "0", "APERTURE_ADMIN_PORT": "0"}
        for key in ["APERTURE_DATABASE_CONFIG", "APERTURE_TLS_CERT", "APERTURE_TLS_KEY"]:
            env.pop(key, None)
        for name in ["alpha", "beta"]:
            (root / name / "release").mkdir(parents=True)
            (root / name / "release/site").write_text(name + "\n")
            (root / name / "scratch").mkdir()
        origins = {}
        for name, sibling in [("alpha", "beta"), ("beta", "alpha")]:
            with closing(free_socket()) as listener:
                listener.listen(16)
                port = listener.getsockname()[1]
                proc, evidence = start(stack, root, name, [
                    "bwrap", "--unshare-user", "--unshare-pid", "--unshare-net", "--unshare-ipc", "--unshare-uts",
                    "--uid", "65534", "--gid", "65534", "--cap-drop", "ALL", "--clearenv", "--new-session", "--die-with-parent",
                    "--ro-bind", root / "origin", "/origin", "--ro-bind", root / name / "release", "/release",
                    "--bind", root / name / "scratch", "/scratch", "--remount-ro", "/",
                    "--", "/origin", root / sibling / "release/site",
                ], stdin=listener)
            def ready():
                evidence("unused")  # raises if namespace setup or a worker assertion failed
                return request(port, "/healthz")[0] == 204
            wait(ready, f"{name} sandbox did not start")
            assert (root / name / "scratch/started").read_text().strip() == name
            origins[name] = proc
            config["backends"].append({"name": name, "address": f"127.0.0.1:{port}", "node_id": identities[name]["node_id"]})
        print("Both isolated HTTP workers read their own immutable release, wrote scratch, and could not see the sibling release.", flush=True)

        modes = [args.mode] if args.serve else ["round_robin", "least_connections"]
        for mode in modes:
            config["mode"] = mode
            (root / "pool.json").write_text(json.dumps(config))
            with ExitStack() as gateway:
                _, output = start(gateway, root, mode, [BINARY], env=env)
                public = int(wait(lambda: output(r"stream http://127\.0\.0\.1:(\d+)"), "gateway did not start")[1])
                admin = int(wait(lambda: output(r"admin http://127\.0\.0\.1:(\d+)"), "admin did not start")[1])
                def report():
                    code, raw = request(admin, "/server-status?format=json")
                    assert code == 200
                    return json.loads(raw)
                def ready_pool():
                    return all((b["membership"], b["health"]) == ("online", "ready") for b in report()["backends"])
                wait(ready_pool, "both enrolled workers did not become ready")
                responses = [request(public, "/")[1].decode().strip() for _ in range(4)]
                assert responses == ["alpha", "beta", "alpha", "beta"], responses
                assert request(public, "/server-status")[0] == 404
                assert b"Backend: beta " in request(admin, "/server-status?auto")[1]
                assert b"Backend servers" in request(admin, "/server-status")[1]
                assert request(public, "/echo", "POST", b"hello\x00fabric") == (200, b"hello\x00fabric")
                if mode == "least_connections":
                    with ThreadPoolExecutor(max_workers=1) as jobs:
                        slow = jobs.submit(request, public, "/slow?private=omit")
                        current = wait(lambda: next((r for r in report()["active"] if r["path"] == "/slow"), None), "active request was not visible")
                        quick = [request(public, "/")[1].decode().strip() for _ in range(3)]
                        assert all(name != current["backend"] for name in quick)
                        assert slow.result()[0] == 200
                    assert b"private=omit" not in request(admin, "/server-status")[1]
                print(f"{mode}: {' → '.join(responses)}. Active and completed traffic verified on /server-status.", flush=True)
                if args.serve:
                    print(f"Server status: http://127.0.0.1:{admin}/server-status\nLoad balancer: http://127.0.0.1:{public}/", flush=True)
                    end = time.monotonic() + args.serve
                    with ThreadPoolExecutor(max_workers=1) as jobs:
                        while time.monotonic() < end:
                            slow = jobs.submit(request, public, "/slow")
                            for _ in range(3):
                                time.sleep(0.3)
                                request(public, "/")
                            slow.result()
                if mode == modes[-1]:
                    cli("alpha", "nebula", "fabric", "revoke", identities["beta"]["node_id"])
                    wait(lambda: (s := report()["backends"][1])["membership"] == "absent" and s["health"] == "ready", "revoked worker was still eligible")
                    assert all(request(public, "/") == (200, b"alpha\n") for _ in range(5))
                    print("Nebula revoked beta. Its HTTP probe still passed and all five subsequent requests went to alpha.", flush=True)
                    stop(origins["alpha"])
                    wait(lambda: report()["backends"][0]["health"] == "down", "failed origin was not removed")
                    assert request(public, "/")[0] == 503
                    print("Stopping alpha left no eligible backend. Aperture returned 503.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serve", type=int, default=0, metavar="SECONDS", help="keep both workers and the live status page available with continuous traffic")
    parser.add_argument("--mode", choices=["round_robin", "least_connections"], default="least_connections")
    args = parser.parse_args()
    if not 0 <= args.serve <= 3600:
        parser.error("--serve must be between 0 and 3600 seconds")
    run_demo(args)
