"""Local ZhQL and MCP entry points for Aperture vhost registration."""

import argparse
import json
import os
import re
import subprocess
import sys
from threading import BoundedSemaphore
from typing import Literal

from mcp.server.mcpserver.exceptions import ToolError
from pydantic import StrictBool
from typing_extensions import NotRequired, TypedDict
from zhql import parse


PHRASEBOOK = {"add vhost": "clone", "bind vhost": "clone", "for site": "with", "to site": "with"}
EXPECTED = "Expected 'add vhost <hostname> [for site <site>][, with certbot]' or 'bind vhost <hostname> to site <site>'."
SLOTS = BoundedSemaphore(4)


class Registration(TypedDict):
    hostname: str
    site: str | None
    created: bool
    certbot_webroot: str
    certificate: Literal["not_requested", "certbot_succeeded"]
    bound: NotRequired[bool]


def apply_zhql(request: str) -> Registration:
    """Apply 'add vhost <hostname> [for site <site>][, with certbot]' or 'bind vhost <hostname> to site <site>'."""
    if len(request) > 1024:
        raise ToolError("ZhQL request exceeds 1024 characters")
    result = parse(request, PHRASEBOOK)
    if result["errors"]:
        error = result["errors"][0]
        raise ToolError(f"{error['message']} at {error['span']}")
    clauses = result["clauses"]
    if result.get("dialect") or not 1 <= len(clauses) <= 3:
        raise ToolError(EXPECTED)
    first = clauses[0]
    via = [entry["phrase"] for entry in first.get("via", [])]
    if first["type"] != "clone" or via not in (["add vhost"], ["bind vhost"]):
        raise ToolError(EXPECTED)
    binding = via == ["bind vhost"]
    site_phrase = "to site" if binding else "for site"
    site, issue = None, None
    for clause in clauses[1:]:
        if clause["type"] != "with" or len(clause["items"]) != 1:
            raise ToolError(EXPECTED)
        value = clause["items"][0]
        if [entry["phrase"] for entry in clause.get("via", [])] == [site_phrase] and site is None:
            site = value
        elif not binding and not clause.get("via") and value.lower() == "certbot" and issue is None:
            issue = True
        else:
            raise ToolError(EXPECTED)
    if binding:
        if site is None:
            raise ToolError(EXPECTED)
        return bind_vhost(first["ref"], site)
    return add_vhost(first["ref"], site, issue)


def add_vhost(hostname: str, site: str | None = None, certbot: bool | None = None) -> Registration:
    """Register a DNS hostname or park it. Managed public-looking names request Certbot by default; set certbot=false to skip issuance."""
    return run_vhost("vhost:add", hostname, site, certbot)


def bind_vhost(hostname: str, site: str) -> Registration:
    """Bind an existing parked hostname to a ready site and retain its certificate and webroot."""
    return run_vhost("vhost:bind", hostname, site, False)


def configured_alias(hostname: str) -> bool:
    path = os.environ.get("APERTURE_CERTBOT_ALIAS_FILE")
    if not path:
        return False
    try:
        if not os.path.isabs(path):
            raise ValueError("expected absolute alias file path")
        with open(path, "rb") as stream:
            raw = stream.read(65537)
        if len(raw) > 65536:
            raise ValueError("alias file exceeds 64 KiB")
        aliases = json.loads(raw)
        if not isinstance(aliases, list) or len(aliases) > 1024:
            raise ValueError("expected a list of up to 1024 certificate aliases")
        names = set()
        for alias in aliases:
            if not isinstance(alias, dict) or set(alias) != {"hostname", "lineage"}:
                raise ValueError("invalid certificate alias")
            child, parent = alias["hostname"], alias["lineage"]
            if (not isinstance(child, str) or not isinstance(parent, str)
                    or not canonical_dns(child) or not canonical_dns(parent)
                    or not child.endswith("." + parent)
                    or "." in child[:-(len(parent) + 1)] or child in names):
                raise ValueError("certificate alias must be a unique canonical direct child")
            names.add(child)
        return hostname.rstrip(".").lower() in names
    except (OSError, ValueError) as error:
        raise ToolError(f"Invalid certificate alias configuration: {error}") from error


def canonical_dns(name: str) -> bool:
    return (1 <= len(name) <= 253 and name == name.lower()
            and all(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
                    for label in name.split(".")))


def automatic_issuance(hostname: str) -> bool:
    policy = os.environ.get("APERTURE_CERTBOT_AUTO_ISSUE", "on")
    if policy not in ("on", "off"):
        raise ToolError("APERTURE_CERTBOT_AUTO_ISSUE must be on or off")
    if policy == "off" or not os.environ.get("APERTURE_CERTBOT_LIVE_DIR"):
        return False
    # This is a local-name exclusion policy, not a proof of public DNS ownership.
    # Certbot and its selected CA still perform normal domain validation.
    name = hostname.rstrip(".").lower()
    local_suffixes = {"test", "localhost", "local", "invalid", "example", "internal", "arpa", "onion", "alt"}
    return ("." in name and name.rsplit(".", 1)[-1] not in local_suffixes
            and not configured_alias(name))


