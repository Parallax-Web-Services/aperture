# Gateway resource limits

Environment variables set gateway-wide ceilings at startup. Named sites can tighten them in the routing JSON and hot-reload those settings. Use the same environment for operator commands that load the backend configuration. [Routing reload and rollback](load-balancing.md#hot-reload-and-rollback)

| Environment variable | Default | Accepted range |
| --- | ---: | --- |
| APERTURE_MAX_BODY_BYTES | 1048576 | 1–1073741824 |
| APERTURE_MAX_CONNECTIONS | 32 | 1–1024 |
| APERTURE_MAX_STREAMS | 16 | 1–128 |
| APERTURE_MAX_HEADER_BYTES | 32768 | 8192–262144 |
| APERTURE_HANDSHAKE_TIMEOUT_SECS | 5 | 1–120 |
| APERTURE_HEADER_TIMEOUT_SECS | 5 | 1–120 |
| APERTURE_CONNECTION_TIMEOUT_SECS | 15 | 1–86400 |
| APERTURE_REQUEST_IDLE_TIMEOUT_SECS | Configured connection lifetime (normally 15) | 1–86400 |
| APERTURE_DRAIN_TIMEOUT_SECS | 15 | 1–3600 |
| APERTURE_UPSTREAM_CONNECT_TIMEOUT_SECS | 3 | 1–120 |
| APERTURE_UPSTREAM_RESPONSE_TIMEOUT_SECS | 3 | 1–3600 |

Invalid or zero values fail startup. Connection admission applies separately to each listener, across TCP and QUIC. Stream count applies to HTTP/2 and HTTP/3. The header limit configures the HTTP/1 read buffer and HTTP/2/3 header-list constraints; exact accounting differs by protocol. The connection deadline is an absolute lifetime, not an idle timeout. The drain deadline bounds shutdown independently of that lifetime. The upstream response deadline includes connection, upload and initial response; it does not reset on activity. TCP/TLS and Unix socket connection attempts have additional bounded deadlines. Health probes retain the original three-second upper bound.

## Per-site body limits

Named HTTP sites can declare a lower maximum in the existing balancer JSON. Example with a global 64 MiB ceiling:

```sh
export APERTURE_MAX_BODY_BYTES=67108864
export APERTURE_CONNECTION_TIMEOUT_SECS=300
export APERTURE_UPSTREAM_RESPONSE_TIMEOUT_SECS=120
```

```json
{
  "mode": "round_robin",
  "site_body_limits": {"media": 33554432},
  "backends": [
    {"name": "media-1", "site": "media", "address": "127.0.0.1:9011"}
  ]
}
```

The site must exist in the backend configuration. A site override cannot exceed the global cap. Body enforcement remains streaming and rejects declared oversized bodies before dispatch. Unknown-length FastCGI input is buffered, and the existing isolated PHP-FPM profile retains its 1 MiB ceiling (including mixed pools with a PHP-FPM backend). Larger PHP uploads require a separate bounded FPM runtime and buffering policy. FastCGI response/header limits, keep-alive behavior and aggregate quotas remain outstanding.

See [issue #1](https://github.com/Parallax-Web-Services/aperture/issues/1) for the remaining core and certificate work.


## Per-site timeout overrides

Named sites can tighten the global upstream, idle and request lifetimes independently. With the global ceilings in the media example above, the routing file can include the following mapping.

```json
{
  "mode": "round_robin",
  "backends": [{"name": "media-1", "site": "media", "address": "127.0.0.1:9011"}],
  "site_timeouts": {
    "media": {
      "upstream_connect_secs": 2,
      "upstream_response_secs": 60,
      "request_lifetime_secs": 180,
      "idle_secs": 10
    }
  }
}
```

Set the relevant global environment ceilings at least as high as the requested overrides. Every override must be positive, no greater than its matching global ceiling, and refer to an existing named site. Omitted values inherit the global defaults. Upstream connect deadlines apply to HTTP TCP/TLS connection attempts and FastCGI sockets; the response deadline includes setup, upload and initial response. Health probes retain their existing global three-second bound.

The idle clock starts at dispatch. Nonempty upload data, response headers, nonempty response data and WebSocket traffic in either direction count as progress. Each request also retains its absolute lifetime. A busy WebSocket can exceed one idle interval and still reaches its hard deadline. For a streamed body, an independent timer closes the upstream and releases its worker slot even when a slow client stops reading. The client sees 504 before response headers or a truncated stream after headers. An ambiguous write receives one upstream attempt. PHP-FPM retains its own runtime limits.

Idle policy applies to routed requests across HTTP and FastCGI and to HTTP/1.1 WebSocket tunnels. TLS handshakes, client header reads, aggregate admission and HTTP/2/3 stream caps are listener-level settings. Independent per-site connection quotas remain open. [Loopback regression cases](../tests/routing_reload.py)

## Private ingress behind one proxy

Set `APERTURE_TRUSTED_PROXY` to a single IP address only on a listener dedicated to a known proxy. Configure `APERTURE_VHOST_DIR`, named application backends and an explicit registry. Restrict the data port to that proxy and the administration port to the operator. On a shared host, also restrict loopback connections by process identity. A loopback IP alone does not identify the calling tenant.

The proxy must overwrite `X-Forwarded-For` with one observed client IP. A different peer receives 403. Duplicate fields, lists, invalid addresses and a missing address from a remote proxy receive 400. A local health probe without this field retains its loopback address. Named HTTP origins with `application_host` receive the normalized address. Each hop derives the scheme from its own transport. Use HTTPS to a TLS-dependent origin.

With this setting the data listener omits the upload fixture, identifies gateway responses with `Server: Aperture` and writes method, status and time to response headers to stdout. Access records omit URLs and cookies. The private status page can contain request paths. The default listener continues to discard untrusted forwarding fields.
