# Serving a site from an account gateway

Run one `aperture origin /site.json` process per site. The process binds only to IPv4 loopback. The operator must restrict connections to the owning account gateway and root, isolate the filesystem and limit resources. The command has no authority to set up that sandbox itself.

The PCP service template places the executable, read-only configuration, selected site tree, runtime libraries and at most one PHP-FPM Unix socket in a separate root. PHP runs in its existing per-site pool. Keep deployment links and PHP code under operator control. The PHP pool sees the same absolute site paths. Mount the parent of a release link so a release switch remains visible.

## Static profile example

```json
{
  "mode": "infinity",
  "hosts": ["www.example.test"],
  "port": 19602,
  "root": "/srv/sites/example/current",
  "redirects": {"contact.php": "/contact/"},
  "rules": [{"params": {"page_id": "7"}, "target": "/visit/"}]
}
```

Select the worker using the account gateway's exact hostname and backend address. Set its health path to `/_pcp_aperture_ready` and supply the site's Host. A 204 checks the entry file and, where applicable, the socket's filesystem type. A real application request is still needed to verify PHP execution and upstream services.

| Mode | Behavior |
| --- | --- |
| `infinity` | Directory indexes, assets, extensionless media, optional uploads, sitemap, robots and ordered redirect rules |
| `panel` | PCP dashboard front controller, fixed public assets, OAuth discovery and optional private review |
| `php` | PHP or HTML index, existing scripts and files, front controller for missing routes |
| `front_controller` | Send all requests to the fixed PHP index |
| `wordpress` | PHP routing, protected configuration and upload paths, optional private preview headers and owner session checks |
| `redirect` | Permanent redirect to the operator's fixed destination |

PHP modes require `root` and `socket`. The WordPress profile also requires an `uploads` directory. An optional fixed `session_script` outside the public root must return 204 to authorize access. A 401 redirects to sign-in. Only login handlers and designated login assets bypass the check. Keep private review paths and policies in protected configuration. Never log capability URLs.

The worker consumes one gateway-supplied client address and discards forwarded headers before invoking PHP. TLS terminates upstream. Only the local dashboard profile uses HTTP application semantics. The site request limit comes from `APERTURE_MAX_BODY_BYTES`. FastCGI responses remain subject to the 8 MiB limit. Static files stream separately and support ranges and conditional requests.

Linux file lookup uses `openat2`. If unavailable under the service's syscall filter, the worker walks directory descriptors with symlink following disabled and verifies mount IDs with `statx`. An unavailable mount ID fails closed. These profiles implement explicit serving rules. They do not execute arbitrary Apache or nginx configuration.
