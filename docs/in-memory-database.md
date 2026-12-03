# Resilient in-memory database

Aperture will provide a first-party in-memory database for latency-sensitive application state. The active data set lives in memory. Replication across independent hosts and durable recovery protect data according to the binding's declared policy. The engine, public client API, and replication and persistence mechanisms remain open.

## State guarantees

| State | Proposed policy |
| --- | --- |
| Rebuildable state | Use bounded memory for caches, presence, and disposable updates. Eviction and permissible loss are explicit. |
| Recoverable transient state | Use replicated sessions, carts, or game checkpoints with a declared recovery point, retention, and read consistency. |
| Authoritative state | Acknowledge an order, inventory reservation, accepted bid, or durable game mutation after its declared replicated and persistent commit boundary. Recover the original result for repeated operation IDs and reject stale ownership at the mutation destination. |

Keep these guarantees explicit per binding. Applications can retain an existing database as their authority. Origin media segments and recordings have a separate retention and durability policy. Use the database for live channel ownership or metadata where appropriate. See [runtime support](runtime-support.md) and [live video](live-video.md).

## Availability and latency

- Keep state replicas outside the gateway process. Give each tenant-scoped binding explicit authorization, memory, storage, connection, and traffic limits.
- Place replicas in independent failure domains. For an authoritative binding, retain enough voting members to commit after the declared failures. Stop admitting affected mutations when safe ownership or the required commit quorum is unavailable. Read-only and rebuildable operations can continue under their own consistency and authorization policy.
- Use durable recovery data to rebuild the active state after all in-memory replicas are lost. Define snapshot consistency, log retention where applicable, restore verification, and the recovery point for failures beyond the normal replica envelope.
- Place applications and state replicas according to a declared latency and failure-domain budget. Measure reads and durable commits separately. A local read, a checkout commit, a game tick, and HLS segment delivery use different budgets.

## First qualification

Run a tenant-scoped session fixture and an order or bid fixture on independent hosts. Kill a gateway, a database process, and a voting host separately. Partition the prior owner from the required quorum and verify that it can no longer commit mutations. Lose an acknowledgement after commit and retry the same operation through a surviving gateway. Then stop all in-memory replicas and restore from durable recovery data. Publish recovery time, acknowledged state loss, and p95 and p99 latency under the declared load. See [testing and acceptance](testing-and-acceptance.md).
