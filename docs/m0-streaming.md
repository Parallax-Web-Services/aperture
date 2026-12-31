# M0 streaming spike

[Implementation plan](implementation-plan.md) · [Acceptance criteria](testing-and-acceptance.md)

The first Aperture executable runs two loopback HTTP listeners. The streaming listener returns request payload bytes from an Aperture-owned fixture. The administration listener exposes Laravel's boot health check. This work package exercises the framework and transport boundary before Aperture admits any site workloads.

## Run locally

Use Linux with Rustup, a native linker and C toolchain, and Python 3 for the integration tests. Rustup selects the toolchain in [rust-toolchain.toml](../rust-toolchain.toml).

```sh
cargo build --locked
python3 tests/streaming.py -v
```

To try the streaming endpoint, start the [CLI](cli.md) and use a second terminal for the two requests.

```sh
aperture serve --port 18080 --admin-port 18081
```

```sh
curl --noproxy '*' --data-binary 'name=++%20&_method=DELETE' http://127.0.0.1:18080/_aperture/stream
curl --noproxy '*' http://127.0.0.1:18081/healthz
```

Both listeners default to IPv4 loopback. Set `APERTURE_STREAM_BIND` to change the data listener's IP address. Administration stays on loopback. With `aperture serve`, the default ports are 8080 and 8081. Use `0` to select a free port. A service started without a command uses ephemeral ports unless configured. Startup prints both addresses after Laravel boots. Cleartext listeners accept HTTP/1.1 and HTTP/2 with prior knowledge. Use an HTTP/2-enabled curl with `--http2-prior-knowledge` for a cleartext HTTP/2 request.

## Enable HTTPS and HTTP/3

Set `APERTURE_TLS_CERT` to a PEM file containing the leaf certificate followed by any intermediate certificates. Set `APERTURE_TLS_KEY` to its unencrypted PEM private key. The certificate applies to both listeners and must cover the hostname or IP address that clients use. In HTTPS mode, each listener binds TCP and UDP on the same port.

```sh
aperture serve --cert fullchain.pem --key privkey.pem --port 18080 --admin-port 18081
```

| Protocol | Transport and selection |
| --- | --- |
| HTTP/1.1 | TLS 1.2 or 1.3 over TCP with the `http/1.1` ALPN identifier. HTTPS clients that omit ALPN use HTTP/1.1. |
| HTTP/2 | TLS 1.2 or 1.3 over TCP with the `h2` ALPN identifier. |
| HTTP/3 | QUIC over UDP with TLS 1.3 and the `h3` ALPN identifier. HTTPS responses over TCP advertise the same port through `Alt-Svc`. |

Startup fails if only one static TLS setting is present, the PEM inputs are invalid, or a required socket cannot bind. The default certificate pair is loaded at startup. Managed virtual hosts support SNI selection and atomic reload through Certbot's deploy hook. [Virtual host configuration](virtual-hosts.md)

Use a curl build with the corresponding protocol enabled and supply the issuing CA file when it is outside the system trust store.

```sh
curl --noproxy '*' --cacert /path/to/ca.pem --http2 https://127.0.0.1:18081/healthz
curl --noproxy '*' --cacert /path/to/ca.pem --http3-only https://127.0.0.1:18081/healthz
```

## Transport verification

The interoperable protocol tests use Python 3.11 or later, OpenSSL, and independent HTTP/2 and HTTP/3 clients. The test fixture signs a certificate chain and checks it against a temporary CA.

```sh
python3 -m venv /tmp/aperture-transport-tests
/tmp/aperture-transport-tests/bin/pip install 'aioquic==1.3.0' 'h2==4.3.0'
cargo build --locked
/tmp/aperture-transport-tests/bin/python tests/protocols.py -v
```

## Tested behavior

The [integration suite](../tests/streaming.py) ran against the built binary on x86-64 Ubuntu 22.04 under WSL2.

| Area | Observed result |
| --- | --- |
| Raw streaming | Clients received separate portions of an unfinished upload over HTTP/1.1, HTTP/2, and HTTP/3. The payload preserved form method and token fields, percent escapes, whitespace and binary bytes. The fixture returned no `Set-Cookie` header. HTTP/2 and HTTP/3 also served a second request on the same connection while the upload was still in progress. |
| Listener separation | Laravel answered `GET /healthz` on its administration listener. Each fixture path returned 404 on the other listener. The streaming fixture rejected GET with 405. |
| HTTPS | HTTP/1.1 connected with both enabled TLS versions. HTTP/2 negotiated through ALPN. The HTTP/3 client connected directly over QUIC. An untrusted CA or wrong hostname caused TLS verification to fail. |
| Request bounds | All three protocols returned 413 for a declared payload over 1 MiB. For uploads without a declared length, an extra byte after reaching 1 MiB aborted the HTTP/1.1 response or reset the HTTP/3 stream. HTTP/3 also reset a request whose body disagreed with its declared length. |
| Connection admission | With 32 streams open, the next connection waited while the administration endpoint stayed available. Disconnecting a stalled upload released a slot. |
| Drain | Accepted HTTP/1.1 and HTTP/3 uploads completed after SIGTERM. HTTP/3 sent GOAWAY with the first stream ID that had not been admitted. |

