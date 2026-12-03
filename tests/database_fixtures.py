"""Verify Aperture against four disposable single-node database fixtures."""

import json
import os
import secrets
import socket
import subprocess
import time
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory

from streaming import BINARY

YUGABYTE = "yugabytedb/yugabyte:2026.1.3.1-b6@sha256:d54820693f80a94c4ccf0ff10a86a34bc0065811c02412e62ed3686ec59d2cf0"
FOUNDATIONDB = "foundationdb/foundationdb:7.4.8@sha256:35659bf5f6d9a09645d43bbc7a0777a625e9272c37995ea43c954ea6eab67863"
AEROSPIKE = "aerospike/aerospike-server:8.0.0@sha256:bc0639b623ea750335e7e7740488715ef4216592b0b6c017e13720192e27accd"
VALKEY = "valkey/valkey:9.1.2@sha256:418652cfb58ef879d4978c33553735d7147016032d5aefaa14c828e611eb9dfd"


def run(*args, env=None, timeout=30):
    return subprocess.run(args, env=env, timeout=timeout, check=True, text=True, capture_output=True).stdout.strip()


def start(stack, image, port, *command, env=None, variables=(), host_port=""):
    flags = [flag for variable in variables for flag in ("--env", variable)]
    container = run(
        "docker", "run", "--detach", "--publish", f"127.0.0.1:{host_port}:{port}",
        *flags, image, *command, env=env, timeout=600,
    )
    stack.callback(subprocess.run, ["docker", "rm", "--force", "--volumes", container], capture_output=True)
    address = run("docker", "port", container, f"{port}/tcp")
    return container, address


def wait_for_database(name, driver, container, env):
    deadline = time.monotonic() + 120
    while True:
        command = [BINARY, "db:ping"] + ([name] if name else [])
        result = subprocess.run(command, env=env, timeout=12, text=True, capture_output=True)
        if result.returncode == 0:
            if f"({driver}) reachable" not in result.stdout:
                raise RuntimeError(f"Connection selected the wrong driver: {result.stdout}")
            print(result.stdout.strip(), flush=True)
            return
        if time.monotonic() >= deadline:
            log = subprocess.run(["docker", "logs", "--tail", "20", container], capture_output=True, text=True)
            detail = f"{result.stdout}{result.stderr}\n{log.stdout}{log.stderr}"
            raise RuntimeError(f"{driver} probe failed: " + detail.replace(env["YSQL_PASSWORD"], "[redacted]"))
        time.sleep(0.5)


def main():
    env = os.environ.copy()
    env["YSQL_PASSWORD"] = "Ap9" + secrets.token_hex(16)

    with ExitStack() as stack:
        directory = Path(stack.enter_context(TemporaryDirectory(prefix="aperture-databases-")))
        yugabyte, pg_address = start(
            stack, YUGABYTE, 5433, "bin/yugabyted", "start", "--background=false",
            env=env, variables=["YSQL_PASSWORD"],
        )
        # FoundationDB tells clients its public port, so both sides of Docker's map must match.
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            fdb_port = sock.getsockname()[1]
        cluster_file = directory / "fdb.cluster"
        coordinator = f"aperture:{secrets.token_hex(8)}@127.0.0.1:{fdb_port}"
        cluster_file.write_text(coordinator + "\n")
        fdb, _ = start(
            stack, FOUNDATIONDB, fdb_port, host_port=fdb_port,
            env={**env, "FDB_PORT": str(fdb_port), "FDB_NETWORKING_MODE": "host",
                 "FDB_CLUSTER_FILE_CONTENTS": coordinator},
            variables=["FDB_PORT", "FDB_NETWORKING_MODE", "FDB_CLUSTER_FILE_CONTENTS"],
        )
        aerospike, aero_address = start(stack, AEROSPIKE, 3000)
        valkey, redis_address = start(stack, VALKEY, 6379)
        run("docker", "exec", fdb, "fdbcli", "--timeout", "25", "--exec", "configure new single ssd")

        config = directory / "database.json"
        config.write_text(json.dumps({
            "default": "orders",
            "connections": {
                "ledger": {"driver": "foundationdb", "cluster_file": str(cluster_file)},
                "orders": {"driver": "yugabytedb", "url_env": "APERTURE_TEST_YUGABYTE_URL"},
                "players": {"driver": "aerospike", "seeds": [aero_address]},
                "sessions": {"driver": "valkey", "url_env": "APERTURE_TEST_VALKEY_URL"},
            },
        }))
        env.update(
            APERTURE_DATABASE_CONFIG=str(config),
            APERTURE_TEST_YUGABYTE_URL=f"postgres://yugabyte:{env['YSQL_PASSWORD']}@{pg_address}/yugabyte?sslmode=disable",
            APERTURE_TEST_VALKEY_URL=f"redis://{redis_address}/",
        )

        wait_for_database("ledger", "foundationdb", fdb, env)
        wait_for_database(None, "yugabytedb", yugabyte, env)
        wait_for_database("players", "aerospike", aerospike, env)
        wait_for_database("sessions", "valkey", valkey, env)

        subprocess.run(
            ["cargo", "test", "--locked", "--features", "foundationdb", "--test", "database_connections", "--", "--ignored"],
            env=env, check=True, timeout=120,
        )
        run("docker", "stop", "--time", "2", fdb)
        offline = subprocess.run([BINARY, "db:ping", "ledger"], env=env, timeout=12, text=True, capture_output=True)
        if offline.returncode == 0 or "foundationdb" not in (offline.stdout + offline.stderr):
            raise RuntimeError("Expected the live probe to report the stopped FoundationDB server")
        print("Stopped FoundationDB server failed its live probe within the deadline", flush=True)


if __name__ == "__main__":
    main()
