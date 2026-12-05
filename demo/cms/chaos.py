"""Crash one disposable WordPress replica under HTTPS traffic and reconcile the writes in MySQL."""
import argparse
import base64
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import http.client
import json
from pathlib import Path
import random
import secrets
import signal
import subprocess
import tempfile
import time

from run import BINARY, POST, Fixture, bind_site, eventually, install, request, require, start_sites, terminate


def replace_replica(stack, fixture, port):
    name = f"{fixture.project}-replacement"
    fixture.compose("run", "-d", "--no-deps", "--name", name, "--publish", f"127.0.0.1:{port}:80",
                    "wordpress-replica", quiet=True, timeout=40)
    stack.callback(subprocess.run, ["docker", "rm", "-fv", name], check=True, capture_output=True, timeout=20)


def backends(admin):
    code, data = request(admin, "GET", "/server-status?format=json")
    require(code == 200, f"Server status returned {code}")
    return {row["name"]: row for row in json.loads(data)["backends"]}


class Traffic:
    def __init__(self, site, password):
        self.site = site
        token = base64.b64encode(f"demo-editor:{password}".encode()).decode()
        self.headers = {"Authorization": f"Basic {token}", "Content-Type": "application/json"}
        self.submitted = {}
        self.outcomes = defaultdict(Counter)
        self.count = 0

    def sample(self, phase):
        self.count += 1
        write = self.count % 2 == 0
        if write:
            title = f"chaos-receipt-{self.count}"
            self.submitted[title] = None
        try:
            if write:
                code, _, body = self.site.fetch("/wp-json/wp/v2/posts", method="POST", headers=self.headers,
                                                body=json.dumps({"title": title, "status": "publish"}))
            else:
                code, _, body = self.site.fetch(POST)
        except (http.client.RemoteDisconnected, http.client.IncompleteRead, TimeoutError, ConnectionResetError,
                BrokenPipeError):
            code, body = "disconnect", b""
        self.outcomes[phase][f"{'POST' if write else 'GET'} {code}"] += 1
        if phase == "crash" and code in (502, 503, 504, "disconnect"):
            return
        if write:
            require(code == 201, f"{phase} WordPress write returned {code}")
            post = json.loads(body)
            require(post["title"]["rendered"] == title and post["status"] == "publish", "Wrong post acknowledged")
            self.submitted[title] = post["id"]
        else:
            require(code == 200 and b"We opened the dome at dusk" in body, f"{phase} article read failed ({code})")

    def reconcile(self, fixture):
        # WP may assign a new slug to a duplicate. Query every matching row at the write authority.
        sql = ("SELECT post_title, ID FROM wp_posts WHERE post_type='post' AND post_status='publish' "
               "AND post_title LIKE 'chaos-receipt-%'")
        rows = fixture.compose("exec", "-T", "wordpress-db", "sh", "-c",
                               'MYSQL_PWD="$MYSQL_PASSWORD" exec mysql -u "$MYSQL_USER" -D "$MYSQL_DATABASE" -NB -e "$1"',
                               "sh", sql, quiet=True)
        stored = {}
        for row in rows.splitlines():
            title, post_id = row.split("\t")
            require(title in self.submitted and title not in stored, f"Unexpected or duplicated write {title}")
            stored[title] = int(post_id)
        acknowledged = {title: post_id for title, post_id in self.submitted.items() if post_id is not None}
        require(acknowledged.items() <= stored.items(), "An acknowledged post is missing or has a different MySQL ID")
        return len(acknowledged), len(self.submitted) - len(acknowledged), len(stored) - len(acknowledged)


def observe(action, ready, traffic, phase, timeout):
    started = time.monotonic()
    with ThreadPoolExecutor(max_workers=1) as executor:
        change = executor.submit(action)
        while time.monotonic() - started < timeout:
            traffic.sample(phase)
            if change.done():
                change.result()
                if ready():
                    elapsed = time.monotonic() - started
                    require(elapsed <= timeout, f"{phase} exceeded {timeout}s")
                    return elapsed
            time.sleep(.1)
    raise RuntimeError(f"{phase} exceeded {timeout}s")


def run(seed):
    require(BINARY.is_file(), "Build the gateway with cargo build --locked before running the drill")
    fixture = Fixture()
    victim = random.Random(seed).choice(("wordpress-1", "wordpress-2"))
    print(f"WordPress chaos drill  seed={seed}  victim={victim}  project={fixture.project}", flush=True)
    with ExitStack() as stack:
        scratch = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="aperture-chaos-")))
        stack.callback(fixture.compose, "down", "--volumes", "--timeout", "5")
        workers = {"wordpress-1": "wordpress", "wordpress-2": "wordpress-replica"}
        fixture.compose("up", "-d", "--no-build", *workers.values(), timeout=900)
        ports = {name: fixture.origin(service) for name, service in workers.items()}
        sites, admin, env = start_sites(stack, scratch, {"wordpress": list(ports.values())})
        site = sites["wordpress"]
        credential = install(fixture, site)
        bind_site(site, admin, env)
        eventually(lambda: all(row["routing"] == "available" for row in backends(admin).values()),
                   "Both WordPress origins must pass readiness before the fault")
        traffic = Traffic(site, credential["password"])
        for _ in range(6):
            traffic.sample("baseline")
        warm = backends(admin)
        require(set(warm) == set(workers) and all(row["answered"] > 0 for row in warm.values()),
                "Both WordPress replicas must answer before the fault")

        excluded = observe(lambda: fixture.compose("kill", "-s", "SIGKILL", workers[victim], quiet=True, timeout=15),
                           lambda: backends(admin)[victim]["health"] == "down", traffic, "crash", 12)
        offline = backends(admin)
        for _ in range(8):
            traffic.sample("survivor")
        served = backends(admin)
        survivor, = set(workers) - {victim}
        require(served[survivor]["answered"] - offline[survivor]["answered"] == 8
                and served[victim]["answered"] == offline[victim]["answered"], "Survivor did not serve all eight requests")
        traffic.reconcile(fixture)

        # The pool has fixed origin addresses. Publish a fresh container at the failed origin's port.
        restored = observe(lambda: replace_replica(stack, fixture, ports[victim]),
                           lambda: backends(admin)[victim]["routing"] == "available", traffic, "replacement", 60)
        before = backends(admin)
        for _ in range(6):
            traffic.sample("recovered")
        after = backends(admin)
        require(all(after[n]["answered"] > before[n]["answered"] for n in workers), "Both replicas must serve again")
        ack, ambiguous, committed = traffic.reconcile(fixture)
        print(json.dumps({"seed": seed, "victim": victim, "exclusion_seconds": round(excluded, 3),
                          "readmission_seconds": round(restored, 3), "https": traffic.outcomes,
                          "acknowledged_in_mysql": ack, "ambiguous_posts": ambiguous,
                          "ambiguous_found_in_mysql": committed, "duplicate_posts": 0}), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, help="replay the choice of WordPress replica")
    args = parser.parse_args()
    signal.signal(signal.SIGTERM, terminate)
    run(secrets.randbits(32) if args.seed is None else args.seed)
