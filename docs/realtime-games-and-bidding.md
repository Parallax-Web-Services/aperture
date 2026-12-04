# Real-time connections, games and bidding

**Status:** Proposed engineering contract. Native WebSocket support is an accepted Aperture requirement. Session protocols, ownership storage and SDKs described here remain implementation work.

## Two supported paths

Aperture must support both compatible WebSocket proxying for existing applications and native endpoints for applications adopting its session facilities. A proxied application owns its messages and recovery protocol. Aperture cannot silently add replay or deduplication to an opaque stream.

The native path adds authenticated sessions, routing keys, event cursors, reconnection and application-declared delivery semantics. WebSocket supplies an opening handshake and framed bidirectional communication over TCP; it does not define durable bid acceptance, room ownership or recovery after a machine fails. See [RFC 6455](https://www.rfc-editor.org/rfc/rfc6455).

## Connection contract

Handshake policy validates the route, authentication, allowed browser origins, negotiated subprotocol and extension support. Origin checks complement authentication; they do not authenticate non-browser clients. Compatibility mode preserves supported Apache/Nginx behavior rather than applying an unrelated application's cookie or CSRF pipeline.

Each connection has bounded frame/message sizes, inbound and outbound queues, per-tenant quotas, heartbeat policy and idle limits. Bound decompressed message size and compression work when compression is enabled. Validate fragmentation and control-frame behavior. Slow consumers cannot retain unlimited memory.

Declared event classes determine overload behavior: disposable game updates may be coalesced; accepted bid results and durable event cursors require replayable recovery. An overloaded connection can close with a documented recovery path. Reconnection uses capped exponential backoff with jitter to avoid a recovery surge.

## Stable ownership

Route a game session by tenant, game and room. Route a bid by tenant, consignor and **individual lot auction**. In Peak's model, the public auction groups independent lot auctions; the group is not a single shared bidding timeline.

An MMO can use the same ownership contract for a world shard or zone. Place the simulation near its players within placement policy. Keep tick-level state with the active owner. Persist checkpoints and authoritative player state according to the game's recovery contract, and fence ownership during zone handoff or failover. See [in-memory database](in-memory-database.md).

```mermaid
flowchart TB
    Clients["Players and bidders"] --> Edge["Aperture WebSocket endpoint"]
    Edge --> Session["Authenticated session routing"]
    Session -->|"Game room"| Game["Authoritative room owner"]
    Session -->|"Consignor and lot"| Auction["Authoritative lot owner"]
    Game --> State["Durable state and event history"]
    Auction --> State
    State --> Recovery["Recover with a new ownership epoch"]
    Recovery -. "Fenced handoff" .-> Game
    Recovery -. "Fenced handoff" .-> Auction
    Game --> Events["Session events"]
    Auction --> Events
    Events --> Edge
```

Nebula places instances. Nucleus starts, observes and drains each instance locally. A strongly consistent ownership mechanism issues an epoch or fencing token for a stateful owner. The authoritative state store must reject writes from superseded owners. Gateway routing and heartbeats alone cannot enforce this guarantee.

The lease/fencing backend remains an open engineering decision. A production bid writer must not be promoted from a potentially stale asynchronous standby without proving the required committed state is available. When safe ownership cannot be established, affected mutations stop rather than creating competing authorities.

## Bid acceptance

An illustrative client command, **not an implemented protocol**:

```json
{
  "type": "bid.submit",
  "operation_id": "stable-client-operation-id",
  "consignor_id": "consignor-example",
  "lot_auction_id": "lot-auction-example",
  "amount_minor": 125000,
  "currency": "USD"
}
```

The server derives bidder identity from the authenticated session. It validates tenant access, bidder eligibility, amount, current rules and the authoritative lot deadline. Client time is not the authority for whether a bid arrived before closing. Timestamping and ordering policy must be consistent with the application's closing and extension rules.

For each accepted mutation, atomically persist the state transition, operation ID, canonical result and ordered event or transactional outbox record. Send an accepted acknowledgment only after the configured durability boundary commits. A repeated operation returns the persisted result; the same ID with different input is rejected.

Every event carries a per-lot sequence. Delivery across connections may repeat or arrive after a reconnect, so clients deduplicate by sequence and reconcile gaps. A broadcast failure after commit must not undo the accepted bid; the event remains recoverable from durable history. The chosen replication policy must support the promised recovery point before acceptance is advertised as durable across host failure.

## Reconnection and recovery

A reconnect establishes fresh authentication and revalidates authorization. The client supplies its session identity and last acknowledged event cursor. The server either replays retained events or returns a current snapshot with its sequence and resumes subsequent events without a gap.

Revoked credentials and permissions are rechecked during long-lived sessions through a bounded policy interval or explicit invalidation. A resume token cannot indefinitely preserve revoked access. Session identity is separate from a particular TCP connection, but transport reconnection is still required after an abrupt connection loss.

A recovered room or lot loads a snapshot and the committed history after that snapshot. Publish it as writable only after recovery and ownership fencing complete. Retention windows, snapshot consistency and unrecoverable cursor behavior are explicit policy, not implicit promises of infinite replay.

## Autoscaling and draining

Connection capacity and authoritative room capacity are separate scaling signals. Measure active sockets, connection churn, message rate, queued bytes, room utilization and simulation timing alongside CPU and memory.

Add capacity for new rooms, new lot owners or eligible partition assignments. Existing stateful sessions remain with their authoritative owner until completion or a deliberate transfer. Scale down stops new assignments, drains existing work and transfers state only through a fenced protocol. Long-lived rooms need a documented maximum-drain or maintenance policy; waiting forever is not a complete scale-down strategy.

For high-frequency games, choose the application transport deliberately. This WebSocket design targets compatible real-time workloads and does not claim to replace every UDP-based simulation architecture.

## Initial acceptance criteria

- Both compatible proxying and native endpoints negotiate only supported subprotocols and extensions.
- Cross-tenant subscriptions and forged bidder identities are rejected.
- Malformed frames, oversized messages and slow consumers remain within resource limits.
- Killing the connection after a bid commits, then resending its operation ID, produces one mutation and the original result.
- Duplicate delivery, reconnects and concurrent sockets cannot multiply an accepted bid.
- A partitioned former owner cannot write after a new epoch becomes authoritative.
- Failure between snapshot creation and subsequent events recovers without losing committed bids.
- Scale down respects active ownership and session draining; new capacity does not relocate live sockets automatically.
- The system distinguishes unavailable service from an uncertain command result.

## References

- [RFC 6455: The WebSocket Protocol](https://www.rfc-editor.org/rfc/rfc6455)
- [Nginx WebSocket proxying](https://nginx.org/en/docs/http/websocket.html)
- [Apache WebSocket proxying and protocol upgrade](https://httpd.apache.org/docs/2.4/mod/mod_proxy_wstunnel.html)
- [HA and autoscaling](high-availability-and-autoscaling.md) · [HMVC and routing](hmvc-and-routing.md) · [Native isolation](native-isolation.md) · [Testing and acceptance](testing-and-acceptance.md)
