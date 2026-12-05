"""Check shared Trustee state and crash recovery with a disposable Valkey volume."""
import base64
from contextlib import ExitStack, closing
import hashlib
import http.client
import json
import os
from pathlib import Path
import secrets
import signal
import ssl
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "tests"))
from database_fixtures import VALKEY
from vhosts import certificate

RESOURCE = "/kbs/v0/resource"
REFERENCE = "/kbs/v0/reference-value"
REFERENCE_ID = "Parallax.Storage.measurement_0"


def b64url(data):
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


def admin_token(directory):
    now = int(time.time())
    claims = {"iss": "aperture-storage-test", "sub": "fixture", "role": "storage-test", "aud": "KBS",
              "iat": now, "exp": now + 600}
    unsigned = b64url(b'{"alg":"EdDSA","typ":"JWT"}') + "." + b64url(json.dumps(claims).encode())
    signing_input = directory / "claims"
    signing_input.write_text(unsigned)
    signature = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", directory / "admin.key",
                                         "-in", signing_input], timeout=5)
    return unsigned + "." + b64url(signature)


def configure(directory, password):
    tls_cert = certificate(directory / "tls", "localhost")
    certificate(directory / "signer", "fixture-verifier")
    private = directory / "admin.key"
    subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", private], check=True, timeout=5)
    subprocess.run(["openssl", "pkey", "-in", private, "-pubout", "-out", directory / "admin.pub"],
                   check=True, timeout=5)
    (directory / "valkey.conf").write_text(
        'dir /data\nsave ""\nappendonly yes\nappendfsync always\nmaxmemory 64mb\n'
        f"maxmemory-policy noeviction\nrequirepass {password}\n"
    )
    # The Valkey container runs under a separate UID. The parent directory is private on the host.
    (directory / "valkey.conf").chmod(0o444)
    storage = {"storage_type": "Redis", "backends": {"redis": {}}}
    (directory / "rvps.json").write_text(json.dumps({"storage": storage, "extractors": {"swid_extractor": {}}}))
    (directory / "as.json").write_text(json.dumps({
        "storage_backend": storage, "rvps_config": {"type": "GrpcRemote", "address": "http://references:50003"},
        "attestation_token_broker": {"signer": {"key_path": "/fixture/signer/privkey.pem",
                                               "cert_path": "/fixture/signer/fullchain.pem"}},
    }))
    return ssl.create_default_context(cafile=str(tls_cert))


def reference_message(digest):
    # Public file inventory for the storage test. The fixture never submits guest evidence.
    swid = f'''<SoftwareIdentity xmlns="http://standards.iso.org/iso/19770/-2/2015/schema.xsd"
       xmlns:rim="https://trustedcomputinggroup.org/resource/tcg-reference-integrity-manifest-rim-information-model/"
       xmlns:h="http://www.w3.org/2001/04/xmlenc#sha384">
       <Meta rim:PlatformManufacturerStr="Parallax" edition="Storage"/>
       <Payload><Resource type="Measurement" index="0" h:Hash0="{digest}"/></Payload>
       </SoftwareIdentity>'''
    return json.dumps({"version": "0.1.0", "type": "swid", "payload": base64.b64encode(swid.encode()).decode()})


class Broker:
    def __init__(self, address, context, token):
        host, port = address.rsplit(":", 1)
        if host != "127.0.0.1":
            raise RuntimeError("Expected a loopback broker")
        self.port, self.context, self.token = int(port), context, token

    def request(self, method, path, body=None, *, authenticated=True, expected=(200,)):
        headers = {"Authorization": "Bearer " + self.token} if authenticated else {}
        with closing(http.client.HTTPSConnection("localhost", self.port, context=self.context, timeout=4)) as client:
            client.request(method, path, body=body, headers=headers)
            with client.getresponse() as response:
                data = response.read(65536)
                if response.status not in expected:
                    raise RuntimeError(f"{method} {path} returned {response.status}, expected {expected}")
                return data

    def check_state(self, names, digest):
        if sorted(json.loads(self.request("GET", RESOURCE))) != sorted(names):
            raise RuntimeError("Broker resource inventory differs from acknowledged changes")
        if json.loads(self.request("GET", f"{REFERENCE}/{REFERENCE_ID}")) != [digest]:
            raise RuntimeError("Reference digest differs from the registered value")


