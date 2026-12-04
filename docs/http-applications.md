# HTTP application hosting

Aperture can front independently deployed application servers, or launch each site from a read-only Linux release with `aperture-app`. Clients use the gateway's HTTP/1.1, HTTP/2 or HTTP/3 listener. The gateway forwards HTTP/1.1 to the selected site instance. A host registration identifies the site, and the load balancer selects a ready instance for that site. [Load balancing](load-balancing.md) · [Virtual hosts and certificates](virtual-hosts.md)

## Tested sites

| Framework and versions | How the native worker accepts traffic |
| --- | --- |
| ASP.NET Core 10.0.15 on Kestrel | Configure the listener with `ListenHandle(3)` and enable forwarded headers for the gateway. [Kestrel API](https://learn.microsoft.com/en-us/dotnet/api/microsoft.aspnetcore.server.kestrel.core.kestrelserveroptions.listenhandle) |
| Django 5.2.20 on Python 3.13.18 and Gunicorn 27.0.1 | Gunicorn picks up the activated socket and serves Django's WSGI application. Configure `ALLOWED_HOSTS` and `SECURE_PROXY_SSL_HEADER`. [Django deployment](https://docs.djangoproject.com/en/5.2/howto/deployment/wsgi/gunicorn/) · [Gunicorn socket activation](https://docs.gunicorn.org/en/stable/deploy.html#systemd) |
| Rails 8.1.4.1 on Ruby 3.4.13 and Puma 8.1.4 | Puma serves the Rack entry point with `bind_to_activated_sockets 'only'`. Rails host authorization admits the site's public name. [Puma socket activation](https://puma.io/puma/file.systemd.html) |
| Express 5.3.0 on Node.js 24.23.0 | Call `app.listen({ fd: 3 })` and trust the gateway's loopback address for scheme and client IP. [Node.js listener handles](https://nodejs.org/api/net.html#serverlistenhandle-backlog-callback) |
| chi 5.5.0 on Go 1.27.3 | Pass fd 3 to `net.FileListener` and serve the chi router with `http.Server.Serve`. [Go net](https://pkg.go.dev/net#FileListener) |
| Axum 0.8.9 on Rust 1.99.0 and Tokio 1.53.2 | Adopt fd 3 as a TCP listener, set nonblocking mode, and call `axum::serve` on the Tokio listener. [Axum serve](https://docs.rs/axum/0.8.9/axum/fn.serve.html) |

## Run the six-site proof

Use an ordinary Linux account with unprivileged user namespaces, Bubblewrap with `--ro-bind-fd`, `--disable-userns` and `--size`, Python 3, OpenSSL, the repository Rust toolchain, Go and GNU strip. Docker BuildKit packages the six demo release directories. After packaging, the verification and serving commands run directly on Linux. The reference machine was Linux x86-64 with Bubblewrap 0.8.0. Build the Go and Rust binaries for the release architecture and a compatible Linux libc. [Bubblewrap setup on Ubuntu 22.04](php-fpm.md#run-the-proof)

```sh
cargo build --locked
python3 demo/apps/prepare.py
python3 demo/apps/run.py
```

If Bubblewrap is installed separately, pass `--bwrap /absolute/path/to/bwrap` to the runner and launcher. The packager accepts `GO` and `CARGO` executable paths. Releases go under `target/runtime-sites/`. Use `--output DIR` and `--releases DIR` together to build and test a fresh set. An individual release can be prepared with `python3 demo/apps/prepare.py node`. [Fixture sources and locks](../demo/apps) · [Fixture provenance](software-provenance.md#http-application-fixtures)

The runner creates six local certificates and registrations. It verifies SNI and a site-specific GET on each name, then sends a 16 KiB binary POST with repeated and percent-encoded query fields. Each application must return 201, the exact body, its public host and port, scheme, client address and original query. The runner compares that response with the same request made directly to the site using the gateway's observed metadata. It checks the answering worker in server status, stops the Node.js worker, waits for exclusion, verifies 503 on that name and 200 on all five neighbors, then starts a replacement on the same port and verifies recovery. A separate transport regression checks the named HTTP backend over cleartext HTTP/1.1, HTTPS with HTTP/2, and HTTP/3 over QUIC. [Six-site proof](../demo/apps/run.py) · [Transport regression](../tests/load_balancer.py)

## Connect a site

For a native release, prepare a filesystem containing the runtime, its libraries, assets, `/bin/sh`, `/app`, and an executable `/app/start`. The launcher passes a pre-bound IPv4 loopback TCP listener as fd 3 with `LISTEN_FDS=1` and `LISTEN_PID` set to the site process. A shell entry point should `exec` its server to retain that PID. The launcher also accepts an absolute entry point and literal arguments after `--`. This example runs the packaged Express application on port 19021.

```sh
target/debug/aperture-app target/runtime-sites/node --port 19021
```

The launcher prints the bound address. Aperture starts routing after the application's readiness probe succeeds. For an existing HTTP service in its own site sandbox, use its reachable address in the same backend configuration. A remote backend requires certificate-verified TLS with a configured server name and CA. Restrict access to the backend to trusted gateway callers wherever an application honors proxy headers. The launcher's loopback listener is reachable by other processes in the gateway host's network namespace.

Save this as `target/apps.json` for the Express example.

```json
{
  "mode": "round_robin",
  "backends": [{
    "name": "express-1",
    "site": "store",
    "address": "127.0.0.1:19021",
    "application_host": "store.example.test",
    "health_path": "/healthz"
  }]
}
```

In another terminal, register the hostname and run the gateway with the same pool and registry.

```sh
export APERTURE_BALANCER_CONFIG="$PWD/target/apps.json"
export APERTURE_VHOST_DIR="$PWD/target/app-vhosts"
install -d -m 700 "$APERTURE_VHOST_DIR"
target/debug/aperture vhost:add store.example.test --site store
APERTURE_STREAM_PORT=18080 APERTURE_ADMIN_PORT=18081 target/debug/aperture
```

With this cleartext example running, the following request returns `node`. The six-site runner configures HTTPS automatically for its local certificates. Persistent HTTPS deployments can use the gateway's TLS configuration or per-host Certbot certificates. [TLS configuration](m0-streaming.md#enable-https-and-http3) · [Per-host certificates](virtual-hosts.md)

```sh
curl --noproxy '*' --resolve store.example.test:18080:127.0.0.1 http://store.example.test:18080/
```

`application_host` gives health probes a DNS name that the framework allows. Its health endpoint must return a successful status on a direct probe, including when the application redirects ordinary users to HTTPS. For client requests, Aperture forwards the actual registered authority, including any port, and derives scheme and peer address from the public connection. Client-supplied forwarding headers are removed. Register each public alias for the site and allow it in the application. The fixed origin address and the configured backend TLS verification name govern the upstream connection.

## Isolation and scope

Each launcher pins the release directory by descriptor, mounts it read-only, and runs the site as UID/GID 65534 with dropped capabilities and private user, PID, mount, network, IPC and UTS namespaces. It clears the host environment and provides private temporary storage of 32 MiB at `/tmp` and 8 MiB at `/dev/shm`. Per-process ceilings are 256 file descriptors, 32 MiB per regular file, zero core size and 32 GiB virtual address space for managed runtime reservations. The gateway bounds concurrent dispatches, request bodies and upstream lifetimes. [Gateway limits](load-balancing.md#configure-a-pool)

The native release profile covers stateless HTTP. Database and cache connectivity, persistent uploads, shared secrets and background workers require separately scoped services or an operator-provisioned site sandbox. WebSocket upgrades, long-lived streams, aggregate CPU/memory/PID enforcement and failover after losing a host remain outside this qualification. [Native isolation](native-isolation.md) · [Availability scope](high-availability-and-autoscaling.md)
