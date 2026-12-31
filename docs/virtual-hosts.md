# Register a virtual host

Aperture can park an exact DNS hostname or route it to the eligible backends of one named site. A registration takes effect on the next request and survives a gateway restart. The Rust command, ZhQL adapter and MCP tools all use the same registration operation.

## Try a parked host

Use a dedicated registry outside your published files. The [CLI](cli.md) creates the directory on first registration.

```sh
aperture vhost add shop.example.test --registry hosts
aperture serve --registry hosts
```

In a second terminal, send the hostname directly to the listener.

```sh
curl --noproxy '*' --resolve shop.example.test:8080:127.0.0.1 http://shop.example.test:8080/
```

The response is `Aperture vhost shop.example.test is parked.` The CLI confirms that the hostname is parked. The low-level `vhost:add` JSON result includes the canonical hostname, site, Certbot webroot and a `created` flag. Repeating the same binding returns `created: false`. A conflicting binding fails and leaves the original active. Hostnames are ASCII DNS names, compared case-insensitively with one optional trailing dot.

For a persistent installation, set `APERTURE_VHOST_DIR` to a dedicated absolute directory on a local Linux filesystem supporting atomic no-replace rename. Give the operator write access, the gateway read and search access, and Certbot write access to its webroots. Keep these paths outside tenant filesystems. The administration listener exposes no vhost mutation endpoint.

## Route to a site

Add a `site` field to each backend belonging to that site in the [balancer configuration](load-balancing.md). For example, this pool points to an existing HTTP worker on loopback.

```json
{
  "mode": "round_robin",
  "backends": [
    {"name": "shop-1", "site": "shop", "address": "127.0.0.1:19001"}
  ]
}
```

Save this as `pool.json`. Stop the earlier gateway, register a new hostname and start with the pool.

```sh
aperture vhost add store.example.test --site shop --config pool.json --registry hosts
aperture serve --config pool.json --registry hosts
```

Registration checks that the site is declared. Runtime selection checks health, capacity and the configured membership policy on each request. Backends tagged with a site are exclusive to that site's hostnames. If every eligible backend for the site is unavailable, Aperture returns HTTP 503. Untagged backends continue serving the default pool. Provisioning site workers and their sandboxes is a separate lifecycle operation.

## Activate a parked host

Once the `shop` worker is ready on that gateway, bind the parked hostname from the operator environment. Use the same registry directory. If you changed the status port, pass it with `--admin-port`.

```sh
aperture vhost bind shop.example.test --site shop --registry hosts
```

The operator checks the gateway's loopback administration listener. The gateway identifies its open registry directory and checks that at least one backend for the site passes its health, membership and capacity checks. An undeclared or unavailable site, an unreachable listener, or a different registry leaves the hostname parked. When administration uses TLS, set `APERTURE_ADMIN_CA_FILE` to the PEM trust anchor and `APERTURE_ADMIN_TLS_NAME` to the certificate's DNS name (default `localhost`). The connection always goes to `127.0.0.1`.

The low-level `vhost:bind` command returns `bound: true`. The next request uses the site's pool. The hostname keeps its Certbot webroot, outstanding HTTP-01 challenges and serving certificate. Repeating the same bind returns `bound: false`, including after a lost response. A different site cannot claim an existing binding. Eligibility is checked again for each request, so a later worker outage can still produce HTTP 503.

## ZhQL and MCP

Install the operator dependencies in a Python virtual environment. The ZhQL source pin requires read access to the Parallax repository. The tested Python version is 3.13.

```sh
export APERTURE_BIN="$(command -v aperture)"
export APERTURE_VHOST_DIR="$PWD/hosts"
export APERTURE_ADMIN_PORT=8081
python3 -m venv /tmp/aperture-operator
/tmp/aperture-operator/bin/python -m pip install -r tools/requirements-vhosts.txt
/tmp/aperture-operator/bin/python tools/vhosts.py zhql 'add vhost hello.example.test'
/tmp/aperture-operator/bin/python tools/vhosts.py zhql 'add vhost store.example.test for site shop, with certbot'
/tmp/aperture-operator/bin/python tools/vhosts.py zhql 'bind vhost hello.example.test to site shop'
```

The second ZhQL example requests issuance using the Certbot configuration below. The `.test` names work with a local CA such as Pebble. For public issuance, substitute a domain you control. The phrasebook uses Parallax's ZhQL 0.3 parser and validates the entire request before registration. Unsupported clauses produce an error.

Configure an MCP client to launch the adapter over stdio. Substitute your checkout, executable, registry and pool paths.

```json
{
  "mcpServers": {
    "aperture": {
      "command": "/tmp/aperture-operator/bin/python",
      "args": ["/absolute/path/to/aperture/tools/vhosts.py", "mcp"],
      "env": {
        "APERTURE_BIN": "/absolute/path/to/.local/bin/aperture",
        "APERTURE_VHOST_DIR": "/absolute/path/to/vhosts",
        "APERTURE_BALANCER_CONFIG": "/absolute/path/to/pool.json",
        "APERTURE_ADMIN_PORT": "18081"
      }
    }
  }
}
```

