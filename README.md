# Aperture

**Apache → Aperture.**

Aperture is both **Parallax's distributed web server** and **one Laravel Rust application**. It aims to replace Apache and Nginx while preserving supported configurations and application behavior.

Aperture is built for applications that need to stay online and respond quickly through host failures, deployments, and traffic spikes. Native high availability covers ingress, application instances, and the state each operation needs. The planned in-memory database keeps active data in memory, replicates it across independent hosts, and provides durable recovery for authoritative writes. [High availability design](docs/high-availability-and-autoscaling.md) · [In-memory database](docs/in-memory-database.md)

## Target workloads

| Workload | What Aperture is designed to support |
| --- | --- |
| E-commerce | Keep browsing and carts responsive during failures and recover accepted orders and inventory changes after checkout retries. |
| Live auctions | Acknowledge bids after commit, preserve ordering per lot, and recover accepted results after reconnect. |
| Multiplayer games and MMOs | Keep simulation latency low and recover authoritative room, zone, or shard state during failover. |
| Live video | Provide first-party RTMP and RTMPS ingest and serve HLS playback over HTTPS. |

## Current status

The M0 executable runs a streaming upload fixture and a separate Laravel Rust health endpoint on loopback. It serves cleartext HTTP/1.1 and prior-knowledge HTTP/2. With a certificate and key, it serves HTTP/1.1 and HTTP/2 with TLS 1.2 or 1.3, and HTTP/3 over QUIC with TLS 1.3. The tests cover byte-preserving streaming, multiplexing, upload limits, certificate verification, and shutdown. [Transport evidence and limits](docs/m0-streaming.md)

The application supplies [named database connections](docs/in-memory-database.md#configure-named-connections) for Tarantool, Picodata, Aerospike, and Valkey. Site hosting, Apache and Nginx compatibility, multi-host availability and storage qualification, and first-party video remain on the [implementation plan](docs/implementation-plan.md).

## Run locally

On Linux with Rustup and a native C toolchain, start the fixture from the repository root. This example uses cleartext with `APERTURE_TLS_CERT` and `APERTURE_TLS_KEY` unset.

```sh
APERTURE_STREAM_PORT=18080 APERTURE_ADMIN_PORT=18081 cargo run --locked
```

In another terminal, send a payload to the streaming fixture and check Laravel's boot status.

```sh
curl --noproxy '*' --data-binary 'hello Aperture' http://127.0.0.1:18080/_aperture/stream
curl --noproxy '*' http://127.0.0.1:18081/healthz
```

The streaming fixture echoes the payload. The health endpoint returns HTTP 200 after Laravel boots. [Enable HTTPS and HTTP/3](docs/m0-streaming.md#enable-https-and-http3) · [Run the integration tests](docs/m0-streaming.md#transport-verification)

## Platform requirements

| Requirement | Meaning |
| --- | --- |
| Existing configuration compatibility | Apache 2 and Nginx configurations are migration inputs; compatible behavior is measured against pinned reference versions. |
| Native sandbox isolation | Every site instance runs within an operating-system-enforced boundary, including static sites and compiled applications. |
| Effortless autoscaling | Owners declare capacity limits and availability policy; the platform handles placement, warmup, readiness and draining. |
| Broad application support | Laravel Rust, Laravel Go, Laravel PHP, WordPress, Magento, static sites and additional runtime adapters. |
| HMVC composition | Applications can invoke logical components locally or across authorized sandboxes and hosts. |
| Native WebSockets | Long-lived sessions, backpressure, draining and reconnect support are part of the request model. |
| Parallax integration | Nebula supplies distributed connectivity; Nucleus supplies compute membership, workload lifecycle and placement. |
| Small operational footprint | Ordinary processes and native isolation are the default. Docker and Kubernetes are not deployment prerequisites. |

## Planned architecture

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
    SiteA --> State["Replicated in-memory database"]
    SiteB --> State
```

The same Aperture application runs on each gateway host. It keeps administration and raw HTTP streaming on separate listeners. Nucleus creates and retires site sandboxes, and Aperture routes to eligible instances using local readiness observations and cached authorization. Site workloads execute in their own sandboxes and access the database through tenant-scoped bindings.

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
