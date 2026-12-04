"""Replace a single same-site worker while observing real HTTPS requests and application writes."""

import http.client
import json
import os
import subprocess
import sys
import tempfile
import threading
import unittest
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from static_site import wait_for
from streaming import BINARY, request, stop_server
from vhosts import certificate, environment, gateway, tls_connection

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from demo.php.run import report, start_php


def worker(env, *args, check=True):
    result = subprocess.run([BINARY, "worker", *args], env=env, capture_output=True, text=True, timeout=25)
    if not check:
        return result
    if result.returncode:
        raise AssertionError(result.stdout + result.stderr)
    return json.loads(result.stdout)


def control_environment(root):
    env = environment(root)
    control = root / "workers"
    control.mkdir(mode=0o700)
    env["APERTURE_WORKER_CONTROL_DIR"] = str(control)
    return env


class ControlOrigin(BaseHTTPRequestHandler):
    def do_GET(self):
        server = self.server
        if self.path == "/healthz":
            healthy, gate = server.healthy, server.probe_gate
            if gate is not None:
                server.probe_gate = None
                started, release = gate
                started.set()
                release.wait(3)
            self.send_response(200 if healthy else 503)
            self.end_headers()
            return
        self.send_response(200)
        self.end_headers()
        if self.path == "/hold":
            self.wfile.write(b"!")
            self.wfile.flush()
            server.finish.wait(6)
        self.wfile.write(server.name.encode())

    def log_message(self, *args):
        pass


