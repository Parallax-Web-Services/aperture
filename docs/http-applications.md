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

## Hot reload tenant code

On Linux, one site watcher can manage two dedicated local worker slots. Saving the site's code starts a replacement in its own sandbox. The gateway checks the configured readiness endpoint and membership before admitting it. The watcher then drains the old slot. An in-flight response keeps reading from its original read-only release. A startup or readiness failure leaves the serving release available. Both slots may briefly accept traffic during a successful handoff.

For the Express fixture, build the binaries and prepare the Node release using the commands above. Set up an editable copy of the application and a private control directory. Run these commands from the repository root.

```sh
export APERTURE_BALANCER_CONFIG="$PWD/target/watch-pool.json"
export APERTURE_VHOST_DIR="$PWD/target/watch-vhosts"
export APERTURE_WORKER_CONTROL_DIR="$PWD/target/watch-control"
site_source="$PWD/target/watch-shop"
install -d -m 700 "$APERTURE_VHOST_DIR" "$APERTURE_WORKER_CONTROL_DIR" "$site_source"
cp -a target/runtime-sites/node/app/. "$site_source/"
```

Save this pool at `target/watch-pool.json`. Reserve two unused loopback ports for the site. The watcher checks each slot's configured site, address and current usage before starting a worker. The gateway rejects a routing reload that removes or reassigns either slot while the watcher owns it.

```json
{
  "mode": "round_robin",
  "backends": [
    {"name": "shop-a", "site": "shop", "address": "127.0.0.1:19031", "application_host": "shop.example.test", "health_path": "/healthz"},
    {"name": "shop-b", "site": "shop", "address": "127.0.0.1:19032", "application_host": "shop.example.test", "health_path": "/healthz"}
  ]
}
```

Start the gateway. After it prints its listener addresses, start the watcher under the same operator account in this shell.

```sh
target/debug/aperture vhost:add shop.example.test --site shop
APERTURE_STREAM_PORT=18080 APERTURE_ADMIN_PORT=18081 target/debug/aperture &
gateway_pid=$!
```

```sh
python3 tools/watch_site.py --site shop --workers shop-a shop-b --runtime http \
  --rootfs target/runtime-sites/node --source "$site_source" &
site_watcher=$!
```

Once the watcher reports the serving release, request the site. Change the response to `GET /` in `target/watch-shop/server.cjs`, save, and repeat the request. The watcher reports the new release and worker name. Inspect the retiring slot or restore the previous warm release with the commands below.

```sh
curl --noproxy '*' --resolve shop.example.test:18080:127.0.0.1 http://shop.example.test:18080/
target/debug/aperture worker status shop-a
kill -USR1 "$site_watcher"
```

The watcher keeps the previous sandbox warm until it needs the slot to stage the next edit. It waits for admitted requests to finish before reusing that slot. Rollback requires that warm release and suppresses the rejected edit until the source changes. If the serving process exits, the watcher tries to readmit its warm predecessor. Restarting the watcher starts from the source on disk. To keep a rollback across a restart, restore that version in the source directory. To stop this example, run `kill "$site_watcher"` followed by `kill "$gateway_pid"`. Gateway routing has its own reload and rollback signals. [Routing generations](load-balancing.md#hot-reload-and-rollback)

| Site runtime | Editable release and worker slots |
| --- | --- |
| Interpreted HTTP apps | Use `--runtime http --rootfs DIR`. The source supplies an executable `/app/start`, application code and its offline dependencies. Every replacement gets a fresh interpreter. |
| Compiled HTTP apps | Watch a published release containing the executable and `start`, or prepare a read-only runtime with the offline compiler and vendored dependencies. Its `/app/start` can build into private `/tmp` and exec the resulting server with listener fd 3. Set `--scratch-mib` (1–1024, default 32) and `--ready-timeout` (1–120 seconds, default 30) for the build. |
| PHP-FPM | Use `--runtime php` with a prepared PHP release and two configured `php_fpm_socket` paths in operator-owned private directories. Each replacement starts the native FPM sandbox. [PHP release layout](php-fpm.md) |
| Static | Use `--runtime static` with the public directory, two loopback addresses, and a health path that returns success from both releases, such as `/index.html`. [Static sites](static-sites.md) |

Use a trusted `--bin-dir` for the Aperture binaries and `--bwrap` for a nondefault Bubblewrap executable. Keep editable application code separate from the launchers and control files. The watcher stages up to 512 MiB and 65,536 entries per release with a depth limit of 64 and a 60-second scan deadline. It skips `.git` directories and rejects special files, hard-linked files, nested mounts and symlink targets that name a path outside the tree. Multi-file releases can be published by replacing the source directory within its parent. Keep mutable application data and database migrations under the site's persistence policy. This workflow replaces local processes on one gateway host. [Code-reload regression](../tests/site_hot_reload.py) · [Availability scope](high-availability-and-autoscaling.md)

## Isolation and scope

The HTTP launcher pins the release directory by descriptor, mounts it read-only, and runs the site as UID/GID 65534 with dropped capabilities and private user, PID, mount, network, IPC and UTS namespaces. It clears the host environment and provides private temporary storage of 32 MiB by default at `/tmp` and 8 MiB at `/dev/shm`. Per-process ceilings are 256 file descriptors, the configured scratch size per regular file, zero core size and 32 GiB virtual address space for managed runtime reservations. The gateway bounds concurrent dispatches, request bodies and upstream lifetimes. [Gateway limits](load-balancing.md#configure-a-pool)

The native release profile covers stateless HTTP. Database and cache connectivity, persistent uploads, shared secrets and background workers require separately scoped services or an operator-provisioned site sandbox. WebSocket upgrades, long-lived streams, aggregate CPU/memory/PID enforcement and failover after losing a host remain outside this qualification. [Native isolation](native-isolation.md) · [Availability scope](high-availability-and-autoscaling.md)
