# M0 streaming spike

[Implementation plan](implementation-plan.md) · [Acceptance criteria](testing-and-acceptance.md)

The first Aperture executable runs two loopback HTTP listeners. The streaming listener returns request payload bytes from an Aperture-owned fixture. The administration listener exposes Laravel's boot health check. This work package exercises the framework and transport boundary before Aperture admits any site workloads.

## Run locally

Use Linux with Rustup, a native linker and C toolchain, and Python 3 for the integration tests. Rustup selects the toolchain in [rust-toolchain.toml](../rust-toolchain.toml).

```sh
cargo build --locked
python3 tests/streaming.py -v
```

To run the executable manually, choose two available ports.

```sh
APERTURE_STREAM_PORT=18080 APERTURE_ADMIN_PORT=18081 cargo run --locked
```

```sh
curl --noproxy '*' --data-binary 'name=++%20&_method=DELETE' http://127.0.0.1:18080/_aperture/stream
curl --noproxy '*' http://127.0.0.1:18081/healthz
```

Each listener binds IPv4 loopback. An unset port or a port of `0` selects an ephemeral port. Startup prints both addresses after Laravel boots. SIGINT and SIGTERM stop admission on both listeners and let accepted connections finish within their original deadlines.

## Tested behavior

The [integration suite](../tests/streaming.py) ran against the built binary on x86-64 Ubuntu 22.04 under WSL2.

| Area | Observed result |
| --- | --- |
| Raw streaming | The client received two separate portions of a chunked upload before sending its terminating chunk. The returned payload preserved form method and token fields, percent escapes, whitespace and binary bytes. The fixture returned no `Set-Cookie` header for the test request. |
| Listener separation | Laravel answered `GET /healthz` on its administration listener. Each fixture path returned 404 on the other listener. The streaming fixture rejected GET with 405. |
| Request bounds | A declared payload over 1 MiB returned 413 before upload. A chunked 1 MiB upload completed. An extra byte after the limit aborted the already-started response. |
| Connection admission | With 32 streams open, the next connection waited while the administration endpoint stayed available. Disconnecting a stalled upload released a slot. |
| Drain | An accepted stream completed after SIGTERM and the process exited successfully. |

The executable configures a 5-second HTTP header deadline, a 15-second connection deadline, a 32 KiB Hyper buffer limit and one request per connection. Memory and slow-reader measurements remain pending. The echo fixture covers HTTP payload bytes. Proxying, trailers, HTTP upgrades, TLS, configuration import and reload, and sandbox admission still need implementation. The health check reports the Aperture application boot state only. Site readiness, compatibility with Apache or Nginx, and multi-host failure recovery remain unverified.

## Framework and dependency choices

The administration listener boots Laravel through `Application::configure`, `with_routing` and `boot`. It serves Laravel's public `into_router` integration behind an explicit health route. Giving the streaming fixture its own Axum router keeps it outside Laravel's global and route-group middleware, including the form, session and CSRF paths. Hyper drives both listeners so the same connection bounds apply.

[Cargo.toml](../Cargo.toml) pins direct crate versions. [Cargo.lock](../Cargo.lock) records the full dependency resolution and registry checksums. The Laravel package's source metadata matches commit `8e5cd9b7918d1bc53e1bda85065f3d4a66903118`. Direct dependencies and Axum declare the MIT license in their crate manifests.

| Component | Pinned version | Upstream |
| --- | --- | --- |
| Rust toolchain | 1.99.0 | [Rust release](https://github.com/rust-lang/rust/releases/tag/1.99.0) |
| Laravel Rust | 0.1.5 | [Framework source at the published revision](https://github.com/laravel/rust-framework/tree/8e5cd9b7918d1bc53e1bda85065f3d4a66903118) |
| Axum, via Laravel | 0.8.9 | [Axum crate](https://crates.io/crates/axum/0.8.9) |
| Tokio | 1.53.2 | [Tokio crate](https://crates.io/crates/tokio/1.53.2) |
| Hyper and Hyper utilities | 1.11.1 and 0.1.21 | [Hyper crate](https://crates.io/crates/hyper/1.11.1), [Hyper utilities crate](https://crates.io/crates/hyper-util/0.1.21) |
| HTTP body trait and utilities | 1.1.0 and 0.1.5 | [Body trait crate](https://crates.io/crates/http-body/1.1.0), [Body utilities crate](https://crates.io/crates/http-body-util/0.1.5) |

## Integration findings

The checked-out Parallax Nebula CLI imports the Nucleus Go runtime pinned at `3da01eecab8c`. Nucleus owns authenticated fabric membership and transport. Aperture's site lifecycle and endpoint-authorization mapping remains open. [Nebula CLI and dependency pin](https://github.com/Parallax-Web-Services/nebula/tree/b5fccdec54e949bbac3407c9a1361aa42f51ee7c) · [Nucleus fabric source](https://github.com/Parallax-Web-Services/nucleus/tree/3da01eecab8caf2849823f50df1c9ef618ba7197/fabric).
