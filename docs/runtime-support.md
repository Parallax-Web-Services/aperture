# Runtime support

[Documentation index](../README.md) · [Native isolation](native-isolation.md) · [Integration contracts](integration-contracts.md)

## Status and scope

**Accepted direction:** Aperture serves static sites, Laravel Rust, Laravel Go, Laravel PHP, WordPress and Magento applications. Every site has an operating-system isolation boundary, including static sites and compiled applications. High availability, scaling, HMVC composition, and persistent connections are native concerns. Docker and Kubernetes are not deployment prerequisites; optional packaging adapters may be added later.

Executable profiles cover static files, Laravel PHP through FastCGI, and independently deployed HTTP applications. The HTTP fixtures run ASP.NET Core, Django, Rails, Node.js, Go and Rust concurrently. The broader runtime manifests and supervision protocols below are proposals. [Static site worker](static-sites.md) · [Laravel PHP-FPM](php-fpm.md) · [Tested HTTP runtimes and deployment](http-applications.md)

## Separate server implementation from hosted runtime

Aperture itself is built in **Laravel Rust**, the official Rust framework. Laravel documents its Axum/Tokio foundation and release-binary deployment, with assets and other application directories alongside the binary. A compiled executable does not imply that all application files or external services are embedded. See [installation](https://laravel.com/rust/docs/installation) and [deployment](https://laravel.com/rust/docs/deployment).

Hosted applications do not need to adopt Laravel Rust. Aperture routes to their declared delivery contract. WordPress and Magento are application profiles over PHP, each with its own compatibility and dependency requirements.

## Target runtime matrix

| Target | Proposed delivery contract | State and dependencies to declare |
| --- | --- | --- |
| Static site | Site-isolated file service with configured indexes, MIME types, ranges, and cache behavior | Read-only artifact root; explicit writable paths if needed |
| Laravel Rust | Release executable exposing a local HTTP endpoint; optional native logical modules | Assets/views, secrets, database, queues, uploads, scheduler ownership |
| Laravel Go and other Go applications | Executable exposing HTTP or another explicitly supported upstream protocol | Target OS/architecture, linked libraries, assets, certificates, external services |
| Laravel PHP and other PHP applications | Explicit FastCGI worker pool or a separately qualified HTTP application server | PHP version/extensions, process settings, writable directories, sessions, jobs |
| ASP.NET Core, Django, Rails, Node.js, Go and Rust HTTP sites | Named HTTP backend, native socket activation or an already isolated application server | Runtime and application release, allowed hostnames, trusted proxy, readiness path and data services |
| WordPress | Named HTTP origin with Apache and PHP. The demo exercises permalinks, media uploads, REST and comments. | Per-site MySQL, uploads and theme. Broader plugin and scheduled workloads need qualification. |
| Magento Open Source | Named HTTP origin with Apache and PHP. The demo exercises product pages, catalog media, GraphQL and a guest cart. | Per-site MySQL and OpenSearch. Payments, administration, scheduled jobs and extensions need qualification. |

Laravel Go is documented as using Go's standard HTTP handler foundation; see its [installation documentation](https://laravel.com/go/docs/installation). PHP-FPM is a viable initial adapter. It supports separately configured worker pools; its FastCGI listener must remain private to authorized callers. See the [PHP-FPM manual](https://www.php.net/manual/en/install.fpm.php).

The runnable WordPress and Magento examples record their exact application versions, dependencies and tested flows. Additional editions, extensions and services need their own evidence. [WordPress and Magento demos](wordpress-magento.md) · [WordPress requirements](https://wordpress.org/about/requirements/) · [Adobe Commerce system requirements](https://experienceleague.adobe.com/en/docs/commerce-operations/installation-guide/system-requirements)

## Proposed workload manifest

A workload declaration should describe the following fields before it can become ready:

- **Identity:** site, tenant, workload, release digest, runtime profile, and compatibility profile.
- **Execution:** executable and structured arguments, working directory, environment, secret references, and target platform.
- **Isolation:** site identity, filesystem visibility, writable mounts, resource budgets, network permissions, and available devices.
- **Delivery:** private endpoint, protocol, health/readiness behavior, startup deadline, shutdown behavior, and connection limits.
- **State:** databases, caches, sessions, uploads, background jobs, singleton responsibilities, and dependencies needed to accept traffic.
- **Placement:** eligible nodes, minimum ready replicas, maximum capacity, and failure-domain requirements.

Use structured arguments rather than generating shell fragments from tenant input. Secret values must not appear in endpoint announcements or ordinary status responses. Final field names and serialization belong in [integration contracts](integration-contracts.md).

## Native execution and isolation

Nucleus coordinates workload identity, placement, and lifecycle through local agents. A host process supervisor can enforce restarts and resource controls; one authority must own each lifecycle transition to avoid competing restart loops. PARALLAX Nebula provides private connectivity for remote delivery. These are intended integration responsibilities, not claims about currently available APIs.

The gateway must not become a shared privileged filesystem reader for every tenant. Static delivery needs an isolated serving process or an equivalent demonstrably confined file-access mechanism. PHP workers and compiled applications receive only their own authorized files, secrets, endpoints, and resources. A process using a different UID is not, by itself, the complete isolation design.

See [native isolation](native-isolation.md) for the required boundary. Adapter qualification must include path traversal, symlink swaps, cross-site socket access, resource exhaustion, and attempted access to the host control interface.

## Readiness, scaling, and shared state

An open listening socket is insufficient evidence that a replica can serve its workload. Readiness must distinguish startup, migration/dependency failures, draining, and overload. Eligibility should reflect the dependencies required for the requested operation rather than declaring an entire site unhealthy for an unrelated optional feature.

Creating another process does not replicate its local data. Scaling requires an explicit session and upload strategy, compatible releases, and sufficient database/queue capacity. Migrations, cron jobs, and consumers need declared ownership or concurrency rules. Do not automatically run one scheduler per HTTP replica.

Scale-in stops new assignments, drains supported work, and applies a bounded shutdown policy. The route engine must never retry an uncertain write merely because a replacement worker exists. See [high availability](high-availability-and-autoscaling.md).

## HMVC and persistent connections

HMVC modules may be local or remote, but must carry explicit identity, deadlines, cancellation, and error contracts. Ordinary PHP or Go sites can participate through adapters without rewriting their whole applications. Native module support is an additional capability, not a prerequisite for basic hosting.

WebSockets and streaming responses require bounded queues, backpressure, disconnect handling, and workload-specific reconnection semantics. Game rooms and individual auction lots need explicit authority and ordering rules. A bid acknowledgement represents an application decision, not successful gateway delivery. See [HMVC and routing](hmvc-and-routing.md) and [realtime games and bidding](realtime-games-and-bidding.md).

## Qualification

Each runtime profile must pass fresh deployment, restart, isolation, streaming, dependency-loss, graceful-drain, and rollback scenarios. WordPress fixtures must exercise permalinks and uploads; Magento fixtures must exercise storefront, administration, media, scheduled work, and its declared services. Runtime certification must name the tested artifact and dependency versions. The [acceptance suite](testing-and-acceptance.md) defines the release evidence.