The client discovers `add_vhost(hostname, site?, certbot?)`, `bind_vhost(hostname, site)` and `apply_zhql(request)`. In the ZhQL/MCP operator, issuance defaults to on for public-looking hostnames when `APERTURE_CERTBOT_LIVE_DIR` is configured in the operator environment. Single-label names and reserved local suffixes (including .test, .localhost, .local and .internal) are excluded by default. Explicit `certbot: true` / `with certbot` still requests issuance; MCP `certbot: false` or operator-wide `APERTURE_CERTBOT_AUTO_ISSUE=off` opts out of automatic issuance. This is a naming policy, not proof of domain ownership; normal ACME validation remains required. The native Rust `vhost:add` command remains the low-level registration primitive. `certbot_succeeded` means Certbot obtained or retained the certificate. A failed issuance reports the hostname already registered. A timeout leaves the issuance outcome open. Check the lineage before repeating the request.

## Certbot issuance and renewal

Configure the gateway with `APERTURE_CERTBOT_LIVE_DIR` pointing to Certbot's existing `live` directory, which can start empty. Give the gateway read access to the registered hosts' chains, private keys and the archive files referenced by Certbot's symlinks. The data listener then serves HTTPS. A separate cleartext listener on `APERTURE_ACME_PORT` serves HTTP-01 challenges and redirects registered hosts with loaded managed certificates to HTTPS (308, preserving path and query). Registered hosts without a loaded managed certificate return 503 with Retry-After; unknown hosts are not redirected. ACME challenge requests never redirect. Set `APERTURE_HTTPS_PUBLIC_PORT` if the advertised HTTPS port is not 443, or `APERTURE_HTTPS_REDIRECTS=off` for challenge-only listeners. Redirect readiness follows the atomic loaded-certificate snapshot, not a separate filesystem lookup. Use the certificate inventory and admin status below to monitor certificate expiry and reloads. Both use `APERTURE_STREAM_BIND`, which defaults to loopback. For public issuance, DNS and ingress must deliver requests for the hostname on TCP port 80 to the challenge listener. [Let's Encrypt HTTP-01](https://letsencrypt.org/docs/challenge-types/#http-01-challenge)

Install Certbot on the operator's PATH and configure its ACME account. To select a particular Certbot INI file, set `APERTURE_CERTBOT_CONFIG` in the operator or MCP environment. For automatic issuance or with `certbot: true` or `with certbot`, the adapter runs the equivalent of the following command using separate arguments.

```sh
certbot certonly --non-interactive --keep-until-expiring --webroot \
  --webroot-path "$APERTURE_VHOST_DIR/store.example.test" \
  --cert-name store.example.test -d store.example.test
```

Configure Certbot's deploy hook to send `SIGHUP` to the running Aperture service after issuance or renewal. For a foreground instance with a known PID, `kill -HUP "$aperture_pid"` triggers the same reload. Use the service supervisor to address a persistent instance. Run Certbot's ordinary renewal timer or `certbot renew`. [Certbot webroot](https://eff-certbot.readthedocs.io/en/stable/using.html#webroot) · [Renewal hooks](https://eff-certbot.readthedocs.io/en/stable/using.html#renewing-certificates)

Aperture matches SNI to `live/<hostname>/fullchain.pem` and `privkey.pem`. TCP TLS and QUIC share the certificate snapshot. Reload validates the registered lineages and swaps the snapshot atomically. A bad key pair or a certificate for the wrong hostname leaves the serving snapshot intact. The existing `APERTURE_TLS_CERT` and `APERTURE_TLS_KEY` pair can supply a default certificate and secure the administration listener. Without that pair, administration uses cleartext loopback and unknown SNI has no fallback certificate.

## DNS-01 and wildcard lineages

Source implementation; no provider or integration tests were run for this round.

Install an approved Certbot DNS plugin and configure its provider-specific options in a protected Certbot configuration file. For example, with the official Cloudflare plugin:

```sh
export APERTURE_CERTBOT_DNS_PLUGIN=dns-cloudflare
export APERTURE_CERTBOT_CONFIG=/etc/aperture/certbot.ini
export APERTURE_CERTBOT_WILDCARD_ZONES=example.com
export APERTURE_CERTBOT_ALIAS_FILE=/etc/aperture/certificate-aliases.json
```

The operator-controlled INI file can reference the provider credentials file. Use scoped DNS permissions and restrictive file modes. Never put API tokens in ZhQL, MCP arguments, Git, or tenant-writable configuration. See [Certbot DNS plugins](https://eff-certbot.readthedocs.io/en/stable/using.html#dns-plugins) and the installed plugin's documentation. The CA remains configurable through the existing Certbot INI file (manual issuer selection, not automatic failover).

When a DNS plugin is selected, the adapter requests DNS-01 instead of webroot validation. Only explicitly allowlisted zone names request both the apex and its one-label wildcard (e.g. example.com and *.example.com), stored under the canonical apex lineage. Certbot retains the plugin configuration for renewals. Expanding a lineage that already contains unrelated SANs is not supported by this profile; maintain those certificates separately.

The gateway and operator share an explicit, operator-owned alias file:

```json
[
  {"hostname": "shop.example.com", "lineage": "example.com"},
  {"hostname": "blog.example.com", "lineage": "example.com"}
]
```

Register the apex and obtain its certificate using the operator, then register the desired individual hosts. Alias entries may be staged before registration. Registration skips automatic issuance for aliases; explicit alias issuance is rejected to avoid conflicting with the declared lineage. After alias changes or registering a new alias, signal the gateway with SIGHUP to load the complete new snapshot. Issuance and renewal also use the existing deploy hook.

An alias must be a canonical registered direct child of the apex. A matching exact certificate on disk takes precedence. The gateway reuses the loaded parent certificate and key within the same atomic snapshot and rustls verifies that the certificate covers each alias. Invalid configuration or a certificate that does not cover the alias rejects the candidate snapshot. An unregistered alias or unavailable parent lineage is pending; no wildcard routing is introduced. The certificate and private key are gateway-owned and never mounted into tenant workloads.

This is a single-gateway certificate reuse profile, not distributed key synchronization. No provider credentials are supplied by Aperture; plugin installation, configuration, issuance, renewal and alias behavior remain unqualified until exercised against a test CA and provider.

## Certificate inventory and unattended renewal

The loopback administration listener exposes `GET /certificates` when Certbot is configured. It returns the current loaded hostname-to-lineage map, the Unix time of the last successful snapshot activation, last reload attempt time and success flag. A rejected reload leaves the previous serving snapshot intact and records the failed attempt. No private keys, credentials or certificate paths are returned.

To inspect expiration and serial numbers of public certificates currently on disk:

```sh
python3 tools/certificates.py --warning-days 21 --check
```

The operator utility requires Python and OpenSSL. It uses the same registry, live directory and optional alias file as the gateway. The JSON report distinguishes missing, expired, not-yet-valid, expiring, valid and unreadable certificates; `--check` exits 1 for any registered host that is not valid under the warning policy, including intentionally parked or unmanaged hosts. Configuration errors exit 2. A valid on-disk timestamp is **not** proof that the certificate covers a hostname, chains to a trusted CA, or is actually being served. Compare against the gateway's loaded mapping and reload status and use a certificate-verifying TLS client to confirm the presented certificate. Live expiry enforcement and active network expiry monitoring remain future work.

Use the normal Certbot renewal timer if already provided by the package. The optional [systemd files](../packaging/systemd/) supply a twice-daily renewal service/timer and an executable deploy hook for installations that do not already have a timer. Configure Certbot to use the appropriate account and config directory; override the example service command if your installation uses a non-default configuration. Install the hook in the selected Certbot configuration's `renewal-hooks/deploy` directory and adjust the target service name if it is not `aperture.service`. The timer intentionally does not force renewal. Inspect renewal failures in Certbot logs and the timer's service journal; the gateway status reports reload failures, not the CA's issuance result. Do not enable a duplicate timer or install the templates on a live host without an explicit deployment decision.

Source changes and packaging templates have not been executed or qualified in this round.

## Verification

Run these commands after building the binary and installing the operator dependencies. The second suite also needs `certbot`, `pebble` and `pebble-challtestsrv` on PATH.

```sh
/tmp/aperture-operator/bin/python tests/vhosts.py -v
PATH="/tmp/aperture-operator/bin:$PATH" /tmp/aperture-operator/bin/python tests/certbot_webroot.py -v
```

The first suite covers MCP discovery, concurrent registration and binding, live readiness checks, persistence, site routing, challenge isolation and SNI reload. The second issues a certificate for a parked host through a disposable Pebble CA. It verifies that MCP binding switches HTTPS to a sandboxed static worker with the same certificate serial and that Certbot renewal then serves a new serial for the same site. This profile covers exact names on a single gateway. Wildcard certificates, DNS-01, Apache/Nginx vhost import and cross-node distribution remain outside the tested profile.

With the Laravel PHP-FPM demo installed and built, run the following additional test in the same operator environment. Set `APERTURE_TEST_BWRAP` to the demo's Bubblewrap executable when using a local build. The test compares a named HTTPS GET and form POST, including both cookies, against an Apache TLS virtual host using the same Laravel worker. It verifies the certificate serial across activation and checks that a PHP outage leaves a neighboring HTTPS site available. A checkout without the PHP demo reports this test as skipped. [Named HTTPS test](../tests/php_vhost_binding.py)

```sh
/tmp/aperture-operator/bin/python tests/php_vhost_binding.py -v
```
