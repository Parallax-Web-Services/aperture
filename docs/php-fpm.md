# Serve Laravel PHP through Aperture

Aperture is the public web server. It sends each request for the PHP site to its own PHP-FPM sandbox over a private Unix socket. The proof also starts an independent Apache listener that calls the same Laravel front controller through `mod_proxy_fcgi`. Comparing these two paths keeps the application, release and PHP runtime identical. [Demo runner](../demo/php/run.py) · [Laravel fixture](../demo/php/laravel/bootstrap/app.php) · [Apache FastCGI module](https://httpd.apache.org/docs/2.4/mod/mod_proxy_fcgi.html)

## Preview a local project

In a configured Zefram project, use `./aperture serve`. For another trusted Laravel project with a working `/up` endpoint, run the [CLI](cli.md) from the project root.

```sh
aperture serve --laravel .
```

This preview runs PHP as your user. The isolated PHP-FPM deployment follows below.

## Run the proof

The reference host is x86-64 Linux under WSL2 with unprivileged user namespaces, Ubuntu Apache 2.4.52, PHP-FPM 8.5.8 at `/usr/sbin/php-fpm8.5`, Composer, Python 3, and the repository's Rust toolchain. The PHP launcher loads `ctype`, `dom`, `fileinfo`, `iconv`, `mbstring`, and `tokenizer` from the PHP 8.5 module directory. The fixture pins Laravel 13.44.1 and its Composer dependencies. [Composer lockfile](../demo/php/laravel/composer.lock) · [Laravel release](https://github.com/laravel/framework/releases/tag/v13.44.1)

Run as an ordinary user from the repository root. Use a Bubblewrap executable supporting `--size` for the PHP worker. This option was introduced in 0.7.0. [Bubblewrap release notes](https://github.com/containers/bubblewrap/releases/tag/v0.7.0)

```sh
cargo build --locked
composer install --working-dir=demo/php/laravel --no-dev --no-plugins --no-scripts --prefer-dist
python3 demo/php/run.py --serve 600
```

On the reference Ubuntu 22.04 host the system Bubblewrap is 0.6.1. To reproduce the tested setup there, unpack the Debian amd64 package locally and pass its path to the demo. The checksum is published by Debian. [Package and SHA-256](https://packages.debian.org/bookworm/amd64/bubblewrap/download)

```sh
mkdir -p target/php-demo-tools
curl -fsSL https://deb.debian.org/debian/pool/main/b/bubblewrap/bubblewrap_0.8.0-2+deb12u1_amd64.deb -o target/php-demo-tools/bubblewrap.deb
echo '3cc9134a3286ad01a323dcd924ba123eb634cefaeec82d774257e06308aeaadb  target/php-demo-tools/bubblewrap.deb' | sha256sum --check
dpkg-deb -x target/php-demo-tools/bubblewrap.deb target/php-demo-tools
python3 demo/php/run.py --bwrap target/php-demo-tools/usr/bin/bwrap --serve 600
```

The runner chooses free loopback ports. Open its **Laravel**, **Neighbor**, and **Status** URLs. For clients without wildcard localhost resolution, use `curl --resolve php.localhost:PORT:127.0.0.1` with the printed Laravel URL and port. Omitting `--serve` runs all checks and exits.

| Check | What the runner verifies |
| --- | --- |
| GET with repeated and escaped query fields | Both servers return the same Laravel JSON, decoded route label, original URI and query string, client address, and two separate cookies. |
| Form, binary and chunked POST | Both return 201. Laravel reports identical form values and exact body bytes, including a 72,000-byte body spanning FastCGI records. |
| Response handling | A missing route returns 404. The gateway counts completed GET and HEAD responses. An oversized chunked upload returns 413. |
| Stop and replace the PHP sandbox | The PHP row becomes down and excluded, and its hostname returns 503. A separate thread continues checking the static site's response. The replacement answers on the original hostname after a successful probe. |

The HTTPS transport check uses a temporary CA and the existing Python protocol test dependencies. It verifies the same Laravel route over HTTP/1.1, HTTP/2 and HTTP/3 over QUIC, including the scheme and peer address Laravel receives. Set `APERTURE_TEST_BWRAP` to the same executable if needed. [Protocol test setup](m0-streaming.md#transport-verification) · [PHP transport test](../tests/php_fpm_tls.py)

```sh
python3 tests/php_fpm_tls.py -v
```

## Replace one of two PHP workers

With the PHP fixture built, run the rollout test in the vhost operator environment. Set `APERTURE_TEST_BWRAP` to the same executable used by the PHP demo. [Operator environment](virtual-hosts.md#zhql-and-mcp)

```sh
/tmp/aperture-operator/bin/python tests/worker_drain.py -v
```

The test sends continuous GETs and uniquely identified POSTs to one HTTPS hostname. It holds a POST open on the retiring worker, drains that worker, then stops and replaces it on the same socket. It verifies that the survivor takes new requests, the in-flight POST completes, the certificate stays the same, and the replacement serves only after readmission. The disposable Laravel route records each POST execution in private sandbox storage. The test compares those application records with the requests sent over all three sandbox lifetimes and reports the observed counts. [Rollout test](../tests/worker_drain.py) · [Worker commands](load-balancing.md#drain-and-replace-a-worker)

## Configure a PHP origin

Create an operator-owned directory with mode 0700 for the socket. Start the launcher with a release containing `public/index.php`, `vendor/autoload.php`, `storage/`, and `bootstrap/cache/`. Keep its process running. On the reference host, append the same `--bwrap` option used above.

```sh
site_run_dir=$(mktemp -d)
aperture-php demo/php/laravel --socket "$site_run_dir/site.sock"
```

In the gateway's `APERTURE_BALANCER_CONFIG`, set `php_fpm_socket` to the full socket path. The following example assumes the operator created `/run/aperture/shop/` for this instance. Configure the corresponding site ID in the virtual host registry. [Configure a pool](load-balancing.md#configure-a-pool) · [Virtual hosts](virtual-hosts.md)

```json
{
  "mode": "round_robin",
  "max_in_flight_per_backend": 2,
  "backends": [
    {"name": "shop-php-1", "site": "shop", "php_fpm_socket": "/run/aperture/shop/site.sock", "health_path": "/healthz"}
  ]
}
```

The launcher creates the socket with mode 0600 and hands its listening descriptor to FPM. On orderly shutdown it removes the socket it created. After an uncatchable launcher failure, an operator may need to remove a confirmed stale socket before reusing that path. Run the gateway and launcher under the same operator account for this profile. [FPM socket inheritance in PHP 8.5.8](https://github.com/php/php-src/blob/php-8.5.8/sapi/fpm/fpm/fpm_sockets.c)

## Execution and limits

Every request executes `/app/public/index.php`. Aperture supplies the public host, original request target, scheme, protocol and transport peer as CGI parameters. It passes known-length request bodies in FastCGI records and buffers unknown-length bodies up to 1 MiB to supply PHP's required length. The adapter preserves repeated `Set-Cookie` fields and makes one attempt per request. CGI parameters and response headers each have a 32 KiB ceiling, with a maximum response of 8 MiB. The exchange has three seconds to receive response headers and a 15-second overall deadline. A PHP readiness probe must return a complete 2xx response with at most 8 KiB of body. [FastCGI specification](https://fastcgi-archives.github.io/FastCGI_Specification.html)

Each launcher creates separate Linux mount, user, PID, network, IPC, and UTS namespaces. FPM runs as UID and GID 65534 inside its namespace with capabilities dropped. The release is pinned by descriptor and mounted read-only. Private tmpfs mounts provide 8 MiB each for `/tmp` and Laravel storage, and 2 MiB for the bootstrap cache. FPM starts two workers and enforces a 64 MiB PHP memory limit and an eight-second request termination timeout. Each process has ceilings of 96 descriptors, 384 MiB of virtual address space, and 8 MiB per file. [Launcher](../src/bin/aperture-php/main.rs) · [FPM pool configuration](../src/bin/aperture-php/fpm.conf)

This evidence covers a trusted fixture on one host. Writable storage lasts for the life of the sandbox. Persistent application data, shared sessions, application secrets, database access from PHP, arbitrary Apache rewrites, aggregate cgroup admission, and independent-host failover need separate qualification. [Runtime support](runtime-support.md) · [Implementation plan](implementation-plan.md)
