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

The site must exist in the backend configuration. A site override cannot exceed the global cap. Body enforcement remains streaming and rejects declared oversized bodies before dispatch. Unknown-length FastCGI input is buffered, and the existing isolated PHP-FPM profile retains its 1 MiB ceiling (including mixed pools with a PHP-FPM backend). Larger PHP uploads require a separate bounded FPM runtime and buffering policy. FastCGI response/header limits, per-site timeout overrides, idle timeouts, keep-alive behavior, aggregate quotas and live reconfiguration remain outstanding. Do not expose large limits publicly without sizing the relevant backend and gateway resources.

See [issue #1](https://github.com/Parallax-Web-Services/aperture/issues/1) for the remaining core and certificate work.
