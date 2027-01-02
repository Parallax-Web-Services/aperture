# Aperture

**Apache → Aperture.**

Aperture is both **Parallax's distributed web server** and **one Laravel Rust application**. It aims to replace Apache and Nginx while preserving supported configurations and application behavior.

**Aperture’s first target is low-cost shared hosting.** A site owner should be able to bring a domain, move an existing WordPress, PHP or static site, and serve it over HTTPS. A hosting operator should be able to put several customers on one inexpensive server, limit what each site can consume, and restore one customer’s site from backup.

The first hosting milestone pairs Aperture with Parallax Control Panel (PCP), the cPanel replacement. The goal is for an operator to import a WordPress site through PCP and restore its database and uploads after the owner publishes an update. Aperture must keep a neighboring site online throughout. The current WordPress demo uses an Apache origin and disposable storage. [Panel integration and open requirements](docs/integration-contracts.md#parallax-control-panel) · [Shared-hosting milestone](docs/implementation-plan.md#first-shared-hosting-milestone) · [Current WordPress demo](docs/wordpress-magento.md)

## Run locally

In Zefram, `composer run dev` starts Aperture alongside Vite, the queue and logs. Run `./aperture serve` for just the web server. [Parallax CLI](docs/cli.md) includes `vendor/bin/aperture` for Composer projects.

For a standalone install on Linux x86-64 or ARM64, WSL 2 or macOS with Lima, run the installer once. Check the [platform requirements](docs/cli.md#platform-requirements) first.

```sh
curl -fsSL https://aperture.parallax.link/install | sh
```

Start in a trusted Laravel, WordPress or static site directory.

```sh
aperture serve
```

Open the printed **Site** URL and press **Ctrl+C** to stop. Run `aperture status` in another terminal to inspect the gateway. Use `aperture link` for [local HTTPS](docs/local-https.md), or `aperture serve --welcome` to skip detection. PHP apps run under your account and use the project's configured database.

Already have a static Nginx or Apache site? Run `aperture serve --config site.conf` to read that file in place. The [supported configuration](docs/configuration-compatibility.md) covers one local HTTP site. Unsupported directives stop startup.

[Installation and command guide](docs/cli.md) · [Enable HTTPS and HTTP/3](docs/m0-streaming.md#enable-https-and-http3) · [Run the integration tests](docs/m0-streaming.md#transport-verification)

## Current status

Aperture serves HTTP/1.1, HTTP/2 and HTTP/3 over QUIC. Its data listener streams requests to configured backends or runs a local upload fixture. Its separate loopback administration listener serves Laravel's health endpoint and an Apache-style server status page. [Transport evidence and limits](docs/m0-streaming.md)

### Static site hosting

The Laravel Rust gateway can serve a static site through an isolated Rust worker. Each worker opens files inside one read-only public directory. The Apache 2.4.52 comparison exercises GET and HEAD, directory indexes, single byte ranges, cache validators, and access denials. [Run a static site](docs/static-sites.md)

### Laravel PHP hosting

Aperture serves a Laravel PHP application through a private PHP-FPM socket. The runnable proof compares the same requests through Aperture and Apache, including form fields, binary bodies, and chunked uploads. Stop the PHP worker and its hostname returns 503 while a neighboring static site stays available. The live status page shows the worker leave and rejoin rotation. [Run the PHP-FPM proof](docs/php-fpm.md)

### WordPress and Magento demos

Run a WordPress publication and a Magento Open Source print shop side by side with `python3 demo/cms/run.py --serve 600`. Aperture serves both HTTPS hostnames and shows each origin on its status page. Read a published article with an uploaded photograph, leave a comment, or open a product and add it to a guest cart. Each site has its own database. [Setup and individual demo commands](docs/wordpress-magento.md)

### .NET, Django, Rails, Node.js, Go and Rust hosting

Aperture serves ASP.NET Core on Kestrel, Django on Gunicorn, Rails on Puma, Express on Node.js, Go with chi, and Rust with Axum. Each application runs in a separate Linux sandbox behind its own HTTPS hostname. The six-site demo compares binary POST responses against the applications directly, then stops Express and verifies that the other five sites still answer. [Run the demo or connect a site](docs/http-applications.md)

### Load balancing and live server status

Choose `round_robin` or `least_connections` in the backend pool configuration. Aperture automatically skips unhealthy, saturated, or unauthorized servers. The administration page at `/server-status` shows the backend serving each active request, recent replies, and per-server traffic. Plain text and JSON views are available.

The gateway can hot-reload its routing file and named-site idle deadlines while it serves traffic. A rejected update leaves the last good configuration active. Operators can inspect the active generation and roll back the previous change on the running gateway. [Hot reload and rollback](docs/load-balancing.md#hot-reload-and-rollback) · [Per-site deadlines](docs/gateway-limits.md#per-site-timeout-overrides)

A site can also reload its own application code. A local watcher stages each edit in a separate sandbox, waits for readiness, and drains the old worker. Operators can restore the previous warm release while the gateway keeps serving other sites. [Run the two-worker example](docs/http-applications.md#hot-reload-tenant-code)

The local demo pairs real Parallax identities and carries a Nucleus member heartbeat over a Nebula relay. Two isolated HTTP workers answer requests through Aperture. Revoke a member and the balancer removes it from rotation while its HTTP health probe still succeeds. [Run the demo and configure a pool](docs/load-balancing.md)


### Isolated site origins

On an existing PCP host, an account gateway can forward to a dedicated `aperture origin /site.json` process. It serves a static release or connects to the site's own PHP-FPM socket. The [origin profiles and isolation requirements](docs/site-origins.md) cover the dashboard, static publications, WordPress and PHP sites.

### Virtual hosts, ZhQL and MCP

Park a hostname and issue its certificate with `add vhost shop.example.test, with certbot`. When the site's workers are ready, `bind vhost shop.example.test to site shop` routes the next request and retains the certificate. The native commands and stdio MCP tools use the same persistent registry. Aperture serves HTTP-01 challenges and reloads renewed certificates by SNI. [Register a vhost and configure Certbot](docs/virtual-hosts.md)

### Native database connectivity

| Engine | Role in Aperture |
| --- | --- |
| Valkey | In-memory caching and coordination |
| YugabyteDB | Distributed SQL through the PostgreSQL-compatible YSQL interface |
| FoundationDB | Distributed ACID transactions over ordered keys |
| Aerospike | Hyperscale NoSQL record storage |

Applications can select a default or request a connection by name. FoundationDB requires the `foundationdb` Cargo feature and the native client library. [Configure named connections](docs/in-memory-database.md#configure-named-connections) · [Software provenance policy and engine decisions](docs/software-provenance.md)

In Parallax’s distributed private cloud, Nebula orchestrates placement across the fleet and Nucleus is the execution engine on each device. The proposed HA topology keeps essential services on three trusted nodes and uses eligible phones and laptops for bursts. [Trusted core and burst capacity](docs/trusted-core-and-burst.md)

Broader PHP application support, Apache and Nginx compatibility, multi-host availability, storage qualification, and first-party video remain on the [implementation plan](docs/implementation-plan.md).

## Target workloads

After the shared-hosting release, the following workloads have additional availability and latency goals. Multi-host failover and resilient in-memory storage have their own qualification plans. [High availability design](docs/high-availability-and-autoscaling.md) · [Database design](docs/in-memory-database.md)

| Workload | What Aperture is designed to support |
| --- | --- |
| E-commerce | Keep browsing and carts responsive during failures and recover accepted orders and inventory changes after checkout retries. |
| Live auctions | Acknowledge bids after commit, preserve ordering per lot, and recover accepted results after reconnect. |
| Multiplayer games and MMOs | Keep simulation latency low and recover authoritative room, zone, or shard state during failover. |
| Live video | Provide first-party RTMP and RTMPS ingest and serve HLS playback over HTTPS. |

## Platform requirements

| Requirement | Meaning |
| --- | --- |
| Existing configuration compatibility | Apache 2 and Nginx configurations are migration inputs; compatible behavior is measured against pinned reference versions. |
| Native sandbox isolation | Every site instance runs within an operating-system-enforced boundary, including static sites and compiled applications. |
| Effortless autoscaling | Owners declare capacity limits and availability policy; the platform handles placement, warmup, readiness and draining. |
| Broad application support | Laravel Rust, Laravel Go, Laravel PHP, WordPress, Magento, static sites and additional runtime adapters. |
| HMVC composition | Applications can invoke logical components locally or across authorized sandboxes and hosts. |
| Native WebSockets | Long-lived sessions, backpressure, draining and reconnect support are part of the request model. |
| Parallax integration | Nebula owns cluster placement and private connectivity. Nucleus manages membership and runs workloads on each device. |
| Small operational footprint | Ordinary processes and native isolation are the default. Docker and Kubernetes are not deployment prerequisites. |

## Planned architecture

```mermaid
flowchart TB
    Visitors["Visitors, players and bidders"] --> Entry["Redundant public ingress"]
    Policy["Positronic Control Plane"] -. "Site policy" .-> Nebula["Nebula orchestration"]
    subgraph A["Machine A"]
        RouterA["Aperture"] --> SiteA["Site sandbox: replica 1"]
        NA["Nucleus"] -. "Local lifecycle" .-> SiteA
    end
    subgraph B["Machine B"]
        RouterB["Aperture"] --> SiteB["Site sandbox: replica 2"]
        NB["Nucleus"] -. "Local lifecycle" .-> SiteB
    end
    Entry --> RouterA
    Panel["Parallax Control Panel"] -. "Local site operations" .-> RouterA
    Entry --> RouterB
    RouterA <-->|"Nebula private connectivity"| RouterB
    Nebula -. "Placement" .-> NA
    Nebula -. "Placement" .-> NB
    SiteA --> State["Tenant-scoped database connections"]
    SiteB --> State
```

The same Aperture application runs on each gateway host. It keeps administration and raw HTTP streaming on separate listeners. Nucleus creates and retires site sandboxes, and Aperture routes to eligible instances using local readiness observations and cached authorization. Site workloads execute in their own sandboxes and access the database through tenant-scoped bindings.

## Reading order

| Document | Purpose |
| --- | --- |
| [Architecture](docs/architecture.md) | Components, trust boundaries and request paths. |
| [Load balancing and server status](docs/load-balancing.md) | Selection modes, backend health, fabric membership, and a runnable two-worker demo. |
| [Configuration compatibility](docs/configuration-compatibility.md) | Apache/Nginx behavior, support profiles and migration evidence. |
| [Native isolation](docs/native-isolation.md) | Per-site sandbox enforcement and resource boundaries. |
| [Runtime support](docs/runtime-support.md) | Application adapters, state and background processes. |
| [HTTP application hosting](docs/http-applications.md) | Six tested frameworks, native worker setup, hostname routing and TLS forwarding. |
| [HMVC and routing](docs/hmvc-and-routing.md) | Component identity, dispatch, context and failure semantics. |
| [High availability and autoscaling](docs/high-availability-and-autoscaling.md) | Membership, health, placement, scaling and drains. |
| [Database connectivity and resilient state](docs/in-memory-database.md) | Named drivers, in-memory and durable state, and workload targets. |
| [Software provenance](docs/software-provenance.md) | Parallax review policy, engine selection evidence, and open verification work. |
| [Realtime games and bidding](docs/realtime-games-and-bidding.md) | WebSocket sessions, ownership, bid ordering and recovery. |
| [Live video](docs/live-video.md) | First-party ingest, packaging, and playback scope. |
| [Integration contracts](docs/integration-contracts.md) | Proposed boundaries with Nucleus, Nebula and runtime adapters. |
| [Implementation plan](docs/implementation-plan.md) | Ordered work packages and the first vertical slice. |
| [Testing and acceptance](docs/testing-and-acceptance.md) | Evidence required before compatibility or reliability claims. |
| [Decisions](docs/decisions.md) | Accepted direction, proposed defaults and open choices. |
| [References](docs/references.md) | Official technical sources and their limits. |
| [Engineering handoff](AGENTS.md) | Working rules for contributors and coding agents. |

## Site-hosting milestones

Static and Laravel PHP sites run side by side in separate worker sandboxes. A single gateway can drain and replace one of two PHP workers for the same HTTPS site. The rollout test checks every response and counts POST executions inside each sandbox. Aggregate resource admission, configuration rollback and independent-host failover still need qualification. [PHP worker replacement](docs/php-fpm.md#replace-one-of-two-php-workers)

## Compatibility promise

The goal is a compatible successor. Each release must publish the exact server versions, directives, modules and application fixtures it has demonstrated. Parsing a configuration is not proof of behavioral compatibility. Silent omission of active unsupported behavior is unacceptable.

No existing production service is authorized to be replaced by this documentation alone. Deployment targets and operating scope are established by the implementation task that uses these files.