def run_vhost(subcommand: str, hostname: str, site: str | None, certbot: bool | None) -> Registration:
    if not 1 <= len(hostname) <= 254 or "\x00" in hostname:
        raise ToolError("Expected an exact ASCII DNS hostname")
    if certbot is None:
        certbot = automatic_issuance(hostname)
    if not SLOTS.acquire(blocking=False):
        raise ToolError("Four vhost operations are already running")
    try:
        binary = os.environ.get("APERTURE_BIN", "aperture")
        command = [binary, subcommand]
        if site is not None:
            if not 1 <= len(site) <= 64 or "\x00" in site:
                raise ToolError("Invalid site ID")
            command.append(f"--site={site}")
        command.extend(["--", hostname])
        try:
            registration = subprocess.run(command, capture_output=True, text=True, timeout=10, stdin=subprocess.DEVNULL)
        except subprocess.TimeoutExpired as error:
            raise ToolError(f"{subcommand} timed out. Check the vhost before retrying.") from error
        except OSError as error:
            raise ToolError(f"Could not run Aperture: {error}") from error
        if registration.returncode:
            detail = (registration.stderr or registration.stdout).strip()
            raise ToolError(detail or f"Aperture rejected {subcommand}")
        result = json.loads(registration.stdout)
        result["certificate"] = "not_requested"
        if certbot:
            issue_certificate(result)
            result["certificate"] = "certbot_succeeded"
        return result
    finally:
        SLOTS.release()


def issue_certificate(registration: dict) -> None:
    name = registration["hostname"]
    plugin = os.environ.get("APERTURE_CERTBOT_DNS_PLUGIN")
    raw_zones = os.environ.get("APERTURE_CERTBOT_WILDCARD_ZONES", "")
    zones = [zone.strip() for zone in raw_zones.split(",")] if raw_zones else []
    if (any(not canonical_dns(zone) or "." not in zone for zone in zones)
            or len(set(zones)) != len(zones)):
        raise ToolError("Invalid APERTURE_CERTBOT_WILDCARD_ZONES")
    if zones and not plugin:
        raise ToolError("Wildcard zones require APERTURE_CERTBOT_DNS_PLUGIN")
    if plugin and not re.fullmatch(r"dns-[a-z0-9][a-z0-9-]{0,63}", plugin):
        raise ToolError("APERTURE_CERTBOT_DNS_PLUGIN must name an installed dns-* authenticator")
    if configured_alias(name):
        raise ToolError(f"{name} is registered as a certificate alias. Issue or renew its parent lineage instead.")
    command = ["certbot", "certonly", "--non-interactive", "--keep-until-expiring",
               "--cert-name", name, "-d", name]
    if plugin:
        # Credentials and plugin-specific options belong in the operator's
        # protected Certbot config, never in a tenant or MCP argument.
        command.extend(["--authenticator", plugin, "--preferred-challenges", "dns"])
        if name in zones:
            command.extend(["-d", "*." + name, "--expand"])
    else:
        command.extend(["--webroot", "--webroot-path", registration["certbot_webroot"]])
    config = os.environ.get("APERTURE_CERTBOT_CONFIG")
    if config:
        command.extend(["--config", config])
    # Keep Certbot and configured hook output off the MCP protocol stream.
    try:
        subprocess.run(command, stdin=subprocess.DEVNULL, stdout=sys.stderr, check=True, timeout=120)
    except subprocess.TimeoutExpired as error:
        raise ToolError(f"{name} is registered. Certbot timed out. Check its lineage before retrying.") from error
    except (OSError, subprocess.CalledProcessError) as error:
        raise ToolError(f"{name} is registered. Certbot failed ({error}). See the Certbot log.") from error


def serve_mcp():
    from mcp.server import MCPServer

    server = MCPServer("Aperture vhosts")

    @server.tool(name="add_vhost", description=add_vhost.__doc__)
    def register(hostname: str, site: str | None = None, certbot: StrictBool | None = None) -> Registration:
        return add_vhost(hostname, site, certbot)

    server.tool()(apply_zhql)
    server.tool()(bind_vhost)
    server.run(transport="stdio")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest="command", required=True)
    subcommands.add_parser("mcp", help="Start the stdio MCP server")
    subcommands.add_parser("zhql", help="Apply one ZhQL request").add_argument("request")
    args = parser.parse_args()
    if args.command == "mcp":
        serve_mcp()
    else:
        try:
            print(json.dumps(apply_zhql(args.request)))
        except ToolError as error:
            parser.exit(1, f"aperture: {error}\n")


if __name__ == "__main__":
    main()
