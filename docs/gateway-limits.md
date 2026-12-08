# Gateway resource limits

Status: implemented source changes; not compiled or integration-tested in this round. Defaults preserve the existing gateway profile. Restart the gateway after changing environment variables; hot configuration activation is a separate work package. Use the same environment for operator commands that load the backend configuration.

| Environment variable | Default | Accepted range |
| --- | ---: | --- |
| APERTURE_MAX_BODY_BYTES | 1048576 | 1–1073741824 |
| APERTURE_MAX_CONNECTIONS | 32 | 1–1024 |
| APERTURE_MAX_STREAMS | 16 | 1–128 |
| APERTURE_MAX_HEADER_BYTES | 32768 | 8192–262144 |
| APERTURE_HANDSHAKE_TIMEOUT_SECS | 5 | 1–120 |
| APERTURE_HEADER_TIMEOUT_SECS | 5 | 1–120 |
| APERTURE_CONNECTION_TIMEOUT_SECS | 15 | 1–86400 |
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

The site must exist in the backend configuration. A site override cannot exceed the global cap. Body enforcement remains streaming and rejects declared oversized bodies before dispatch. Unknown-length FastCGI input is buffered, and the existing isolated PHP-FPM profile retains its 1 MiB ceiling (including mixed pools with a PHP-FPM backend). Larger PHP uploads require a separate bounded FPM runtime and buffering policy. FastCGI response/header limits, idle timeouts, keep-alive behavior, aggregate quotas and live reconfiguration remain outstanding. Do not expose large limits publicly without sizing the relevant backend and gateway resources.

See [issue #1](https://github.com/Parallax-Web-Services/aperture/issues/1) for the remaining core and certificate work.


## Per-site timeout overrides

Source implementation; no builds or tests performed in this round. Named sites can tighten the global upstream and request limits without affecting adjacent sites. Add a `site_timeouts` mapping to the balancer JSON, for example:

```json
"site_timeouts": {
  "media": {
    "upstream_connect_secs": 2,
    "upstream_response_secs": 60,
    "request_lifetime_secs": 180
  }
}
```

Set the relevant global environment ceilings at least as high as the requested overrides. Every override must be positive, no greater than its matching global ceiling, and refer to an existing named site. Omitted values inherit the global defaults. Upstream connect deadlines apply to HTTP TCP/TLS connection attempts and FastCGI sockets; the response deadline includes setup, upload and initial response. Health probes retain their existing global three-second bound.

The site request lifetime starts at gateway dispatch and bounds both the upstream response wait and streamed response body, including an upgraded WebSocket session. Before headers are committed, an elapsed gateway/upstream timeout returns 504. After headers are committed, the gateway aborts the response stream rather than rewriting its status. A timeout never proves an upstream write failed; there is no retry. Body deadlines are checked as the body is polled and do not replace the listener's independent connection lifetime deadline. PHP-FPM's own runtime limits still apply.

TLS handshake, client header reads, aggregate connection admission and HTTP/2/3 stream caps remain listener-level policies because they precede site routing or span multiplexed requests. These are absolute timeouts, not activity-reset idle timers. Independent per-site idle and connection quotas, and hot configuration activation remain open.
