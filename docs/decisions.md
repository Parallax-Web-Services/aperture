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
| D06 | Native Nebula and Nucleus support | Nebula is the cluster orchestration and private connectivity layer. Nucleus is the per-device execution engine. |
| D07 | Effortless autoscaling | Automate instance lifecycle within declared availability and capacity policy. |
| D08 | Native sandbox isolation for every site | Static and compiled sites receive the same mandatory boundary. |
| D09 | Broad runtime support | Include Laravel Rust, Laravel Go, Laravel PHP, WordPress, Magento and static sites. |
| D10 | Native WebSockets for games and bidding | Model session lifecycle and authoritative room/lot state explicitly. |
| D11 | Avoid overengineered Docker stacks | Container orchestration is not a product prerequisite. |
| D12 | Use diagrams without image generation | Keep architecture diagrams editable in Mermaid. |
| D13 | Offer live video as a first-party Aperture service | Accept RTMP and RTMPS publishing and serve HLS playback over HTTPS. See [live video](live-video.md). |
| D14 | Provide resilient in-memory database storage | Keep active state in memory and expose explicit replication, durability, and recovery guarantees through scoped application bindings. See [in-memory database](in-memory-database.md). |
| D15 | Qualify mission-critical and latency-sensitive workloads after the initial shared-hosting release | Use e-commerce, live auctions, multiplayer games including MMOs, and live video as later availability and latency qualification profiles. |
| D16 | Support Valkey, YugabyteDB, FoundationDB, and Aerospike through named Laravel Rust connections | Select caching and coordination, SQL, transactional key-value, or NoSQL record storage by workload. Qualify durability and failover per binding. |
| D17 | Apply the Parallax software provenance policy to Aperture | Review corporate control, governance, sponsors, transitive dependencies, and release infrastructure as part of component selection. [Policy and decision record](software-provenance.md) |
| D18 | Provide autonomous load balancing with operator-selectable modes and live server status | Round robin and least connections select backends from current readiness, capacity, and optional Nucleus membership. The administration listener shows which server actually answered each dispatch. [Demo and evidence](load-balancing.md) |
| D19 | Use eligible phones and laptops for burst capacity | Private work on devices outside the site owner’s trust boundary requires an approved hardware-protected guest and independent authorization before key release. [Mixed-trust deployment](trusted-core-and-burst.md) |
| D20 | Replace low-cost shared hosting first | Prioritize moving and operating everyday websites affordably. The first proposed qualification uses a WordPress site and a neighboring static site on one trusted host. [Shared-hosting milestone](implementation-plan.md#first-shared-hosting-milestone) |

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
| P11 | Three trusted voting nodes across independent failure domains for the distributed HA profile | Retain a majority after one loss. Size the surviving core for essential service with all burst devices offline. [Qualification](trusted-core-and-burst.md#evidence-and-acceptance) |

## Open decisions

| Question | Evidence needed | Decision point |
| --- | --- | --- |
| How should the request engine and adapter types be organized as the executable grows? | The [streaming spike](m0-streaming.md) uses Laravel Rust on Rust 1.99.0. Cargo locks the tested framework release and accepts compatible updates during dependency refreshes. The remaining M0 work needs shared types and a dependency review. | M0 |
| Host service manager and sandbox implementation? | Isolation tests, supported kernel capabilities and lifecycle behavior. | M1 |
| Apache 2.4 and Nginx reference versions? | Representative configs and supported deployment targets. | M1/M2 |
| How are regex dialects preserved safely? | Compatibility fixtures, execution limits and engine tradeoffs. | M2 |
| Which module behaviors are emulated first? | Actual application fixture needs and dependency coverage. | M2 |
| How will workload lifecycle and endpoint identity be bound to enrolled compute? | The Nucleus membership map and Nebula fabric relay are verified. Workload-specific endpoint attestation and placement APIs still need evidence. | M3 |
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
| 2026-12-03 | Revised D16 after the corporate backing review. Removed Tarantool and Picodata, selected YugabyteDB and FoundationDB, and retained Valkey and Aerospike. VoltDB remains an alternative outside the selected stack. [Evidence and review scope](software-provenance.md) |
| 2026-12-10 | Recorded low-cost shared hosting as the first market in D20 and moved D15’s mission-critical workload qualification to a later release. |

Add a focused decision entry when implementation evidence resolves an open choice. Record alternatives, the reason selected, affected contracts and migration consequences. Preserve user-authorized direction unless a later explicit decision changes it.