class WorkerControlTests(unittest.TestCase):
    def setUp(self):
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        root = Path(self.stack.enter_context(tempfile.TemporaryDirectory()))
        self.env = control_environment(root)
        self.origins = {}
        backends = []
        for name, site in (("a", "shop"), ("b", "shop"), ("c", "other")):
            origin = self.stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), ControlOrigin))
            origin.name, origin.healthy, origin.probe_gate = name, True, None
            origin.finish = threading.Event()
            threading.Thread(target=origin.serve_forever, kwargs={"poll_interval": .05}, daemon=True).start()
            self.stack.callback(origin.shutdown)
            self.stack.callback(origin.finish.set)
            self.origins[name] = origin
            backends.append({"name": name, "site": site, "address": f"127.0.0.1:{origin.server_port}"})
        pool = root / "pool.json"
        pool.write_text(json.dumps({"mode": "round_robin", "backends": backends}))
        self.env["APERTURE_BALANCER_CONFIG"] = str(pool)
        self.host = {"Host": "shop.example.test"}
        subprocess.run([BINARY, "vhost:add", self.host["Host"], "--site", "shop"],
                       env=self.env, check=True, capture_output=True, timeout=5)
        self.gateway, self.ports = gateway(self.stack, self.env)
        wait_for(lambda: all(row["routing"] == "available" for row in report(self.ports["admin"]).values()),
                 "HTTP origins did not become eligible")

    def test_deadline_keeps_gate_closed_until_response_finishes(self):
        port = self.ports["stream"]
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=8)) as client:
            client.request("GET", "/hold", headers=self.host)
            with client.getresponse() as response:
                self.assertEqual(response.read(1), b"!")
                late = worker(self.env, "drain", "a", "--timeout", "1", check=False)
                self.assertNotEqual(late.returncode, 0)
                self.assertIn("deadline", late.stdout + late.stderr)
                held = worker(self.env, "status", "a")
                self.assertEqual((held["routing"], held["active"], held["revision"]), ("draining", 1, 1))
                early = worker(self.env, "resume", "a", "--revision", "1", check=False)
                self.assertNotEqual(early.returncode, 0)
                self.assertIn("active requests", early.stdout + early.stderr)
                self.assertEqual(request(port, "GET", "/", self.host), (200, b"b"))
                self.origins["a"].finish.set()
                self.assertEqual(response.read(), b"a")
        self.assertEqual(worker(self.env, "drain", "a", "--revision", "0")["routing"], "drained")

    def test_competing_drains_restart_and_stale_revisions(self):
        with ThreadPoolExecutor(max_workers=2) as executor:
            results = list(executor.map(lambda n: worker(self.env, "drain", n, check=False), ("a", "b")))
        winners = [json.loads(r.stdout) for r in results if r.returncode == 0]
        self.assertEqual(len(winners), 1)
        selected = winners[0]["worker"]
        loser, = [r for r in results if r.returncode]
        self.assertIn("no other eligible backend for this site", loser.stdout + loser.stderr)
        duplicate = subprocess.run([BINARY], env=self.env, capture_output=True, text=True, timeout=5)
        self.assertNotEqual(duplicate.returncode, 0)
        self.assertIn("lock worker control directory", duplicate.stderr)
        stop_server(self.gateway)
        _, ports = gateway(self.stack, self.env)
        wait_for(lambda: all(s["health"] == "ready" for s in report(ports["admin"]).values()), "workers stayed down")
        self.assertEqual(worker(self.env, "status", selected), winners[0])
        resumed = worker(self.env, "resume", selected, "--revision", "1")
        self.assertEqual(resumed["revision"], 2)
        self.assertEqual(worker(self.env, "resume", selected, "--revision", "1"), resumed)
        next_drain = worker(self.env, "drain", selected, "--revision", "2")
        self.assertEqual(next_drain["revision"], 3)
        stale = worker(self.env, "resume", selected, "--revision", "1", check=False)
        self.assertNotEqual(stale.returncode, 0)
        self.assertIn("stale worker revision", stale.stdout + stale.stderr)
        self.assertEqual(worker(self.env, "status", selected), next_drain)

    def test_old_probe_cannot_admit_a_replacement(self):
        origin = self.origins["a"]
        worker(self.env, "drain", "a")
        old_started, release_old = threading.Event(), threading.Event()
        new_started, release_new = threading.Event(), threading.Event()
        origin.probe_gate = (old_started, release_old)
        self.assertTrue(old_started.wait(3))
        with ThreadPoolExecutor(max_workers=1) as executor:
            try:
                resume = executor.submit(worker, self.env, "resume", "a", "--revision", "1")
                wait_for(lambda: worker(self.env, "status", "a")["revision"] == 2, "resume did not start")
                origin.healthy = False
                origin.probe_gate = (new_started, release_new)
                release_old.set()  # The successful reply belongs to the previous revision.
                self.assertTrue(new_started.wait(3))
                self.assertEqual(worker(self.env, "status", "a")["routing"], "excluded")
                self.assertFalse(resume.done())
                self.assertEqual(request(self.ports["stream"], "GET", "/", self.host), (200, b"b"))
                release_new.set()
                wait_for(lambda: report(self.ports["admin"])["a"]["health"] == "down", "failed probe was lost")
            finally:
                origin.healthy = True
                release_old.set()
                release_new.set()
            self.assertEqual(resume.result(timeout=5)["routing"], "available")

    def test_invalid_saved_revision_and_exposed_directory_fail_startup(self):
        stop_server(self.gateway)
        control = Path(self.env["APERTURE_WORKER_CONTROL_DIR"])
        saved = control / "a.revision"
        saved.write_text("damaged")
        invalid = subprocess.run([BINARY], env=self.env, capture_output=True, text=True, timeout=5)
        self.assertNotEqual(invalid.returncode, 0)
        self.assertIn("worker a", invalid.stderr)
        saved.unlink()
        control.chmod(0o755)
        exposed = subprocess.run([BINARY], env=self.env, capture_output=True, text=True, timeout=5)
        self.assertNotEqual(exposed.returncode, 0)
        self.assertIn("private worker control directory", exposed.stderr)


