# References

Technical sources checked for this initial tranche on **2026-12-03**. These establish upstream behavior and available building blocks. They do not establish that Aperture is implemented or that any proposed integration already exists.

## Laravel and Rust

- [Laravel Rust installation](https://laravel.com/rust/docs/installation): framework status and Axum/Tokio foundation.
- [Introducing Laravel Rust](https://laravel.com/blog/introducing-laravel-for-rust): official introduction dated 2026-12-01. Vendor benchmark claims are not adopted as Aperture measurements.
- [Laravel Rust middleware](https://laravel.com/rust/docs/middleware): middleware behavior and Tower integration.
- [Laravel Rust requests](https://laravel.com/rust/docs/requests): request body extraction and input handling.
- [Laravel Go installation](https://laravel.com/go/docs/installation): Go framework and standard HTTP handler foundation.
- [Hyper server guide](https://hyper.rs/guides/1/server/hello-world/): low-level HTTP server building blocks.

Pin specific versions during implementation; documentation URLs using current versions are not dependency locks.

## Server compatibility

- [Apache 2.4 configuration sections](https://httpd.apache.org/docs/2.4/sections.html): scopes, conditional sections and merge behavior.
- [Nginx rewrite module](https://nginx.org/en/docs/http/ngx_http_rewrite_module.html): ordered rewrite execution, location reselection and rewrite limits.
- [Nginx WebSocket proxying](https://nginx.org/en/docs/http/websocket.html): upgrade handling and proxy behavior.
- [Apache WebSocket proxy module](https://httpd.apache.org/docs/2.4/mod/mod_proxy_wstunnel.html): WebSocket upgrade/proxy compatibility and relationship to mod_proxy_http.
- [PHP FastCGI Process Manager](https://www.php.net/manual/en/install.fpm.php): PHP worker management and per-pool configuration.

## Isolation and protocols

- [Linux cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html): process hierarchy and resource controls.
- [systemd execution environment](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html): identity, filesystem and service sandboxing controls.
- [RFC 6455: WebSocket](https://www.rfc-editor.org/rfc/rfc6455): connection, framing, control messages and close semantics. It does not define bid durability or application session recovery.

## Product context

Aperture's requirements and codename come from the project discussion on 2026-12-03. Nebula and Nucleus in this tranche refer to Parallax components. Their integration contracts are proposed and must be checked against their actual implementations.

FuelPHP-style HMVC is the requested composition model. This tranche does not promise FuelPHP API compatibility. The MariaDB/MySQL comparison is a migration analogy, not a requirement to fork either existing web server.
