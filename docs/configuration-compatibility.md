# Configuration compatibility

[Documentation index](../README.md) · [Architecture](architecture.md) · [Acceptance tests](testing-and-acceptance.md)

## Use your existing site configuration

Aperture reads an Apache or Nginx site file in place. The file stays the source of truth. For a local preview of **one static site**, run the command for your server.

### Nginx

```sh
aperture serve --config /etc/nginx/sites-enabled/shop.conf --port 9000
```

### Apache

```sh
aperture serve --config /etc/apache2/sites-enabled/shop.conf --port 9000
```

Use the path to your site's own file. Open the printed **Site** URL. Press **Ctrl+C** to stop. Restart after editing the file. Aperture reads it at startup and never rewrites it or generates a second configuration. Existing [JSON routing files](load-balancing.md) retain their separate live reload behavior.

The optional `--port 9000` lets you run alongside an existing server. Omit it to use the configured port. A site without an explicit port uses the [ordinary preview defaults](cli.md#change-ports). The preview always binds to **127.0.0.1**, even for wildcard listeners. One server acts as the default for this listener. Use the local URL regardless of the configured server name. The preview restricts HTTP Host values to loopback names and leaves DNS and the running server untouched.

## Static preview coverage

Both dialects require an absolute, literal public directory containing `index.html`. The [static worker](static-sites.md) reads that directory inside its read-only sandbox. Its file type, link and hidden-file restrictions still apply. Use a self-contained site file of at most 64 KiB in UTF-8. Settings inherited from other files are outside this preview.

| Server | Accepted configuration |
| --- | --- |
| Nginx | One `server` block, optionally wrapped in `http` with an optional empty `events` block. One `listen` with optional `default_server`, a literal `server_name`, `root`, `index index.html` and `autoindex off`. An optional `location /` can contain the root, index, autoindex and the exact static fallback `try_files $uri $uri/ =404`. |
| Apache | A main site or one `<VirtualHost>`, `Listen`, a literal `ServerName`, `DocumentRoot` and `DirectoryIndex index.html`. One `<Directory>` matching the document root can declare `Options None` or `Options -Indexes`, `AllowOverride None`, `Require all granted` and the directory index. |

The first unsupported directive stops startup with the file and line number. This includes external configuration files (`Include` or `include`), authentication, deny rules, rewrites, proxies, TLS options, PHP handlers and additional sites. The Apache preview also refuses a document root containing `.htaccess`. It cannot evaluate distributed rules in subdirectories or track changes to those rules. If your site relies on these features, keep it on the existing server. Removing rules to make a preview start can expose private files.

### Test the same site on both servers

After building the debug binaries, run the [configuration tests](../tests/config_cli.py) on Ubuntu 22.04 with Bubblewrap. The differential cases use Ubuntu Apache 2.4.52 and Nginx 1.18.0. Set `NGINX_REFERENCE` if the Nginx executable is outside `/usr/sbin`. Missing reference executables skip their respective comparisons.

```sh
python3 tests/config_cli.py
```

Each reference server loads the same unchanged site fragment as Aperture. The tests compare GET and HEAD status, successful response bytes, content type, content length and modification time for a small fixture. They also check port selection, source diagnostics and rejection of unsupported rules. Full Apache and Nginx equivalence remains a qualification goal.

## Define the reference environment

A compatibility claim must name its reference server version, compiled or loaded modules, operating system, filesystem assumptions, relevant environment, and supporting runtime versions. Preserve the original configuration tree and include relationships. Record any required migration changes explicitly.

Apache combines configuration sections according to their contexts and evaluation rules; Nginx selects servers and locations according to its own rules. These are separate execution semantics. A shared internal representation must retain the distinction. See the official [Apache section documentation](https://httpd.apache.org/docs/2.4/sections.html) and [Nginx request processing guide](https://nginx.org/en/docs/http/request_processing.html).

## Proposed compilation contract

1. **Read and parse.** Preserve directive order, arguments, source locations, include ancestry, and conditional structure. Read only configuration paths authorized for the site or server administrator.
2. **Resolve the compatibility profile.** Evaluate startup conditions against declared capabilities and environment. Keep request-dependent conditions in the executable policy.
3. **Validate reachable behavior.** Check directive context, argument forms, dependencies, unsupported options, and interactions. A directive behind a potentially true request condition remains reachable.
4. **Build an executable policy.** Preserve the dialect's routing phases, inheritance, defaults, and rewrite semantics. Retain source locations for diagnostics.
5. **Activate atomically.** Replace the active main-configuration generation only after complete validation. A failed reload leaves the previous generation serving and reports the rejection.

The native configuration format and management interface may express additional Aperture capabilities. Compatibility mode must not silently change legacy defaults to enable them.

## Conditional modules and unsupported directives

Apache's `<IfModule>` accepts a module identifier or source filename, supports negation, and ignores the enclosed directives when its condition is false. Its behavior is documented in the [Apache core reference](https://httpd.apache.org/docs/2.4/mod/core.html#ifmodule).

Aperture therefore needs a profile-specific capability registry. Equivalent identifiers such as `rewrite_module` and `mod_rewrite.c` must resolve consistently. Advertising a module means selecting an explicit compatibility implementation; it does not imply loading an Apache binary module into Rust.

**Active unsupported behavior blocks activation.** Diagnostics must identify the directive, option, file, line, enclosing context, and missing capability. Do not set every module condition to false to hide unsupported configuration. Do not set every condition to true either.

Preserve branches proven inactive by the selected profile. Unknown directives inside those branches must not become active or cause an unsupported-directive rejection merely because Aperture encountered their text. Structural parsing and error behavior must match the pinned reference. A later capability change requires reevaluation and validation before activation.

## Broader coverage plan

These fixture targets extend beyond the [static preview](#static-preview-coverage).

| Area | Apache profile | Nginx profile |
| --- | --- | --- |
| Site selection | Listeners, virtual hosts, host aliases, defaults | Listeners, server names, default servers |
| Files and restrictions | Document roots, directory/file contexts, access rules | Root/alias resolution, location selection, access rules |
| Routing | Redirects, rewrite conditions and rules, internal redirects | Rewrites, returns, `try_files`, internal redirects |
| Application delivery | Explicit handlers, supported FastCGI and HTTP proxy behavior | FastCGI and HTTP proxy directives |
| Response behavior | Headers, errors, indexes, MIME types, ranges | Headers, errors, indexes, MIME types, ranges |
| Transport | Existing TLS configuration and supported protocol options | Existing TLS configuration and supported protocol options |

Regex compatibility requires an explicit engine and behavior decision. Apache's rewrite engine uses PCRE; substituting an arbitrary Rust regex engine is not sufficient evidence of equivalent matching. Rewrite context and query-string behavior need their own fixtures. See [mod_rewrite](https://httpd.apache.org/docs/2.4/mod/mod_rewrite.html).

## Live `.htaccess` behavior

Apache applies distributed configuration according to directory scope and override permissions. It can observe changes without a main-server reload. `AccessFileName`, `AllowOverride`, and `AllowOverrideList` affect that behavior. See the official [.htaccess guide](https://httpd.apache.org/docs/2.4/howto/htaccess.html).

Aperture must preserve that contract for profiles claiming `.htaccess` compatibility. A startup-only conversion is insufficient. Cache invalidation must cover creation, deletion, replacement by rename, ancestor changes, permissions, and deployment-directory swaps. Filesystem notifications may accelerate detection; they cannot be the sole correctness mechanism without a proven recovery path for missed events.

Tests must include changes with unchanged file size or timestamps. Cache keys must identify site, relevant filesystem objects, override policy, capability profile, and applicable configuration generation. The exact consistency mechanism remains open.

An invalid live override must fail the affected request as the reference profile requires. Continuing with a previously permissive cached override could expose content. This differs from retaining a valid main configuration after a rejected administrative reload.

## Acceptance boundary

A site qualifies only when its active directives and exercised behaviors pass the differential suite in [testing and acceptance](testing-and-acceptance.md). Report parsed, implemented, verified, inactive, and unsupported constructs separately. Compatibility with configuration syntax does not promise binary module compatibility, every third-party extension, or every historical server release.

Identify unsupported behavior before traffic moves. Validate existing certificate paths, runtime handlers and isolation requirements together with [runtime support](runtime-support.md) and [native isolation](native-isolation.md). Pin initial profiles and record departures in [decisions](decisions.md).
