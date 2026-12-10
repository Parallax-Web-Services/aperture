# Testing and acceptance

[Documentation index](../README.md) · [Implementation plan](implementation-plan.md) · [Configuration compatibility](configuration-compatibility.md)

## Status and test philosophy

**Accepted direction:** Aperture must earn compatibility and availability claims through observable behavior. This document proposes the initial qualification suite; no result, benchmark, or production readiness is asserted.

Tests should challenge the contracts between components. Parser unit tests cannot establish that an existing website behaves correctly. Multiple healthy processes cannot establish that a service survives a host failure. A successful reconnect cannot establish that an auction accepted a bid once.

## Reference environments and evidence

Pin each Apache 2.4 or Nginx reference to an exact release, build options, modules, operating system, filesystem, runtime, and dependency set. Store configuration fixtures, artifact digests, requests, expected observations, and test results. Use isolated test sites and deterministic upstreams.

Run equivalent fixtures against the reference server and Aperture. Compare status, redirects, response headers, body, selected upstream, upstream request bytes, filesystem effects, and connection lifecycle. Normalize only explicitly nondeterministic fields, such as a generated request identifier. Do not normalize away differing cache, cookie, security, or routing behavior.

The [Apache section rules](https://httpd.apache.org/docs/2.4/sections.html), [rewrite documentation](https://httpd.apache.org/docs/2.4/mod/mod_rewrite.html), and [Nginx request processing guide](https://nginx.org/en/docs/http/request_processing.html) identify semantics to test. Executable fixtures against pinned references are the acceptance evidence.

## Configuration coverage

A report must enumerate every directive occurrence and relevant option in the fixture tree. Classify each as active, potentially reachable at request time, or inactive under the selected profile; then record parsed, implemented, verified, or unsupported status.

Report coverage against the **active and potentially reachable fixture behavior**, with the exact denominator. A percentage of a small imported configuration is not a percentage of the Apache or Nginx ecosystem. Directive names alone do not cover argument combinations, contexts, inheritance, or interactions.

Required configuration cases include:

- Unsupported active directives and options block activation with source locations. An unsupported directive behind a request condition that might become true also blocks activation.
- Inactive conditional branches remain preserved and do not trigger an unsupported-directive rejection. Activating such a branch requires validation.
- `<IfModule>` handles both identifier spellings, negation, nesting, and profile capability changes. It must not conceal unsupported active behavior by pretending required capabilities are absent.
- Failed main-configuration reloads leave the previous generation active; successful reloads do not expose partially applied policy.

Use the [Apache `<IfModule>` reference](https://httpd.apache.org/docs/2.4/mod/core.html#ifmodule) when constructing conditional fixtures.

## Differential behavior matrix

| Area | Required observations |
| --- | --- |
| Site selection | Listener, host/SNI, aliases, default host, and unknown-host behavior |
| Path handling | Encoded separators, traversal attempts, duplicate slashes, aliases, symlinks, directory indexes |
| Routing | Rule ordering, capture substitution, query strings, internal redirects, missing-file fallback |
| Access control | Denied files/directories, inherited restrictions, authentication failures, method restrictions |
| Proxy/FastCGI | Forwarded path and headers, script selection, authorization propagation, timeout/error behavior |
| Response delivery | HEAD, ranges, conditional requests, repeated headers, cookies, compression, error pages |
| TLS and upgrades | Certificate selection, supported protocols, WebSocket upgrades, configured rejection behavior |

Test the configured buffering and retry policy, including the distinctions documented by the [Nginx proxy module](https://nginx.org/en/docs/http/ngx_http_proxy_module.html). Claim only the supported option combinations actually exercised.

## `.htaccess` mutation and cache correctness

Exercise override-file creation, edits, deletion, atomic replacement, ancestor changes, deployment-directory swaps, and permission failures while requests continue. Include equal-size edits with unchanged timestamps and simulated missed filesystem notifications.

Verify override permissions, nesting, and filename selection against the reference. In particular, change an allow rule into a deny rule and confirm that a stale cache cannot continue exposing the resource. Introduce an invalid live override and verify the required failure behavior instead of silently reusing permissive cached rules. A main-config reload must not be needed for cases the reference observes dynamically. See the [.htaccess documentation](https://httpd.apache.org/docs/2.4/howto/htaccess.html).

## Streaming and isolation

Use slow clients, slow upstreams, large uploads, indefinite event streams, and clients that stop reading. Assert configured memory and queue bounds, upstream backpressure, cancellation propagation, and release of capacity after disconnect. Measure first-byte and subsequent-chunk delivery; a successful final body does not prove streaming.

For every runtime, including static and compiled sites, attempt to read another site's files and secrets, connect to its private sockets, reach unauthorized networks, spawn excessive processes, and exhaust CPU, memory, file descriptors, or storage. Test symlink and rename races. The affected site's failure must not grant access or consume unbounded host resources. Link evidence to [native isolation](native-isolation.md).

## Availability, scaling, and application correctness

Kill workers, gateways, and whole hosts separately. Partition Nebula connectivity, interrupt Nucleus updates, expire endpoint eligibility, and restore service. Verify that gateways can use persisted valid routing state while excluding endpoints known to be unusable. Record detection and recovery time against a declared budget.

The loopback routing suite uses a running gateway and disposable HTTP origins to exercise save, SIGHUP reload and SIGUSR1 rollback. It covers unready candidates, in-flight writes and responses, worker drain and capacity across generations, Nucleus revocation, and byte-progress deadlines for HTTP and WebSockets. Run `python3 tests/routing_reload.py -v` after `cargo build --locked`. [Regression cases](../tests/routing_reload.py) · [Operator workflow](load-balancing.md#hot-reload-and-rollback)

For tenant code, prepare the Node fixture with `python3 demo/apps/prepare.py node` and run `python3 tests/site_hot_reload.py -v`. The test holds a named-site response open during an edit, checks the original release bytes after drain, rolls back the warm worker, and introduces a broken program while a neighboring site continues serving. It also checks snapshot path and file-type boundaries. Build and runtime qualification for these two new suites is pending. [Tenant regression](../tests/site_hot_reload.py) · [Operator workflow](http-applications.md#hot-reload-tenant-code)

The [WordPress crash drill](wordpress-magento.md#crash-a-wordpress-replica-under-https-traffic) exercises an unplanned web-replica loss under HTTPS traffic. It records the seed, client errors, exclusion and readmission times, and reconciles acknowledged and ambiguous writes with MySQL. The next three-node exercise should apply the same observations while removing one trusted host and checking core quorum, writer fencing and key renewal. [Three-node acceptance boundary](trusted-core-and-burst.md#evidence-and-acceptance)

For Trustee, `python3 demo/trustee/run.py` kills a broker and then its Valkey backend. It checks authenticated reads against the public health response and reconciles shared reference data, resource inventory and a deletion after recreating the services on the original disk. [Storage drill and limits](confidential-computing-projects.md#trustee-storage-drill)

Exercise scale-out under sustained load and scale-in with active requests and WebSockets. Test hysteresis, capacity ceilings, dependency saturation, readiness before routing, bounded draining, and release rollback. Do not assert that existing connections move between machines.

For HMVC, test local/remote equivalence, scoped identity, parent deadline exhaustion, cancellation, cycles, fan-out limits, and partial failures. Confirm that retries share the original budget and cannot amplify indefinitely.

For each lot auction, inject failure before commit, after commit but before acknowledgement, and during authority reassignment. Retry the same command concurrently through different gateways. Assert one authoritative accepted outcome per idempotency key, durable result recovery, and rejection of stale authority. A reconnecting client must recover ordered events or an authoritative snapshot. Run corresponding ownership and reconnect tests for game rooms. See [realtime games and bidding](realtime-games-and-bidding.md).

Qualify each selected database engine and topology under its workload. Measure p95 and p99 latency, interruption, and observed data loss before, during, and after a named failure. Report successes and errors alongside latency so a degraded workload cannot appear healthy by dropping slow operations. [Database qualification](in-memory-database.md#first-qualification)

| Workload | End-to-end evidence |
| --- | --- |
| E-commerce | Checkout retries produce one accepted order and inventory transition. Document which browsing or cart operations remain available during dependency loss. |
| Auctions | Measure bid acknowledgement latency and recover a committed result when the acknowledgement is lost. |
| Multiplayer and MMOs | Measure tail tick delay and player rejoin time under load. Exercise a zone or shard handoff and verify recovered player state. |
| Live video | Measure publisher recovery, playback startup, rebuffering, and the live-edge gap across origin or worker loss. See [live video](live-video.md). |

## Release gate

Publish the tested profile and runtime versions, active unsupported inventory, failed scenarios, resource envelope, and recovery measurements. A blocking mismatch prevents a compatibility claim for that profile. Exceptions require an explicit decision and visible limitation, not a silent test exclusion. Keep implementation milestones in [implementation plan](implementation-plan.md) and architectural exceptions in [decisions](decisions.md).
