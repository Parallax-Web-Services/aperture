# Serve a static site

Aperture's gateway accepts the public request and selects a healthy backend. The `aperture-static` Rust worker serves the files for one immutable release inside a Linux sandbox. The gateway needs the worker's address and health path. It never opens the site's files.

## Run locally

Use Linux with working unprivileged user namespaces, Bubblewrap with `--ro-bind-fd`, and kernel support for `openat2`. The qualified host used WSL2, Ubuntu 22.04, Linux 6.18.33.2, glibc's `ldd`, and Bubblewrap 0.6.1. The worker reports its listener only after checking its read-only mount and kernel file-resolution controls.

With the [CLI installed](cli.md), run one command from your project. Point it at the public directory containing `index.html`.

```sh
aperture serve public
```

Open the printed Site URL. Aperture starts the sandbox and gateway together. Press Ctrl+C to stop both.

## Configure a separate worker

To manage the worker and gateway independently, start the worker first.

```sh
aperture-static public --port 9011
```

Save the following as `pool.json`. The probe fetches the release's real index. For an asset-only origin, select a published asset as the health path.

```json
{
  "mode": "round_robin",
  "backends": [
    {"name": "static-a", "address": "127.0.0.1:9011", "health_path": "/index.html"}
  ]
}
```

Start the gateway in another terminal. Once the probe succeeds, open the data URL on port 18080. The administration page on port 18081 identifies the worker that returned the response. [Load balancing](load-balancing.md) · [Enable HTTPS and HTTP/3](m0-streaming.md#enable-https-and-http3)

```sh
aperture serve --config pool.json --port 18080 --admin-port 18081
```

```sh
curl --noproxy '*' -i http://127.0.0.1:18080/
aperture status --admin-port 18081
```

The example uses the default pool for one site. To serve multiple sites on the same listener, give each backend a `site` and register its hostname. Requests for that hostname can then select only workers assigned to the site. The integration test routes two hostnames to different document roots and checks that a page published by one site returns 404 on the other. [Configure a managed virtual host](virtual-hosts.md#route-to-a-site)

Start a worker for each release or instance and grant it only that release's public directory. Treat a published tree as immutable on the host. Replacing the directory at its original path leaves a running worker serving the admitted directory. A newly started worker sees the replacement.

## Serving profile

| Request or condition | Behavior |
| --- | --- |
| GET or HEAD of a public file | Streams the file or returns its headers, including length, type, and last modification time. |
| Directory with a trailing slash | Serves `index.html`. A directory without an index returns 403. |
| Directory without a trailing slash | Returns 301 with an origin-relative Location retaining the query. The browser stays on the gateway's public origin. |
| Single byte range | Supports closed, open-ended, and suffix ranges. A satisfiable range of a nonempty file returns 206. An unsatisfiable range returns 416. An empty file returns 200. |
| Conditional request | Supports modification dates, wildcard entity-tag conditions, and date-based If-Range. This profile emits Last-Modified and omits ETag. |
| Missing file or encoded slash | Returns 404. |
| Hidden path, symlink, multiply linked file, special file, or unpublished file type | Denies access. The kernel also prevents crossing a nested mount during file resolution. |
| Other methods | Returns 405 and advertises GET and HEAD. |

Publish HTML, CSS, JavaScript, plain text, JSON, PNG, JPEG, SVG, GIF, WebP, ICO, WOFF2, or MP4. UTF-8 path segments are percent-decoded once. Query strings stay outside filesystem lookup. Server-side scripts, directory listings, and per-directory overrides are disabled. The worker accepts its native directory-and-port arguments. Apache configuration import, multipart range responses, custom error pages, and PHP execution fall outside this worker's profile.

## Verification

The differential fixture starts a separate loopback Apache process with the same public files and an explicit reference configuration. It compares status, successful response bytes, content type, length, last modification time, and byte-range headers. Redirect checks compare destination path and query. Error checks compare status. Apache's generated error HTML and absolute redirect authority differ from this profile. [Fixture and reference configuration](../tests/static_site.py) · [Apache directory behavior](https://httpd.apache.org/docs/2.4/mod/mod_dir.html)

Activate the [Python transport test environment](m0-streaming.md#transport-verification) to include the HTTP/2 and HTTP/3 range comparison. The HTTP/1.1 and sandbox checks use the Python standard library.

```sh
cargo build --locked
python3 tests/static_site.py -v
```

The reference build was `apache2-bin 2.4.52-1ubuntu4.28` with the event MPM, authz_core, MIME, dir, and autoindex modules. Its fixture selects `Options None`, `AllowOverride None`, `DirectoryIndex index.html`, `FileETag None`, and `MaxRanges 1`. The test also checks published-file exclusions, identifies the responding worker in server status, and starts two instances across a release directory replacement. [Apache core directives](https://httpd.apache.org/docs/2.4/mod/core.html) · [Apache 2.4.52 conditional request implementation](https://github.com/apache/httpd/blob/2.4.52/modules/http/http_protocol.c)

## Isolation and operating limits

The launcher pins the release and its own executable by descriptor. Bubblewrap creates private mount, user, PID, IPC, UTS, and network namespaces, drops capabilities, clears the environment, and supplies a pre-bound loopback listener. The worker runs as UID and GID 65534 inside its namespace. Its filesystem mounts are read-only. Each file lookup uses `openat2` beneath an open directory with symlinks and mount crossings forbidden. Metadata checks and streaming use the opened descriptor. [Bubblewrap](https://github.com/containers/bubblewrap) · [Linux openat2](https://man7.org/linux/man-pages/man2/openat2.2.html)

Each worker accepts up to 16 active HTTP/1.1 connections. It caps header reads at three seconds, connection lifetime at 15 seconds, descriptors at 128, and virtual address space at 512 MiB. Stricter inherited soft resource limits carry through. This package runs fixed platform code on a single host. Aggregate cgroup budgets, hostile application-code admission, and orchestrated replacement remain on the [implementation plan](implementation-plan.md). The direct Rust dependencies for directory access, percent decoding, HTTP dates, and streaming already had pinned versions in the [Cargo lockfile](../Cargo.lock).


## Precompressed asset variants

Source implementation; not built or integration-tested in this round.

Publish a regular immutable source file and optional precompressed siblings: `.br` (Brotli), `.zst` (Zstandard), and `.gz` (gzip). For example, `app.js`, `app.js.br`, `app.js.zst`, and `app.js.gz`. Compression is performed at release-build time, not by the file worker. The worker trusts the immutable build artifact to encode the original asset; it does not decompress and compare it on every request.

The worker negotiates the client's Accept-Encoding weights, honors explicit exclusions and the identity fallback, and prefers br, zstd, then gzip at equal weights. An absent or empty Accept-Encoding selects identity. No acceptable representation returns 406. Variants must be nonempty regular singly linked files at least as recent as their source. They are opened with the same descriptor-relative kernel restrictions; a symlink, nested mount, or otherwise invalid variant is never served. A direct request for a compressed sibling is not a published MIME type.

The response retains the source media type, sets Content-Encoding for the selected encoded representation, and uses that representation's length and byte offsets for Range, HEAD and GET. Available variants add Vary: Accept-Encoding and representation-specific weak ETags; If-None-Match supports weak comparisons. If-Range continues to use the existing date-based profile (weak tags cannot satisfy If-Range). Last-Modified reflects the selected representation and its source. Ordinary files without variants retain the existing no-ETag profile. Encoded range responses contain encoded bytes; clients wanting uncompressed ranges should request identity. No decompression, runtime Brotli/Zstandard encoding, dynamic compression, or multipart ranges are introduced by this slice.