Both listeners cap active connections at 32 across TCP and QUIC, with up to 16 concurrent requests on a multiplexed connection. The connection lifetime is 15 seconds, including handshakes and drain. TLS and QUIC setup have a 5-second deadline. HTTP/1.1 uses a 5-second header deadline and one request per connection. HTTP/3 uses a 5-second deadline to resolve request headers after accepting each stream. HTTP/2 and HTTP/3 use a 32 KiB decoded header limit. SIGINT and SIGTERM stop admission and allow accepted work to finish within the original deadline.

Memory and slow-reader measurements remain pending. Proxying, payload trailer forwarding, HTTP upgrades, configuration import and reload, and sandbox admission still need implementation. The health check reports the Aperture application boot state only. Site readiness, compatibility with Apache or Nginx, and multi-host failure recovery remain unverified.

The pinned HTTP/3 stack has a known upload limitation when an empty DATA frame precedes more payload. [Hyperium h3 issue 372](https://github.com/hyperium/h3/issues/372)

## Framework and dependency choices

The administration listener boots Laravel through `Application::configure`, `with_routing` and `boot`. It serves Laravel's public `into_router` integration behind an explicit health route. The streaming fixture has its own Axum router outside Laravel's global and route-group middleware, including the form, session and CSRF paths. All three HTTP versions dispatch through those routers and apply the same streaming fixture body cap.

[Cargo.toml](../Cargo.toml) allows compatible Laravel Rust patch releases. Run `cargo update -p laravel-rust` to review an update and use `cargo build --locked` to reproduce the tested graph. [Cargo.lock](../Cargo.lock) records the full dependency resolution and registry checksums. The Laravel package's source metadata matches commit `8336a86f239bbc495434dc3fb99fad769ae12743`. The crate manifests declare MIT for the HTTP crates, MIT or Apache-2.0 for Quinn and tokio-rustls, and Apache-2.0, ISC, or MIT for Rustls.

| Component | Tested version | Upstream |
| --- | --- | --- |
| Rust toolchain | 1.99.0 | [Rust release](https://github.com/rust-lang/rust/releases/tag/1.99.0) |
| Laravel Rust | 0.7.0 | [Framework source at the published revision](https://github.com/laravel/rust-framework/tree/8336a86f239bbc495434dc3fb99fad769ae12743) |
| Axum, via Laravel | 0.8.9 | [Axum crate](https://crates.io/crates/axum/0.8.9) |
| Tokio | 1.53.2 | [Tokio crate](https://crates.io/crates/tokio/1.53.2) |
| Hyper and Hyper utilities | 1.11.1 and 0.1.21 | [Hyper crate](https://crates.io/crates/hyper/1.11.1), [Hyper utilities crate](https://crates.io/crates/hyper-util/0.1.21) |
| HTTP body trait and utilities | 1.1.0 and 0.1.5 | [Body trait crate](https://crates.io/crates/http-body/1.1.0), [Body utilities crate](https://crates.io/crates/http-body-util/0.1.5) |
| HTTP/3 and the Quinn adapter | 0.0.8 and 0.0.10 | [h3 crate](https://crates.io/crates/h3/0.0.8), [h3-quinn crate](https://crates.io/crates/h3-quinn/0.0.10) |
| Quinn | 0.11.12 | [Quinn crate](https://crates.io/crates/quinn/0.11.12) |
| Rustls and Tokio Rustls | 0.23.47 and 0.26.6 | [Rustls crate](https://crates.io/crates/rustls/0.23.47), [Tokio Rustls crate](https://crates.io/crates/tokio-rustls/0.26.6) |
| Bytes and Tower | 1.12.2 and 0.5.3 | [Bytes crate](https://crates.io/crates/bytes/1.12.2), [Tower crate](https://crates.io/crates/tower/0.5.3) |

## Integration findings

The checked-out Parallax Nebula CLI imports the Nucleus Go runtime pinned at `3da01eecab8c`. Nucleus owns authenticated fabric membership and transport. Aperture's site lifecycle and endpoint-authorization mapping remains open. [Nebula CLI and dependency pin](https://github.com/Parallax-Web-Services/nebula/tree/b5fccdec54e949bbac3407c9a1361aa42f51ee7c) · [Nucleus fabric source](https://github.com/Parallax-Web-Services/nucleus/tree/3da01eecab8caf2849823f50df1c9ef618ba7197/fabric).
