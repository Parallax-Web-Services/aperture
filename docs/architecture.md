# Architecture

Status: initial design proposal, 2026-12-03. Product requirements are recorded in [the decision register](decisions.md).

## Purpose

Aperture makes a site, its healthy instances and its execution boundaries native concepts in the web server. It serves existing applications through compatibility adapters and offers optional component dispatch for applications that adopt HMVC composition.

The same identity and policy model covers HTTP requests, WebSocket sessions and component calls. Their execution semantics remain different: a short read, a durable bid and a live game connection cannot share a generic retry policy.

## Responsibilities

| Component | Owns | Boundary |
| --- | --- | --- |
| Aperture | HTTP/TLS serving, configuration behavior, endpoint selection, streaming, protocol adapters, HMVC dispatch and connection lifecycle | Does not execute arbitrary tenant code in the shared process. |
| Aperture database connectivity | Named connections to Valkey, YugabyteDB, FoundationDB, and Aerospike. Planned tenant-scoped bindings specify replication, recovery, and the commit boundary for each workload. | Each store has its own failure and resource boundary. Business logic runs with the application authority. |
| Nucleus | Per-device execution, node identity, enrollment, inventory and local sandbox lifecycle | Reports local state and enforces the assigned workload boundary. |
| Nebula | Cluster orchestration, placement, desired replica counts and private connectivity | Selects eligible capacity within the site owner's policy. |
| Parallax Control Panel (PCP) | Hosting accounts, site inventory, migration, database provisioning, backups and operator workflows | Its host agent invokes bounded local operations. Aperture serves requests independently of the panel. [Single-host integration](integration-contracts.md#parallax-control-panel) |
| Positronic Control Plane | Site-facing policy and management workflows | Is outside the request critical path. |
| Site sandbox | Application processes, private filesystem view, secrets and resource budget | Exposes only declared endpoints and writable paths. |
| Application authority | Business validation, state transitions, durable acceptance and domain event ordering | Receives authenticated context, not a guarantee that every retried request is new. |

The load balancer uses Nucleus's resource map for membership and a separate HTTP probe for each configured service. The local integration demo uses the Parallax Nebula relay for Nucleus heartbeats. Automatic site placement and workload lifecycle integration remain planned. [Working demo](load-balancing.md) · [Integration contracts](integration-contracts.md)

## Logical architecture

```mermaid
flowchart TB
    Apache["Apache configuration"] --> ApacheMode["Apache semantics"]
    Nginx["Nginx configuration"] --> NginxMode["Nginx semantics"]
    ApacheMode --> Engine["Aperture streaming engine"]
    NginxMode --> Engine
    Nebula["Nebula placement"] -.-> Nucleus["Nucleus on each device"]
    Nucleus -. "Membership and instance state" .-> Engine
    Engine --> Static["Static site sandbox"]
    Engine --> App["Application sandbox"]
    App --> Data["Tenant-scoped database binding"]
    Engine --> Components["Authorized component dispatch"]
    Components --> Local["Local sandbox endpoint"]
    Components --> Remote["Remote endpoint over Nebula"]
```

Configuration adapters produce typed execution policies that retain source dialect, ordering and provenance. Shared infrastructure may be reused, but Apache's request phases and Nginx's selection and rewrite rules must not be flattened into a lossy routing table. See [configuration compatibility](configuration-compatibility.md).

## Process layout

The proposed first host implementation has an unprivileged Aperture gateway, Nucleus node-side management, a narrowly scoped sandbox launcher and isolated site processes. These may be packaged together, but privilege and failure boundaries remain explicit.

The gateway should hold only the access needed for listeners, routing and authorized private endpoints. The launcher accepts typed operations for a known site policy; it is not a general remote shell. The host service manager may supervise these ordinary processes.

Static file access occurs through a sandboxed responder or an equivalently constrained file-service boundary. The shared gateway must not receive unrestricted traversal rights over every tenant's directories. Compiled Rust applications have the same tenant boundary as PHP or Go applications.

## Framework boundary

Laravel Rust is a beta framework built on Axum and Tokio. The [M0 streaming spike](m0-streaming.md) uses Laravel Rust to serve its health endpoint on a separate loopback listener. [Cargo.toml](../Cargo.toml) allows compatible framework updates. [Cargo.lock](../Cargo.lock) records the tested release. The raw listener uses a standalone Axum router. Hyper handles HTTP/1.1 and HTTP/2 on TCP, and Quinn and Hyperium h3 dispatch HTTP/3 on UDP to the same routers. [Official installation](https://laravel.com/rust/docs/installation) and [middleware documentation](https://laravel.com/rust/docs/middleware).

Ordinary framework handlers may read bodies and apply application input transformations. Transparent proxy traffic must preserve the required request bytes and protocol behavior without accidentally inheriting form processing, sessions, cookies or CSRF behavior. [Official request documentation](https://laravel.com/rust/docs/requests).

No performance advantage is claimed by these documents. Measure representative static, PHP, streaming, HMVC and WebSocket workloads after correctness is demonstrated.

## Request lifecycle

1. Accept a connection, negotiate the configured protocol and resolve the site using the supported listener, SNI and Host rules.
2. Capture the active configuration revision and the authenticated routing context.
3. Evaluate the selected compatibility dialect's access, mapping and rewrite behavior.
4. Resolve the target to a static responder, application endpoint or declared component operation.
5. Filter endpoints by tenant/site authorization, deployment version, trust validity, readiness, capacity and ownership constraints.
6. Dispatch with a bounded time and resource budget. Stream bodies and responses with backpressure.
7. Record the result with site, instance, route revision and request identifiers. Retain no sensitive payloads by default.

WebSocket upgrades enter a connection lifecycle after authentication and admission. HMVC calls create child contexts within the parent budget. Neither is implemented as an unbounded recursive HTTP request to the public hostname.

## Configuration lifecycle

Parse, validate, compile, prepare and atomically activate a configuration revision. Preserve the previous valid revision when a new one is invalid. New requests select the new revision; existing work completes under a defined drain policy. Certificates and routing changes need coordinated activation without exposing half-applied state.

Dynamic `.htaccess` behavior requires its own invalidation and request-time semantics; it cannot be converted once and forgotten. A compatibility change that conflicts with the mandatory sandbox boundary must produce a diagnostic before activation.

## Failure model

Host failure, process failure, stale membership, network partition, exhausted capacity and failed durable state are different events. Test them separately.

Nucleus supplies approved workload endpoints. Aperture combines those with current health observations. Existing routes can survive a management outage only within their explicit trust and validity policy. Write authorities stop accepting work when they lose valid ownership or the required durable-state guarantees.

Machine-level availability requires independent hosts and an ingress path able to reach a survivor. Evaluate each workload across ingress, ready compute, required state, and external dependencies. The proposed three-node trusted core reserves enough baseline capacity to lose one node and all burst workers. Each database binding needs an engine-specific replication, recovery, and placement policy. After losing a WebSocket connection, the client reconnects and recovers application state. [Mixed-trust deployment](trusted-core-and-burst.md) · [Database connectivity and resilient state](in-memory-database.md)

## Initial scope

Implement the Linux host path and declared application profiles first. Keep cross-platform isolation and additional transports as versioned adapter work. Use the [implementation plan](implementation-plan.md) for sequencing and the [acceptance suite](testing-and-acceptance.md) for release evidence.
