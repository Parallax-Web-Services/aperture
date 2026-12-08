"""Read-only certificate inventory for Aperture operators (Python stdlib + OpenSSL)."""

import argparse
import datetime
import json
import os
from pathlib import Path
import re
import ssl
import subprocess
import sys
import time


def canonical_dns(name):
    return (1 <= len(name) <= 253 and name == name.lower()
            and all(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
                    for label in name.split(".")))


def directory(variable):
    value = os.environ.get(variable)
    if not value:
        raise ValueError(f"set {variable}")
    path = Path(value)
    if not path.is_absolute() or not path.is_dir():
        raise ValueError(f"{variable} must be an existing absolute directory")
    return path


def aliases():
    filename = os.environ.get("APERTURE_CERTBOT_ALIAS_FILE")
    if not filename:
        return {}
    path = Path(filename)
    if not path.is_absolute():
        raise ValueError("certificate alias file must be an absolute path")
    with path.open("rb") as stream:
        data = stream.read(65537)
    if len(data) > 65536:
        raise ValueError("alias file exceeds 64 KiB")
    items = json.loads(data)
    if not isinstance(items, list) or len(items) > 1024:
        raise ValueError("expected up to 1024 aliases")
    result = {}
    for item in items:
        if not isinstance(item, dict) or set(item) != {"hostname", "lineage"}:
            raise ValueError("invalid certificate alias")
        name, lineage = item["hostname"], item["lineage"]
        if (not isinstance(name, str) or not isinstance(lineage, str)
                or not canonical_dns(name) or not canonical_dns(lineage)
                or not name.endswith("." + lineage)
                or "." in name[:-(len(lineage) + 1)] or name in result):
            raise ValueError("invalid certificate alias hostname")
        result[name] = lineage
    return result


def utc(seconds):
    return datetime.datetime.fromtimestamp(seconds, datetime.timezone.utc).isoformat()


def certificate(path, warning_days, now):
    if not path.is_file():
        return {"status": "missing"}
    try:
        # Inspect only the public certificate; never read or print private keys.
        with path.open("rb") as stream:
            pem = stream.read(1024 * 1024 + 1)
        if len(pem) > 1024 * 1024:
            raise ValueError("certificate chain exceeds 1 MiB")
        output = subprocess.run(
            ["openssl", "x509", "-inform", "PEM", "-noout",
             "-startdate", "-enddate", "-serial", "-fingerprint", "-sha256"],
            input=pem, capture_output=True, check=True, timeout=10,
            env={**os.environ, "LC_ALL": "C"},
        ).stdout.decode("ascii")
        values = dict(line.split("=", 1) for line in output.splitlines() if "=" in line)
        start = ssl.cert_time_to_seconds(values["notBefore"])
        end = ssl.cert_time_to_seconds(values["notAfter"])
        remaining = end - now
        if now < start:
            status = "not_yet_valid"
        elif remaining <= 0:
            status = "expired"
        elif remaining <= warning_days * 86400:
            status = "expiring"
        else:
            status = "valid"
        return {
            "status": status,
            "not_before": utc(start),
            "expires_at": utc(end),
            "seconds_remaining": int(remaining),
            "serial": values["serial"],
            "sha256_fingerprint": next((v for k, v in values.items()
                                        if k.lower().endswith("fingerprint")), None),
        }
    except (OSError, ValueError, KeyError, OverflowError, subprocess.SubprocessError):
        return {"status": "unreadable_or_invalid"}


def inventory(warning_days):
    registry = directory("APERTURE_VHOST_DIR")
    live = directory("APERTURE_CERTBOT_LIVE_DIR")
    mapping = aliases()
    now = time.time()
    cache = {}
    hosts = []
    for entry in sorted(registry.iterdir(), key=lambda p: p.name):
        name = entry.name
        if not canonical_dns(name) or entry.is_symlink() or not entry.is_dir():
            continue
        exact = live / name / "fullchain.pem"
        lineage = name if exact.is_file() else mapping.get(name, name)
        # A shared lineage must itself be an explicitly registered host.
        parent = registry / lineage
        if not parent.is_dir() or parent.is_symlink():
            details = {"status": "missing"}
        else:
            if lineage not in cache:
                cache[lineage] = certificate(live / lineage / "fullchain.pem",
                                             warning_days, now)
            details = cache[lineage]
        hosts.append({"hostname": name, "lineage": lineage, **details})
    return {"source": "on_disk_certbot_lineages", "checked_at": utc(now),
            "warning_days": warning_days, "hosts": hosts}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--warning-days", type=int, default=21)
    parser.add_argument("--check", action="store_true",
                        help="Exit 1 if any registered hostname has a non-valid on-disk certificate")
    args = parser.parse_args()
    if not 1 <= args.warning_days <= 365:
        parser.error("--warning-days must be from 1 through 365")
    try:
        report = inventory(args.warning_days)
    except (OSError, ValueError) as exc:
        parser.exit(2, f"aperture certificates: {exc}\n")
    print(json.dumps(report, indent=2))
    if args.check and any(host["status"] != "valid" for host in report["hosts"]):
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
