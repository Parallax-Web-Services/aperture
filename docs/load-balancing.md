# Load balancing and server status

Aperture streams incoming HTTP/1.1, HTTP/2, and HTTP/3 requests to an operator-defined pool. The data listener defaults to loopback. Set `APERTURE_STREAM_BIND` to an IP address and `APERTURE_STREAM_PORT` to the chosen port to use another ingress interface. The administration listener always binds IPv4 loopback. [HTTPS and QUIC setup](m0-streaming.md#enable-https-and-http3)


Backends may carry a `site` field to limit eligibility to hostnames registered for that site. Untagged backends serve requests to the default pool. [Configure a site and register its virtual host](virtual-hosts.md#route-to-a-site)

## Run the fabric demo

On a Linux or WSL2 machine with unprivileged user namespaces, install Bubblewrap and use Go 1.23 or newer with the pinned Rust toolchain. The runner also recognizes Nucleus's workspace-local Go toolchain. Place the Parallax Nucleus and Nebula checkouts beside Aperture, or set `NUCLEUS_SOURCE` and `NEBULA_SOURCE` to their directories. The runner verifies both source revisions before building. [Nucleus revision](https://github.com/Parallax-Web-Services/nucleus/tree/3da01eecab8caf2849823f50df1c9ef618ba7197) · [Nebula revision](https://github.com/Parallax-Web-Services/nebula/tree/b5fccdec54e949bbac3407c9a1361aa42f51ee7c)

```sh
cargo build --locked
python3 demo/run.py
```

The automated demo creates fresh identities in a temporary directory, pairs them with the real Nucleus and Nebula CLIs, and starts a local Nebula WSS relay. A temporary issuer supplies capabilities valid only on that relay. The beta member sends real inventory heartbeats through inner fabric mTLS to the Nucleus coordinator. A separate Nucleus observer reads the same coordinator through the local fabric interface. Aperture polls that observer's authenticated resource map. Application HTTP flows from Aperture to the configured origin addresses. The current Nebula relay carries the fixed `nucleus-fabric` service. [Relay contract](https://github.com/Parallax-Web-Services/nebula/blob/b5fccdec54e949bbac3407c9a1361aa42f51ee7c/docs/NEBULA.md) · [Demo source](../demo/run.py)

| Action | Observable result |
| --- | --- |
| Send four requests in round-robin mode | The responses identify alpha, beta, alpha, beta. The backend reply counters advance. |
| Hold one response open in least-connections mode | The active row names its origin, and the next three requests go to the other server. |
| Revoke beta with the Nebula CLI | Its HTTP probe still succeeds, membership becomes absent, and all five subsequent requests go to alpha. |
| Stop alpha | Aperture returns HTTP 503 once the probe marks it down. |

To keep the demonstration running with traffic, choose a duration in seconds. Open the **Server status** URL printed by the runner. The **Load balancer** URL returns the name of the worker that actually answered. Ctrl-C closes the demo and removes the temporary identities and processes.

```sh
python3 demo/run.py --mode least_connections --serve 600
```

Both synthetic responders run with separate user, mount, PID, IPC, network, and UTS namespaces. Each receives an already-bound loopback listener, a read-only release, one writable scratch directory, and a 64-descriptor limit. Each worker checks that the other worker's release is inaccessible. This provides one-host filesystem evidence. Production site admission, distinct host identities, aggregate cgroup limits, paid hosted enrollment, and independent-machine failover remain open.

## Configure a pool

Set `APERTURE_BALANCER_CONFIG` to the operator-managed JSON file when starting Aperture. The running gateway detects edits to this file. Each backend implements its selected health path with a 2xx response when ready. This example uses two local HTTP origins.

```json
{
  "mode": "least_connections",
  "max_in_flight_per_backend": 8,
  "backends": [
    {"name": "alpha", "address": "127.0.0.1:9011", "health_path": "/healthz"},
    {"name": "beta", "address": "127.0.0.1:9012", "health_path": "/healthz"}
  ]
}
```

- `round_robin` rotates through eligible backends. `least_connections` selects the fewest in-flight requests and rotates ties. Each request holds its slot until its response body finishes or is dropped.
- HTTP origins use `address` and HTTP/1.1. Remote addresses require a `tls` object with `server_name` and `ca_file`. Aperture verifies the certificate against that name and CA. Plain HTTP is available on loopback.
- A named HTTP site can set `application_host` to the exact DNS hostname for its readiness probes. On application requests this enables the registered public authority in `Host` and gateway-observed `X-Forwarded-Proto` and `X-Forwarded-For`. Backend connection address and TLS verification still use the origin settings. [HTTP application configuration](http-applications.md#connect-a-site)
- Local PHP-FPM origins use `php_fpm_socket` and FastCGI. The worker executes its fixed Laravel front controller and receives the public host, scheme, and peer address. Its row on the status page identifies the Unix socket. [PHP configuration and verification](php-fpm.md)
- An optional `nucleus` object sets `map_address` to the local resource map socket address, `token_env` to the variable holding its bearer token, and `fabric_id` and `viewer_node_id` to the expected full identities. Add the enrolled `node_id` to every backend in that pool. The operator supplies the service-address mapping. The resource map supplies membership and heartbeat state. The two inputs authorize routing only in combination with a passing application probe.
- Health and membership refresh in the background. Selection reads local state. Fresh HTTP probes last six seconds. A fabric view expires six seconds after collection and its online receipt is capped at ten seconds. Repeating a view cannot extend its validity. Revocation, invalid identity, and authorization denial remove eligibility on observation. An unreachable map can use the last accepted view until expiry.
- A pool supports up to 32 backends with 1–64 concurrent application requests per backend. Exhausted or unavailable capacity returns 503. An upstream connection failure returns 502, an expired request before response headers returns 504, and an oversized request returns 413. Aperture makes one upstream attempt per request. An interrupted write can have committed.
- The current profile limits request bodies to 1 MiB, upstream connection and response-header acquisition to three seconds, and connection lifetime to 15 seconds. It preserves the request path, query, and body bytes, removes hop-by-hop headers, sets the Host for HTTP origins, and discards untrusted forwarding headers. General CONNECT, non-WebSocket protocol upgrades, HTTP/2 and HTTP/3 extended CONNECT, and Apache configuration parsing remain outside this profile. The opt-in HTTP/1.1 WebSocket profile below is implemented in source but not yet qualified.

## Hot reload and rollback

The gateway checks the contents of `APERTURE_BALANCER_CONFIG` once per second. Publish the complete JSON file with an atomic rename in the same directory. A new file with the same length and timestamp is still detected. Aperture reads up to 64 KiB of routing JSON and 4 MiB per upstream CA bundle. It validates the candidate and probes newly introduced or changed eligible workers before switching routing generations. Unchanged workers keep their health observations, in-flight limits and drain holds. Each new request takes one routing generation. An admitted HTTP response can finish on its original origin while a new request uses the replacement.

| Operation | Effect on the running gateway |
| --- | --- |
| Save or replace the routing file | A valid candidate becomes active on the existing listeners. A failed check leaves the serving generation intact. The watcher checks a rejected candidate again after five seconds. |
| `kill -HUP "$aperture_pid"` | Reread the routing file immediately, including upstream CA files. Certbot also reloads its certificate snapshot when configured. Each succeeds or fails independently. |
| `kill -USR1 "$aperture_pid"` | Revalidate and activate the previous configuration as a new generation. One rollback is retained in process memory. Another rollback requires a subsequent forward activation. |
| Read `/server-status?format=json` on the loopback admin listener | Inspect `routing_generation`, `previous_routing_generation` and `routing_reload_error`. The HTML and plain-text views also show the active generation and any rejection. |

Rollback leaves the operator's file on disk intact and suppresses automatic reapplication of those same bytes. To keep the rollback across restart, restore that version of the file as well. An explicit HUP can reapply the file on disk. The first generation after process startup is 1.

A rollback rechecks current worker admission, Nucleus membership and TLS trust. Each CA path is read from disk again, including when only the contents of a bundle changed. Drain holds and membership expiry continue to apply. A trust-authority change cuts off work that relied on the former authority. A WebSocket also closes when its authorized backend assignment or WebSocket permission is removed. Requests already using a worker continue counting against capacity after a rename, and transferring a busy endpoint to another site waits for the old site's work to finish.

Routing reload changes gateway and named-site policy. Listener addresses and global environment ceilings are startup settings. For tenant code changes, the site watcher starts a new sandbox, waits for gateway admission and drains the old version. [Gateway limits](gateway-limits.md) · [Hot reload tenant code](http-applications.md#hot-reload-tenant-code)

## Drain and replace a worker

On Linux, set `APERTURE_WORKER_CONTROL_DIR` in the gateway and operator environments. Use a dedicated absolute directory owned by the gateway user. Keep it on a persistent local filesystem outside the site sandboxes. For example, prepare the directory before starting the gateway.

```sh
export APERTURE_WORKER_CONTROL_DIR="$HOME/.local/state/aperture/gateway-a/workers"
install -d -m 700 "$APERTURE_WORKER_CONTROL_DIR"
```

The gateway takes an exclusive lock on the directory, restores each configured worker's admission revision and listens on a private Unix socket. Run the following under the same operating-system account. Use the backend name from the pool configuration.

```sh
aperture worker status alpha
aperture worker drain alpha --timeout 15
```

A new drain normally requires another eligible backend belonging to the same site. The site watcher uses `drain --allow-excluded` to prepare an already excluded, idle slot on cold start. Draining a serving worker still requires an available peer. Operators can add `--expect-site SITE` and `--expect-address ADDRESS` to any worker command to require a matching assignment. The gateway closes admission under the same lock used to assign requests. Server status shows `draining` while previously assigned requests are active and `drained` when their responses finish or the clients disconnect. A successful drain reports the drained state, zero active requests and the worker revision. Piped output retains the JSON fields `routing`, `active` and `revision`. The gateway persists the hold across restart.

After a successful drain, stop the old process and start its replacement at the configured address or Unix socket. Pass the returned revision to resume. For example, if the drain returned revision 1, run the following command.

```sh
aperture worker resume alpha --revision 1 --timeout 30
```

The replacement needs a successful probe started after resume and valid configured membership before serving. The resume command reports success once it observes admission. Each command waits 15 seconds by default and accepts `--timeout` from 1 to 120 seconds. A timeout returns a failure status. A draining worker stays excluded, and a resumed worker can become eligible later. Check `worker status` after a timeout or lost reply. Repeating a transition with its original revision is idempotent. A stale revision cannot reopen a later drain.

This operation coordinates one gateway. Remaining capacity and application-level write outcomes still depend on the serving workers. The gateway makes one upstream attempt for a POST, including when the client disconnects.

## Read server status

Open `/server-status` on the administration port using a loopback hostname. The HTML page refreshes every three seconds. Use `/server-status?auto` for plain text or `/server-status?format=json` for a structured snapshot. The health route remains `/healthz`. [Apache mod_status reference](https://httpd.apache.org/docs/2.4/mod/mod_status.html)

The status dashboard and health page use the Nucleus palette with visible text for each state. Browsers that prefer `text/html` also receive a self-contained page for a parked hostname or an error generated by Aperture. A client sending `Accept: */*` receives the existing plain parked response or empty error body. The gateway passes through the site's own error responses. [Nucleus palette](https://nucleus.parallax.link/assets/nucleus.css)

Gateway totals cover requests on the data listener, including locally served requests. Each origin row shows node identity, routing eligibility, membership, HTTP readiness, concurrency, response counts, and the last HTTP reply. **Answered** counts received backend response headers, including application errors. **Completed** counts fully consumed responses. **Failed** counts failed exchanges and **Interrupted** counts dropped work. Body byte totals measure payload polled for delivery at the gateway. Active and recent dispatch rows include the method, path, backend, protocol, status, and elapsed time. The most recent 32 dispatches are retained. Query strings, headers, and bodies are omitted from these rows.

With the Python HTTP test dependencies installed, run the additional integration checks from the repository root. [Test environment](m0-streaming.md#transport-verification)

```sh
python3 tests/load_balancer.py -v
```


## HTTP/1.1 WebSocket forwarding

Source implementation, not compiled or integration-tested in this round. Enable the profile on a named or default HTTP backend by setting `"websocket": true` in its backend configuration. For example, a named site with a private WebSocket origin:

```json
{
  "mode": "least_connections",
  "max_in_flight_per_backend": 16,
  "backends": [
    {
      "name": "realtime-1",
      "site": "realtime",
      "address": "127.0.0.1:9001",
      "websocket": true
    }
  ]
}
```

Normal HTTP requests retain their original routing. Upgrade requests select only enabled HTTP backends in the requested site and pass through the same health, membership, capacity, host and TLS checks. FastCGI backends cannot enable this setting. Existing cookies, Origin and authorization fields pass through the normal header sanitizer; the application remains responsible for WebSocket authentication and origin policy.

The gateway checks the HTTP/1.1 GET handshake, version, nonce, origin's 101 acceptance hash and selected subprotocol. Invalid upgrades are rejected. Extension negotiation is disabled in this profile; the origin must accept uncompressed WebSocket connections. Frames are opaque and relayed with bounded bidirectional buffers, not parsed by the gateway. The application must enforce message-size and message-rate limits. Unsolicited upgrades, arbitrary CONNECT, HTTP/2 extended CONNECT and HTTP/3 WebSockets are unsupported.

An upgraded socket keeps its listener slot and worker reservation for the session. Byte progress in either direction resets its idle clock. Increase the absolute connection and request lifetimes for longer sessions. The upstream response deadline covers the upgrade handshake. Draining stops new sessions, and an existing authorized session can finish within its deadlines. Shutdown, membership revocation or expiry, and removal of the authorized WebSocket assignment close the tunnel. [Per-site idle and request deadlines](gateway-limits.md#per-site-timeout-overrides)

The status view counts the 101 reply and holds a backend activity entry labeled websocket while the tunnel is open. Completed relay bytes are recorded after a clean copy completes; aborted tunnels may have incomplete byte accounting. Native application WebSocket sessions, HTTP/2/3 upgrades, extension qualification and conformance/failure testing remain separate.


## Dynamic public-response gzip

Source implementation, unqualified in this round. Enable `"compress_public": true` on an HTTP or PHP-FPM backend to opt in. This setting enables streaming gzip for eligible responses; it is not a general compression policy for private application traffic.

Only ordinary GET/HEAD 200 responses explicitly marked Cache-Control: public, with a compressible media type, no Set-Cookie, no range, no declared trailers, no existing Content-Encoding and no private/no-store/no-cache/no-transform directives are candidates. Known bodies smaller than 256 bytes are excluded. Requests carrying Cookie, Authorization, proxy authorization, a query string, range or conditional headers, or no-transform are excluded from transformation. Server-sent events are excluded by media type. Invalid Accept-Encoding is passed through to the origin's ordinary response behavior.

Aperture selects gzip only when accepted and at least as preferred as identity. If an otherwise unencoded 200 GET/HEAD response from an opted-in backend cannot safely be compressed and identity is explicitly excluded, Aperture returns a non-cacheable 406 instead of compressing a sensitive response. Already encoded and partial responses remain the origin's responsibility. Candidate responses add Vary for Accept-Encoding, Cookie and Authorization. Transformed responses remove Content-Length, identity validators, range support and representation integrity headers; HEAD emits the negotiated headers without a body. Upstream-declared trailers are excluded, and unexpected trailers during transformation abort the response rather than silently altering their meaning.

Compression uses the existing locked flate2 crate in 16 KiB chunks with backpressure and the gateway's existing connection/admission limits. This is a conservative first profile. Dynamic Brotli and Zstandard encoding, richer negotiation/validator semantics, trailer interoperability, independent CPU budgets and performance/conformance qualification remain outstanding. Static workers separately support [precompressed gzip, Brotli and Zstandard assets](static-sites.md#precompressed-asset-variants).
