"""Verify Aperture against four disposable single-node database fixtures."""

import json
import os
import secrets
import subprocess
import time
from contextlib import ExitStack
from pathlib import Path
from tempfile import TemporaryDirectory

from streaming import BINARY

TARANTOOL_INIT = """
box.cfg({listen = '0.0.0.0:3301'})
local space = box.schema.space.create('aperture_fixture')
space:create_index('primary')
box.schema.user.create('fixture', {password = os.getenv('APERTURE_FIXTURE_PASSWORD')})
box.schema.user.grant('fixture', 'read,write', 'space', space.name)
require('fiber').sleep(3600)
"""


def run(*args, env=None, timeout=30):
    return subprocess.run(args, env=env, timeout=timeout, check=True, text=True, capture_output=True).stdout.strip()


def start(stack, image, port, *command, env=None, variables=(), entrypoint=None):
    flags = [flag for variable in variables for flag in ("--env", variable)]
    if entrypoint is not None:
        flags.extend(("--entrypoint", entrypoint))
    container = run(
        "docker", "run", "--detach", "--publish", f"127.0.0.1::{port}",
        *flags, image, *command, env=env,
    )
    stack.callback(subprocess.run, ["docker", "rm", "--force", "--volumes", container], capture_output=True)
    address = run("docker", "port", container, f"{port}/tcp")
    return container, address


def wait_for_database(name, driver, container, env):
    deadline = time.monotonic() + 40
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
            raise RuntimeError(f"{driver} probe failed: {result.stdout}{result.stderr}\n{log.stdout}{log.stderr}")
        time.sleep(0.5)


def main():
    env = os.environ.copy()
    env["APERTURE_FIXTURE_PASSWORD"] = "Ap9" + secrets.token_hex(16)
    env["PICODATA_ADMIN_PASSWORD"] = "Ap9" + secrets.token_hex(16)

    with ExitStack() as stack:
        directory = Path(stack.enter_context(TemporaryDirectory(prefix="aperture-databases-")))
        tarantool, tar_address = start(
            stack, "tarantool/tarantool:3.7.0", 3301, "-e", TARANTOOL_INIT,
            env=env, variables=["APERTURE_FIXTURE_PASSWORD"], entrypoint="tarantool",
        )
        picodata, pg_address = start(
            stack, "docker.binary.picodata.io/picodata:26.2.1", 4327,
            env=env, variables=["PICODATA_ADMIN_PASSWORD"],
        )
        aerospike, aero_address = start(stack, "aerospike/aerospike-server:8.0.0", 3000)
        valkey, redis_address = start(stack, "valkey/valkey:9.1.2", 6379)

        config = directory / "database.json"
        config.write_text(json.dumps({
            "default": "orders",
            "connections": {
                "auctions": {
                    "driver": "tarantool",
                    "address": tar_address,
                    "credentials": {"username": "fixture", "password_env": "APERTURE_FIXTURE_PASSWORD"},
                },
                "orders": {"driver": "picodata", "url_env": "APERTURE_TEST_PICODATA_URL"},
                "players": {"driver": "aerospike", "seeds": [aero_address]},
                "sessions": {"driver": "valkey", "url_env": "APERTURE_TEST_VALKEY_URL"},
            },
        }))
        env.update(
            APERTURE_DATABASE_CONFIG=str(config),
            APERTURE_TEST_PICODATA_URL=f"postgres://admin:{env['PICODATA_ADMIN_PASSWORD']}@{pg_address}/picodata?sslmode=disable",
            APERTURE_TEST_VALKEY_URL=f"redis://{redis_address}/",
        )

        wait_for_database("auctions", "tarantool", tarantool, env)
        wait_for_database(None, "picodata", picodata, env)
        wait_for_database("players", "aerospike", aerospike, env)
        wait_for_database("sessions", "valkey", valkey, env)

        subprocess.run(
            ["cargo", "test", "--locked", "--test", "database_connections", "--", "--ignored"],
            env=env, check=True, timeout=120,
        )


if __name__ == "__main__":
    main()
