# Aperture

**Apache → Aperture.**

Aperture is the codename for Parallax's distributed web server, built in Laravel Rust. It is intended to replace Apache and Nginx while preserving supported existing configurations and application behavior.

Aperture is built for applications that need to stay online through failures and deployments while keeping latency low. Its target workloads include e-commerce, live auctions, multiplayer games including MMOs, and live video streaming. Native high availability, resilient in-memory database storage, site isolation, autoscaling, HMVC composition, and WebSockets are core requirements. Aperture integrates directly with the Parallax distributed private cloud through Nebula and Nucleus.

## Status

Aperture runs a raw streaming fixture and a separate Laravel Rust health endpoint on loopback. It serves HTTP/1.1 and HTTP/2 and can enable HTTPS with TLS 1.2 and 1.3 plus HTTP/3 over QUIC. The [M0 streaming spike](docs/m0-streaming.md) records how to run it and which behaviors the tests verified. Site hosting, Apache and Nginx compatibility, distributed availability, and the in-memory database remain future milestones.

The approved direction comes from the project discussion. Specific schemas, process boundaries, platform choices and milestone ordering remain engineering proposals unless the decision register says otherwise.

## Product requirements

| Requirement | Meaning |
| --- | --- |
| Existing configuration compatibility | Apache 2 and Nginx configurations are migration inputs; compatible behavior is measured against pinned reference versions. |
| Native high availability | Keep ingress, ready application capacity, and required state available across independent failure domains. Qualify each workload against published recovery and latency targets. |
| Resilient in-memory database | Serve active state from memory with tenant-scoped replication and an explicit durability and recovery policy for mission-critical writes. |
| Native sandbox isolation | Every site instance runs within an operating-system-enforced boundary, including static sites and compiled applications. |
| Effortless autoscaling | Owners declare capacity limits and availability policy; the platform handles placement, warmup, readiness and draining. |
| Broad application support | Laravel Rust, Laravel Go, Laravel PHP, WordPress, Magento, static sites and additional runtime adapters. |
| HMVC composition | Applications can invoke logical components locally or across authorized sandboxes and hosts. |
| Native WebSockets | Long-lived sessions, backpressure, draining and reconnect support are part of the request model. |
| First-party live video | Broadcasters publish over RTMP or RTMPS, and viewers receive HLS over HTTPS. |
| Games and bidding | Authoritative rooms, MMO zones or shards, and individual lot auctions preserve state through routing and scaling. |
| Parallax integration | Nebula supplies distributed connectivity; Nucleus supplies compute membership, workload lifecycle and placement. |
| Small operational footprint | Ordinary processes and native isolation are the default. Docker and Kubernetes are not deployment prerequisites. |

## Architecture at a glance

```mermaid
flowchart TB
    Visitors["Visitors, players and bidders"] --> Entry["Redundant public ingress"]
    PCP["Positronic Control Plane"] -. "Site policy" .-> Nucleus["Nucleus"]
    subgraph A["Machine A"]
        RouterA["Aperture"] --> SiteA["Site sandbox: replica 1"]
    end
    subgraph B["Machine B"]
        RouterB["Aperture"] --> SiteB["Site sandbox: replica 2"]
    end
    Entry --> RouterA
    Entry --> RouterB
    RouterA <-->|"Nebula private connectivity"| RouterB
    Nucleus -. "Membership and endpoints" .-> RouterA
    Nucleus -. "Membership and endpoints" .-> RouterB
```

The diagram shows responsibilities, not a deployed topology. Nucleus node-side execution creates and retires sandboxes. Aperture measures readiness and routes traffic. Neither a management API nor an AI decision sits in the per-request critical path.

## Reading order

| Document | Purpose |
| --- | --- |
| [Architecture](docs/architecture.md) | Components, trust boundaries and request paths. |
| [Configuration compatibility](docs/configuration-compatibility.md) | Apache/Nginx behavior, support profiles and migration evidence. |
| [Native isolation](docs/native-isolation.md) | Per-site sandbox enforcement and resource boundaries. |
| [Runtime support](docs/runtime-support.md) | Application adapters, state and background processes. |
| [HMVC and routing](docs/hmvc-and-routing.md) | Component identity, dispatch, context and failure semantics. |
| [High availability and autoscaling](docs/high-availability-and-autoscaling.md) | Membership, health, placement, scaling and drains. |
| [In-memory database](docs/in-memory-database.md) | State guarantees, replication, persistence, and workload targets. |
| [Realtime games and bidding](docs/realtime-games-and-bidding.md) | WebSocket sessions, ownership, bid ordering and recovery. |
| [Live video](docs/live-video.md) | First-party ingest, packaging, and playback scope. |
| [Integration contracts](docs/integration-contracts.md) | Proposed boundaries with Nucleus, Nebula and runtime adapters. |
| [Implementation plan](docs/implementation-plan.md) | Ordered work packages and the first vertical slice. |
| [Testing and acceptance](docs/testing-and-acceptance.md) | Evidence required before compatibility or reliability claims. |
| [Decisions](docs/decisions.md) | Accepted direction, proposed defaults and open choices. |
| [References](docs/references.md) | Official technical sources and their limits. |
| [Engineering handoff](AGENTS.md) | Working rules for contributors and coding agents. |

## First site-hosting target

Serve one static fixture and one Laravel PHP fixture from separate native sandboxes on an isolated Linux test node. Preserve a small, declared Apache or Nginx configuration profile and prove response equivalence. Replace an instance, reject an invalid configuration, and demonstrate that one site's filesystem or resource abuse cannot affect another site's data.

That establishes a real server, real application support and real isolation before distributed scaling is claimed. Native WebSocket transport and the multi-node control contracts are designed from the beginning and exercised in the following milestones.

## Compatibility promise

The goal is a compatible successor. Each release must publish the exact server versions, directives, modules and application fixtures it has demonstrated. Parsing a configuration is not proof of behavioral compatibility. Silent omission of active unsupported behavior is unacceptable.

No existing production service is authorized to be replaced by this documentation alone. Deployment targets and operating scope are established by the implementation task that uses these files.