class PhpWorkerDrain(unittest.TestCase):
    def test_planned_replacement_under_https_traffic(self):
        with ExitStack() as stack:
            root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            env = control_environment(root)
            bwrap = os.environ.get("APERTURE_TEST_BWRAP", "/usr/bin/bwrap")
            sockets = {name: root / f"{name}.sock" for name in ("shop-a", "shop-b")}
            workers = {name: start_php(stack, path, bwrap) for name, path in sockets.items()}
            host = "shop.example.test"
            live = root / "live"
            live.mkdir()
            cert = certificate(live / host, host)
            pool = root / "pool.json"
            pool.write_text(json.dumps({"mode": "round_robin", "backends": [
                {"name": name, "site": "shop", "php_fpm_socket": str(path)} for name, path in sockets.items()
            ]}))
            env.update(APERTURE_BALANCER_CONFIG=str(pool), APERTURE_CERTBOT_LIVE_DIR=str(live))
            subprocess.run([BINARY, "vhost:add", host, "--site", "shop"], env=env, check=True, capture_output=True, timeout=5)
            _, ports = gateway(stack, env)
            admin, stream = ports["admin"], ports["stream"]
            wait_for(lambda: all(s["routing"] == "available" for s in report(admin).values()),
                     "PHP workers did not warm up", timeout=45)
            path = "/rollout/receipts"

            def receipt(write=None):
                with tls_connection(stream, host, cert) as (client, serial):
                    client.request("GET" if write is None else "POST", path, body=write, headers={"Host": host})
                    with client.getresponse() as response:
                        body = response.read()
                        self.assertEqual(response.status, 200 if write is None else 201, body)
                        return serial, write, json.loads(body)

            warm = [receipt(), receipt()]
            serial = warm[0][0]
            original = {data["instance"] for _, _, data in warm}
            self.assertEqual(len(original), 2)
            finished = threading.Event()
            traffic_started = threading.Event()

            def traffic():
                samples = []
                for i in range(2400):
                    samples.append(receipt(f"sample-{i}" if i % 2 else None))
                    traffic_started.set()
                    if finished.wait(.025):
                        return samples
                self.fail("replacement exceeded the traffic sample budget")

            # Hold a POST across the admission change by sending its body in two pieces.
            payload = "held-post"
            samples = []
            with ThreadPoolExecutor(max_workers=2) as executor, tls_connection(stream, host, cert) as (client, peer_serial):
                client.putrequest("POST", path, skip_host=True)
                client.putheader("Host", host)
                client.putheader("Content-Length", str(len(payload)))
                client.endheaders(payload[:1].encode())
                wait_for(lambda: any(s["active"] for s in report(admin).values()), "POST was not assigned")
                retiring, = [name for name, row in report(admin).items() if row["active"]]
                sampler = executor.submit(traffic)
                try:
                    self.assertTrue(traffic_started.wait(2))
                    drain = executor.submit(worker, env, "drain", retiring)
                    wait_for(lambda: report(admin)[retiring]["routing"] == "draining", "admission stayed open")
                    self.assertFalse(drain.done())
                    during = receipt("while-draining")
                    samples.append(during)
                    client.send(payload[1:].encode())
                    with client.getresponse() as response:
                        data = response.read()
                        self.assertEqual(response.status, 201, data)
                        held = json.loads(data)
                        samples.append((peer_serial, payload, held))
                    retired_id = held["instance"]
                    survivor = during[2]["instance"]
                    self.assertEqual({retired_id, survivor}, original)
                    result = drain.result(timeout=5)
                    self.assertEqual((result["routing"], result["active"]), ("drained", 0))
                    revision = str(result["revision"])

                    stop_server(workers[retiring])
                    wait_for(lambda: report(admin)[retiring]["health"] == "down", "old PHP worker stayed healthy")
                    offline = receipt("while-offline")
                    samples.append(offline)
                    self.assertEqual(offline[2]["instance"], survivor)
                    start_php(stack, sockets[retiring], bwrap)
                    wait_for(lambda: report(admin)[retiring]["health"] == "ready", "replacement did not warm up", timeout=45)
                    self.assertEqual(report(admin)[retiring]["routing"], "drained")
                    resumed = worker(env, "resume", retiring, "--revision", revision)
                    self.assertEqual(resumed["routing"], "available")
                finally:
                    finished.set()
                samples.extend(sampler.result(timeout=6))

            # Round robin visits both surviving sandboxes after the traffic generator has stopped.
            final = [receipt(), receipt()]
            final_ids = {data["instance"] for _, _, data in final}
            self.assertEqual(len(final_ids), 2)
            self.assertEqual(final_ids & original, {survivor})
            # Use each sandbox's most complete application ledger, including the retired
            # worker's final writes. Completion order may differ across client threads.
            ledgers, submitted = {}, []
            for observed_serial, write, data in warm + samples + final:
                self.assertEqual(observed_serial, serial)
                receipts = data["receipts"]
                if write is not None:
                    submitted.append(write)
                    self.assertEqual(receipts.count(write), 1)
                previous = ledgers.get(data["instance"], [])
                short, long = sorted((previous, receipts), key=len)
                self.assertEqual(long[:len(short)], short)
                ledgers[data["instance"]] = long
            self.assertEqual(set(ledgers), final_ids | {retired_id})
            self.assertGreater(len(submitted), 3)
            self.assertEqual(Counter(v for log in ledgers.values() for v in log), Counter(submitted))
            print(f"HTTPS replacement: {len(warm + samples + final)} successful responses; "
                  f"{len(submitted)} POSTs executed exactly once across three sandbox lifetimes.", flush=True)


if __name__ == "__main__":
    unittest.main()
