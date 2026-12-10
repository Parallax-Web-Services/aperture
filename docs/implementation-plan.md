# Implementation plan

The first release targets low-cost shared hosting on one trusted Linux server. Static sites and ordinary PHP/MySQL applications are the initial workloads. The milestone table also covers the longer-term distributed platform. [Product decision](decisions.md#accepted-direction)

## First shared-hosting milestone

The next shared work package with Parallax Control Panel (PCP) is a repeatable WordPress migration and restore. PCP owns the reviewed import, database provisioning and backup. Aperture must qualify its PHP sandbox for WordPress routing, private database access and persistent uploads. Start with a copy of an existing site, its database export and its uploads. Serve a second customer’s static site on the same host throughout the exercise. [PCP requirements and current blockers](integration-contracts.md#parallax-control-panel)

1. Import WordPress under its own HTTPS hostname with site-scoped MySQL credentials and persistent uploads. Check an existing permalink and image, sign in, then publish a new post with a new image.
2. Replace the WordPress worker. Check both posts and the uploaded bytes. Back up the site files, configuration and database together, keep the backup off the serving host, and restore into a clean site directory and database. Verify the same content over HTTPS and record the restore time. The other hostname must continue serving its own files throughout.

The existing CMS demo exercises WordPress behind Apache and removes its data volumes on teardown. The native PHP-FPM profile currently serves a Laravel front controller. Record which origin serves the migration fixture and qualify native WordPress request handling separately before claiming Apache replacement for that site. WordPress can use its own MySQL driver for this work. [CMS fixture](wordpress-magento.md) · [Native PHP profile](php-fpm.md#execution-and-limits)

To qualify the shared plan, also measure what one modest host can sustain. Record its CPU, RAM, disk and cost, the number of active sites, the workload, response times and errors. Exercise one tenant’s resource limits while requesting a neighboring site. Use those measurements to estimate hosting cost per active site. The single-host recovery path is restoration from backup. Automatic failover across machines belongs to the later HA profile. [Isolation criteria](native-isolation.md) · [HA qualification](high-availability-and-autoscaling.md)

## Existing demonstrations

The [M0 streaming spike](m0-streaming.md) records the first implemented work package and its evidence.

The [load-balancing demo](load-balancing.md) exercises single-host routing, real Nucleus membership over a Nebula relay, and revocation. The [static site worker](static-sites.md) and [Laravel PHP-FPM worker](php-fpm.md) each serve a read-only release and have differential fixtures against Ubuntu Apache 2.4.52. Stopping and replacing the PHP sandbox leaves a separately routed static site available. A [single-host rollout test](php-fpm.md#replace-one-of-two-php-workers) drains and replaces one of two same-site PHP workers under HTTPS traffic and checks application write counts. Production resource admission, configuration rollback and independent-host failover still need qualification.

The [HTTP application demo](http-applications.md) runs six framework sites on one Linux host. It compares their HTTPS responses with direct application requests and checks continued service on five hostnames during a Node.js worker outage and replacement.

The [WordPress and Magento demos](wordpress-magento.md) add database-backed PHP sites to the named HTTP origin profile. They exercise WordPress publishing and media, a Magento product and guest cart, and the effect of a store database outage on the neighboring publication.

The [mixed-trust deployment proposal](trusted-core-and-burst.md) defines a three-node HA target, admission for confidential burst workers and persistence tests for MySQL and site media. Its independent-host exercise is part of M3.

## Delivery principle

Build a working replacement in small vertical slices. Preserve the complete product direction while proving individual contracts. A milestone is complete when its observable behavior and failure cases pass, not when the corresponding class or diagram exists.

All site workloads in every slice remain sandboxed. Isolation is not a post-MVP retrofit. The initial compatibility surface can be narrow if its limits are explicit and unsupported active behavior cannot slip through.

## Milestones

| Milestone | Deliverable | Exit evidence |
| --- | --- | --- |
| M0: Foundations | Verified repository/toolchain, Laravel Rust feasibility spike, dependency decisions, identity and adapter types | Streaming request path demonstrated; proposed contracts mapped to actual integration code or explicit test doubles. |
| M1: One host | Static and Laravel PHP fixtures in separate native sandboxes, followed by the shared-hosting migration and restore | Supported behavior matches the reference server. The operator can restore one site and demonstrate resource isolation on the shared host. |
| M2: Compatibility breadth | Apache and Nginx profiles with application fixtures | Directive/context matrix, `.htaccess` update behavior and HTTP/FastCGI differential results published. |
| M3: Distributed routing | Two independent hosts, Nebula connectivity and Nucleus lifecycle adapter | Host/process/control-path failure scenarios demonstrate the stated availability boundary. |
| M3: Native state | Tenant-scoped bindings on independent hosts for in-memory state and durable transactions | Cache loss stays within the declared budget. The transactional profile retains acknowledged writes, rejects stale ownership, and recovers after total memory loss. |
| M4: Autoscaling | Per-site capacity controller, warmup, readiness and drain | Load-driven expansion/contraction with capacity caps and no premature routing. |
| M5: HMVC | Logical component API with local and remote adapters | Context, authorization, cancellation, recursion budgets and ambiguous-write behavior verified. |
| M6: Realtime authority | Native WebSocket runtime plus game-room, MMO zone or shard, and lot-auction fixtures | Drain/reconnect, ordered durable bids, deduplication, bounded simulation recovery, and fenced failover demonstrated. |
| M7: Runtime qualification | Laravel Rust/Go/PHP, WordPress, Magento and static release profiles | Application-specific smoke and failure suites pass against pinned versions and declared dependencies. |

Native WebSocket transport is designed during M0 and exercised during M1/M2; M6 adds domain authority and recovery semantics. Runtime adapter exploration can proceed alongside compatibility work. The table expresses release dependencies, not a requirement that one person work serially.

## First assignment: M0 and the M1 harness

### Objective

Establish the smallest executable Aperture project and a reproducible test environment for one static site and one Laravel PHP site. Do not switch live production traffic.

### Work

1. Inspect the repository and existing instructions. Pin the actual Laravel Rust revision, Rust toolchain and required libraries. Record dependency sources, licenses, governance, and distribution evidence under the [software provenance policy](software-provenance.md).
2. Demonstrate a raw streaming HTTP service and a separate administration endpoint. Confirm framework defaults cannot mutate proxied bodies or attach application session behavior.
3. Define stable site/instance identities, a runtime adapter interface and a minimal configuration diagnostic model. Keep the interfaces in-process until a cross-process boundary needs a protocol.
4. Choose a Linux sandbox backend and demonstrate enforced site identity, filesystem separation and resource limits. Record host feature requirements; reject unsupported hosts.
5. Construct static and PHP fixtures with immutable code, declared writable paths and isolated runtime processes. PHP-FPM is an acceptable compatibility backend; replacing Apache/Nginx does not require inventing a PHP interpreter.
6. Implement one declared compatibility profile with listener/site selection, document root, static files, front-controller mapping and PHP forwarding. Select Apache or Nginx first based on the reference fixture, while retaining separate adapter boundaries for both.
7. Compare responses against a pinned reference server. Include denial rules, missing files, encoded paths, query strings and runtime error handling.
8. Demonstrate atomic configuration activation and instance readiness/draining. An invalid revision must leave the previous valid revision serving.

### Required output

An executable project, reproducible fixture setup, a capability matrix, evidence for the supported profile, and a short record of unresolved decisions. Documentation must include actual commands only after the repository can execute them.

### First demo

Serve both fixture sites through Aperture. Reload a valid routing change. Attempt an invalid configuration. Attempt to read the other site's private file. Exhaust one site's configured memory or process budget. Replace a worker. Show the response and diagnostic behavior for each action.

Do not label this demonstration distributed HA; it establishes host-level serving, isolation and compatibility foundations.

## First-party live video

After the native sandbox and private HTTP delivery paths are available, qualify one isolated live channel from RTMP and RTMPS publishing to HLS playback over HTTPS. The [live video plan](live-video.md) defines the fixture, resource limits, and failure cases. This work can proceed independently of the game and bidding authority work after its prerequisites pass.

## Backlog for Parallax Station

Bundle a WSL-style Linux VM and an Aperture server with every Station installation. The server should be able to establish an outbound tunnel through Parallax ZZH. The acceptance target is a fresh Station install that starts its bundled server and serves a request through an authorized tunnel. Station packaging, VM lifecycle, and ZZH forwarding are future integration work.

## Work packages suitable for parallel agents

| Work package | Owns | Depends on |
| --- | --- | --- |
| Config frontends | Parsers, source spans, includes and dialect-specific execution policies | Shared config diagnostic/identity types. |
| Request engine | Streaming, HTTP protocol behavior, upstream adapters and reload/drain | Runtime endpoint contract. |
| Native isolation | Sandbox creation, privilege boundaries, limits and filesystem access | Site policy and host capability detection. |
| Runtime profiles | Static, PHP, native binaries and application state declarations | Sandbox and lifecycle contracts. |
| Nucleus/Nebula integration | Verified API adapters, membership, placement and peer identity | Actual repositories and stable shared contracts. |
| HMVC | Component registry, request context and dispatch budgets | Authorization and endpoint selection. |
| Realtime | WebSocket handling, room/lot identity, reconnect and authority fixtures | Lifecycle, durable state and fencing decision. |
| Conformance harness | Reference environments, differential cases and failure injection | Declared initial compatibility profile. |

Agree shared types before parallel implementations diverge. Assign files or crates explicitly, and integrate one observable slice at a time. This table does not prescribe a microservice per work package.

## Release gates

### Compatibility

Publish exact reference versions, active directives, contexts, modules and fixtures. Test outcome equivalence and source diagnostics. A successful parse is insufficient.

### Isolation

Demonstrate per-site resource and filesystem boundaries, secret scoping and controlled egress. A site that cannot obtain the required sandbox must not start in a weaker mode.

### Availability

For the single-host release, publish the backup’s recovery point and measured restore time. For a distributed availability claim, test loss of a worker, whole host, control connectivity and data dependency separately. Exercise ingress, ready capacity, and the native state binding together and publish recovery and latency results for that workload. [Native state](in-memory-database.md)

### Realtime

Demonstrate bounded message buffering, reconnect from a cursor or snapshot, ownership fencing and durable bid deduplication. Accepted bids survive the failure scenarios covered by the release's state-store policy.

## Decisions to resolve before their milestone

| Decision | Needed by |
| --- | --- |
| Laravel Rust revision and streaming integration | M0 |
| Linux isolation backend and supported kernel capabilities | M1 |
| Exact Apache/Nginx reference versions and regex strategy | M1/M2 |
| Verified Nucleus and Nebula APIs | M3 |
| Public ingress failover mechanism | M3 |
| Metrics windows, minimums, caps and scale-down policy | M4 |
| HMVC component protocol and SDK boundary | M5 |
| Durable authority store, fencing and recovery guarantees | M6 |

Keep remaining alternatives in [decisions.md](decisions.md). Use the [acceptance document](testing-and-acceptance.md) for detailed cases.
