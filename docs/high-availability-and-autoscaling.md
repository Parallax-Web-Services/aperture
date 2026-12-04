# High availability and autoscaling

Status: accepted product direction; algorithms, defaults, and integration contracts below are proposed.

Date: 2026-12-03

## Goal and ownership

A site keeps a stable identity while its healthy instances change. Aperture uses that identity for public requests, HMVC dispatch, and live sessions. The website owner declares availability and resource policy. Nebula reserves and places capacity within that authorization.

Aperture selects eligible destinations, measures readiness, protects request budgets, and reports demand. Nebula owns fleet placement, replica counts and private connectivity. Nucleus supplies membership, observed capacity and local sandbox lifecycle. Positronic supplies management policy. The mixed-trust proposal separates three trusted voters from temporary burst devices. [Deployment and failure domains](trusted-core-and-burst.md) · [Integration status](integration-contracts.md)

The initial implementation should be ordinary supervised processes with native site isolation. A separate container orchestrator, sidecar mesh, or request-time AI decision is not required.

## Routing availability

Each Aperture instance maintains a locally usable, versioned routing snapshot. Candidate endpoints come from authenticated control-plane updates; current readiness and connection outcomes come from local observations. Discovery establishes who may serve a site. It does not prove that an instance can currently serve it.

Configuration updates validate before atomic activation. Rejected updates leave the previous valid generation active. Routers must reject unauthorized, replayed, expired, or incorrectly scoped updates and report which generation they are serving.

During a management outage, valid existing grants and snapshots can continue serving. This is bounded by explicit trust and expiry policy. Revoked or expired identities cannot receive unlimited access through a cached snapshot. The first implementation must define refresh intervals, maximum stale authorization, and partition behavior before claiming offline continuity. No stale snapshot authorizes new spending or expansion beyond existing grants.

```mermaid
flowchart TB
    Clients["Clients"] --> Entry["Redundant public ingress"]
    Entry --> A["Aperture on machine A"]
    Entry --> B["Aperture on machine B"]
    A --> SA["Site replica A"]
    B --> SB["Site replica B"]
    A <-->|"Nebula"| B
    N["Nucleus"] -. "Versioned membership and endpoints" .-> A
    N -. "Versioned membership and endpoints" .-> B
```

An HA profile requires ready capacity across independent machine failure domains. Select and test redundant public ingress explicitly. Readiness depends on the requested operation and its required state. For example, an e-commerce catalog can stay available while checkout waits for authoritative inventory or settlement. Include each database binding, external store, durable file, DNS service, and external provider that the workload depends on in its failure model. [Database connectivity and resilient state](in-memory-database.md)

## Site policy

These are conceptual fields, not a committed configuration schema.

| Policy | Meaning |
| --- | --- |
| Minimum ready instances | Capacity retained during scaling, deployment, and routine maintenance. |
| Required failure domains | Machine or location diversity required for an HA status. |
| Maximum instances and resources | Hard site limits, including memory, CPU, connections, and authorized infrastructure cost. |
| Allowed placement | Explicitly enrolled machines, regions, runtime capabilities, and data-location constraints. |
| Demand target | Sustainable queue, latency, utilization, or connection load for the workload. |
| Warm capacity | Ready spare capacity used to absorb bursts while additional instances start. |
| Startup and drain budgets | Bounded time for readiness, outstanding requests, sessions, and cleanup. |
| Recovery and latency targets | Allowed interruption and state loss under named failures, plus tail latency at the declared load. |
| State and ownership profile | Stateless replica, scheduled worker, queue consumer, game room, or lot auction. |

If minimum availability cannot be satisfied, expose a degraded state with its cause. Do not silently report HA because the desired replica count was recorded.

## Scaling loop

```mermaid
flowchart TB
    Serve["Ready instances serve traffic"] --> Observe["Measure per-site demand"]
    Observe --> Evaluate{"Nebula evaluates policy"}
    Evaluate -->|"Scale up"| Place["Reserve authorized capacity"]
    Place --> Start["Nucleus starts local replica"]
    Start --> Check{"Ready and eligible?"}
    Check -->|"Yes"| Publish["Publish endpoint"]
    Publish --> Serve
    Check -->|"No"| Recover["Bounded recovery"]
    Recover --> Place
    Evaluate -->|"Scale down"| Withdraw["Stop new assignments"]
    Withdraw --> Drain["Drain work and sessions"]
    Drain --> Release["Stop and release capacity"]
    Release --> Observe
    Evaluate -->|"Hold"| Serve
```

Use per-site queue depth, latency, resource pressure, active connections, and outgoing message backlog. For games, include room capacity and simulation timing. Connection count alone is insufficient: many idle sockets and a few overloaded rooms have different capacity needs.

Prefer eligible spare capacity on already authorized machines. Additional provisioning is permitted only under an explicit provider and budget policy. Enforce reservations and limits before launching; concurrent scaling decisions must not allocate the same capacity twice.

Apply hysteresis, bounded scale steps, cooldowns, and startup awareness to prevent oscillation. A warming instance consumes resources but is not serving capacity. Repeated startup failures enter bounded recovery with a visible reason; they must not create an endless provisioning loop.

When capacity is exhausted, preserve bounded queues and fair per-site admission. Apply controlled overload responses or application-specific backpressure. Autoscaling cannot promise capacity that the fleet or the authorized budget does not contain.

## Draining, retries, and stateful ownership

Withdraw an instance from new assignments before draining it. Allow active requests and sessions to finish within policy. Long-lived WebSockets require explicit session handoff or reconnect behavior; they cannot be treated as short HTTP requests or silently terminated on every scale-down.

Retry only operations with a declared safe replay contract, replayable input, and remaining deadline. A timed-out write may already have succeeded. Partially streamed responses and established WebSocket connections cannot transparently move to a different worker. See [realtime behavior](realtime-games-and-bidding.md).

Game rooms and individual lot auctions use explicit ownership. Scale new rooms or lots onto added capacity; transferring an active owner requires state recovery and fencing. Any ownership token must be enforced by the authoritative mutation destination so an isolated old owner cannot continue making accepted writes. A database transaction or consensus-backed ownership service may provide that boundary; the mechanism remains an implementation decision.

Scheduled jobs, queue consumers, and database migrations have distinct concurrency rules. Increasing web replicas must not accidentally multiply singleton work. The [runtime profile](runtime-support.md) declares these roles and their durable dependencies.

## Acceptance criteria

| Scenario | Required result |
| --- | --- |
| Worker or machine failure | New eligible work uses surviving capacity; measured interruption and loss boundaries are reported. |
| Management outage | Valid local routing continues within its trust window; stale authorization fails according to explicit policy. |
| Invalid update | The active configuration remains intact and the rejected generation is diagnosable. |
| Demand burst | Capacity grows within limits; no traffic reaches an unready sandbox. |
| Sustained low demand | Excess instances drain without violating minimum availability. |
| Fleet exhaustion | Admission stays bounded; no unauthorized machines or spending are introduced. |
| Network partition | Competing state owners cannot both commit authoritative operations. |
| Deployment during live sessions | Draining, reconnect, and application recovery match the advertised contract. |

Record readiness delay, recovery time, queueing, rejected work, retry counts, and ownership changes. Targets become release gates after representative workloads establish a baseline; this document makes no unmeasured latency or zero-downtime promise.

Related: [native isolation](native-isolation.md), [HMVC](hmvc-and-routing.md), [integration contracts](integration-contracts.md), [implementation plan](implementation-plan.md), [testing](testing-and-acceptance.md).
