# Decisions and open questions

Recorded: 2026-12-03.

## Status definitions

**Accepted direction** records explicit product requirements from the project discussion. **Proposed default** is an engineering recommendation in this tranche. **Open** requires implementation evidence or a product choice. None of these statuses claims a feature is implemented.

## Accepted direction

| ID | Decision | Consequence |
| --- | --- | --- |
| D01 | Codename Aperture; Apache → Aperture | Use the name consistently. |
| D02 | Build in Laravel Rust | Verify and use the actual Rust framework; hosted runtimes remain independent. |
| D03 | Apache 2 and Nginx configuration compatibility | Migration preserves supported behavior with explicit coverage. |
| D04 | High availability is native | Qualify public ingress, ready workloads, and required state across independent failure domains. |
| D05 | Restore HMVC-style composition through Rust | Logical components can dispatch locally or remotely with explicit context. |
| D06 | Native Nebula and Nucleus support | Use existing Parallax infrastructure roles; avoid a parallel orchestration stack. |
| D07 | Effortless autoscaling | Automate instance lifecycle within declared availability and capacity policy. |
| D08 | Native sandbox isolation for every site | Static and compiled sites receive the same mandatory boundary. |
| D09 | Broad runtime support | Include Laravel Rust, Laravel Go, Laravel PHP, WordPress, Magento and static sites. |
| D10 | Native WebSockets for games and bidding | Model session lifecycle and authoritative room/lot state explicitly. |
| D11 | Avoid overengineered Docker stacks | Container orchestration is not a product prerequisite. |
| D12 | Use diagrams without image generation | Keep architecture diagrams editable in Mermaid. |
| D13 | Offer live video as a first-party Aperture service | Accept RTMP and RTMPS publishing and serve HLS playback over HTTPS. See [live video](live-video.md). |
| D14 | Provide resilient in-memory database storage | Keep active state in memory and expose explicit replication, durability, and recovery guarantees through scoped application bindings. See [in-memory database](in-memory-database.md). |
| D15 | Target mission-critical and latency-sensitive workloads | Use e-commerce, live auctions, multiplayer games including MMOs, and live video as availability and latency qualification profiles. |
| D16 | Support Tarantool, Picodata, Aerospike, and Valkey through named Laravel Rust connections | Allow applications to choose a default and use each driver's native operations. Qualify durability and failover per binding. |

## Proposed defaults

| ID | Proposal | Reason and revisiting condition |
| --- | --- | --- |
| P01 | Linux first, ordinary supervised processes | Concrete native sandbox path; add other platforms only with equivalent demonstrated boundaries. |
| P02 | Unprivileged shared gateway and narrow sandbox launcher | Limits privilege and separates platform code from tenant execution. |
| P03 | Dedicated streaming service layer inside the Laravel Rust project | Preserve proxy behavior and bounded buffering; verify framework integration in M0. |
| P04 | Distinct Apache and Nginx semantic frontends | Their request processing and inheritance differ. |
| P05 | PHP FastCGI backend for initial PHP support | Preserves application/runtime compatibility while the server is replaced. |
| P06 | Bounded local routing snapshots | Management independence without indefinite stale authorization. |
| P07 | Readiness before routing and drain before stop | Applies consistently to deployments and scaling. |
| P08 | Durable fencing for stateful ownership | Prevent stale owners from committing bids or authoritative state. |
| P09 | Component HMVC is opt-in | Existing applications need not be rewritten for basic hosting. |
| P10 | Work in small conformance profiles | Establish measurable compatibility before broad claims. |

## Open decisions

| Question | Evidence needed | Decision point |
| --- | --- | --- |
| How should the request engine and adapter types be organized as the executable grows? | The [streaming spike](m0-streaming.md) pins Laravel Rust 0.1.5 and Rust 1.99.0. The remaining M0 work needs shared types and a dependency review. | M0 |
| Host service manager and sandbox implementation? | Isolation tests, supported kernel capabilities and lifecycle behavior. | M1 |
| Apache 2.4 and Nginx reference versions? | Representative configs and supported deployment targets. | M1/M2 |
| How are regex dialects preserved safely? | Compatibility fixtures, execution limits and engine tradeoffs. | M2 |
| Which module behaviors are emulated first? | Actual application fixture needs and dependency coverage. | M2 |
| What are the real Nebula/Nucleus interfaces? | Verified repositories, identities and capability negotiation. | M3 |
| How does public ingress survive host loss? | Reachability and failure tests for the selected environment. | M3 |
| Which replication and persistence profiles qualify for each database driver? | Tenant isolation, failover under write load, recovery of acknowledged data, and tail latency against the declared topology. | M3 storage qualification |
| Which consistency and trust-expiry policies apply? | Partition, revocation and state-ownership requirements. | M3/M6 |
| Which persistent store enforces bid order and fencing? | Atomic commit, deduplication and recovery tests. | M6 |
| What is the sandbox boundary for hostile native code? | Threat model and kernel/microVM tradeoff evidence. | Before exposing untrusted multi-tenant execution. |

## Claims that require evidence

Do not claim complete drop-in compatibility, zero downtime, zero data loss, universal sandbox security, unlimited scaling, transparent connection migration or a performance multiplier from the architecture alone.

The MariaDB/MySQL analogy guides migration experience. It does not imply shared source code or identical compatibility across every version. The Apache/Nginx engines and their binary modules are not assumed to run inside Aperture.

## Change record

| Date | Change |
| --- | --- |
| 2026-12-03 | Initial direction and proposed engineering baseline captured. |
| 2026-12-03 | Adopted separate Laravel administration and raw streaming routers for the M0 executable. The loopback tests and dependency pins are recorded in [the spike](m0-streaming.md). |

Add a focused decision entry when implementation evidence resolves an open choice. Record alternatives, the reason selected, affected contracts and migration consequences. Preserve user-authorized direction unless a later explicit decision changes it.