def ready(check, seconds=30):
    deadline = time.monotonic() + seconds
    while True:
        try:
            return check()
        except (OSError, http.client.HTTPException, RuntimeError):
            if time.monotonic() >= deadline:
                raise
            time.sleep(.2)


def run():
    project = "aperture-trustee-" + secrets.token_hex(6)
    with ExitStack() as stack:
        directory = Path(stack.enter_context(TemporaryDirectory(prefix=project)))
        password = secrets.token_hex(32)
        context = configure(directory, password)
        env = {**os.environ, "TRUSTEE_TEST_DIR": str(directory), "TRUSTEE_TEST_PASSWORD": password,
               "TRUSTEE_TEST_VALKEY_IMAGE": VALKEY, "TRUSTEE_TEST_REDIS_URL": f"redis://:{password}@store:6379"}

        def compose(*args, timeout=60):
            return subprocess.check_output(["docker", "compose", "-p", project, "-f", str(HERE / "compose.yaml"),
                                            *args], env=env, text=True, timeout=timeout).strip()

        def broker(service):
            peer = Broker(compose("port", service, "8080"), context, token)
            ready(lambda: peer.request("GET", RESOURCE))
            return peer

        stack.callback(compose, "down", "--volumes", "--timeout", "5")
        compose("up", "-d", timeout=600)
        token = admin_token(directory)
        a, b = broker("broker-a"), broker("broker-b")
        a.request("GET", RESOURCE, authenticated=False, expected=(401, 403))
        marker = b"Aperture public storage fixture"
        digest = hashlib.sha384(marker).hexdigest()
        retained, removed = "demo/test/retained", "demo/test/removed"
        a.request("POST", REFERENCE, reference_message(digest))
        for name in (retained, removed):
            a.request("POST", f"{RESOURCE}/{name}", marker)
        b.check_state([retained, removed], digest)
        compose("kill", "-s", "SIGKILL", "broker-a")
        b.request("DELETE", f"{RESOURCE}/{removed}")
        b.check_state([retained], digest)
        print("Surviving broker read the shared reference and acknowledged the resource deletion.", flush=True)

        compose("kill", "-s", "SIGKILL", "store")
        b.request("GET", "/healthz", authenticated=False)
        for path, problem in ((RESOURCE, "PluginInternalError"), (f"{REFERENCE}/{REFERENCE_ID}", "RvpsError")):
            failure = json.loads(b.request("GET", path, expected=(401,)))
            if failure["type"].rsplit("/", 1)[-1] != problem:
                raise RuntimeError(f"Expected a storage-dependent {problem} for {path}")
        print("Store outage left /healthz green but both authenticated storage reads failed.", flush=True)
        # Remove the containers and their anonymous volumes. Only the named AOF data volume survives.
        compose("rm", "--stop", "--force", "--volumes", "broker-a", "broker-b", "verifier", "references", "store")
        compose("up", "-d")
        for service in ("broker-a", "broker-b"):
            restored = broker(service)
            restored.check_state([retained], digest)
            restored.request("GET", f"{RESOURCE}/{retained}", authenticated=False, expected=(401, 403))
        print("Valkey recovered from its append-only file. Both brokers saw the retained record and reference, "
              "and the deleted record stayed absent.", flush=True)


if __name__ == "__main__":
    def terminate(_signum, _frame):
        raise SystemExit(1)

    signal.signal(signal.SIGTERM, terminate)
    run()
