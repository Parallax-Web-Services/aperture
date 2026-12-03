# HMVC and component routing

**Status:** Proposed engineering contract. The accepted product direction is HMVC-style composition with native high-availability routing. The interfaces below are design examples, not implemented APIs.

## Purpose

Aperture lets an application compose a response from named components. A component can execute inside the caller's site sandbox, in another sandbox on the same machine, or on a trusted machine reached through Parallax Nebula. Nucleus supplies authorized workload membership and endpoints; Aperture combines that information with current readiness and routing policy.

The caller addresses a capability such as `catalog.availability`, rather than a machine address. Moving an eligible implementation changes deployment placement without requiring a new application-level address.

Existing Laravel PHP, WordPress, Magento and other applications remain deployable as whole applications. They acquire component-level composition through an explicit adapter or SDK. Aperture does not automatically extract controllers, transfer process globals or distribute existing database transactions.

## Identity and request contract

A logical target is scoped by tenant, site, service, API version and operation. A deployment revision identifies the selected implementation separately from the public API version. Equivalent replicas must implement the same operation contract.

| Field | Required meaning |
| --- | --- |
| Target | Tenant, site, service, contract version and operation; resolved through an authorized registry |
| Principal | Verified caller identity with delegated, operation-specific authority |
| Input | Schema-validated, size-bounded serialized input |
| Request ID | Identity of this invocation, stable across its transport attempts |
| Idempotency key | Stable identity of a logical mutation when the operation supports durable deduplication |
| Parent and trace IDs | Causal relationship and observability across nested calls |
| Deadline and budget | Remaining time, depth, fan-out and concurrency allowances |
| Cancellation | Best-effort signal to abandon unnecessary work |

Illustrative envelope, **not an existing wire protocol**:

```json
{
  "target": {
    "tenant": "tenant-example",
    "site": "storefront",
    "service": "catalog",
    "version": "v1",
    "operation": "availability"
  },
  "request_id": "request-example",
  "parent_request_id": "page-example",
  "input": { "product_id": "product-example" },
  "budget": { "remaining_ms": 400, "remaining_depth": 4 }
}
```

Authorization travels in an authenticated transport context. Untrusted JSON fields cannot establish a principal, tenant membership or additional privileges. Arbitrary caller-supplied URLs are not component targets.

## Dispatch boundaries

```mermaid
flowchart TB
    subgraph Caller["Site sandbox"]
        Page["Page controller"]
        Local["Local component"]
        Compose["Compose response"]
        Page -->|"In-process dispatch"| Local
        Local --> Compose
    end
    Page -->|"Named subrequest"| Router["Aperture dispatcher"]
    Router -->|"Private IPC"| SameHost["Authorized sandbox"]
    Router -->|"Authenticated Nebula transport"| Remote["Remote component replica"]
    SameHost --> Compose
    Remote --> Compose
```

In-process dispatch is allowed only inside the same site sandbox and a runtime that explicitly supports it. Tenant application code never loads into the shared gateway. Calls to another sandbox use an authenticated, bounded interface even when both processes run on one machine. See [native isolation](native-isolation.md).

Locality is an optimization after authorization, compatibility, readiness and capacity checks. A nearby instance that cannot satisfy the contract is ineligible. Moving a component across a network boundary must preserve the defined input, output and failure behavior; it does not preserve arbitrary memory references.

## Routing algorithm

1. Resolve the target and authorize the operation for the verified caller.
2. Validate the input and enforce the inherited request budget.
3. Filter endpoints by tenant, release policy, contract version, identity validity, readiness and available capacity.
4. Select an endpoint using locality and load policy. Apply stateful ownership constraints when the operation requires them.
5. Dispatch with bounded buffering, transport timeouts and cancellation propagation.
6. Return a typed result or explicit failure, preserving trace causality and retry history.

Routing decisions do not require a synchronous call to Positronic or Nucleus for every subrequest. The endpoint snapshot and its freshness rules are specified in [integration contracts](integration-contracts.md). A stale snapshot cannot extend expired identity credentials or stateful ownership authority.

## Hierarchy and resource budgets

A child receives no more time or authority than its parent. Receivers clamp supplied time budgets to local policy and use monotonic timers locally. Cross-host deadline handling must account for clock uncertainty rather than blindly trusting an absolute timestamp.

Depth, total fan-out, outstanding children and buffered bytes are bounded for the complete request tree. Detect recursive dispatch chains and reject work once a budget is exhausted. Parallel component calls require independent work and available capacity; the default is not unlimited fan-out.

Cancellation releases queued work and propagates to active children where supported. Cancellation or a timeout does not prove that a mutation was rolled back. Independent components do not share a database transaction merely because they have the same parent request.

## Failures and retries

The contract distinguishes invalid input, denied access, no eligible endpoint, overload, deadline expiry, cancellation, implementation failure and an unknown mutation outcome. Transport failures remain distinguishable from application rejections. Public errors must avoid revealing private topology or another tenant's existence.

Read-only and explicitly replay-safe operations may retry within the original deadline and attempt budget. A mutation may retry only when the receiver durably deduplicates the same logical operation, or when the transport can prove it was never dispatched. A lost response after dispatch is an uncertain outcome, not permission to submit a new operation.

Deduplication must persist the operation result with its state change. Keys are scoped by tenant, operation and caller as appropriate; reusing a key with different input is rejected. A parent retry must not generate fresh keys for already attempted child mutations.

## Initial acceptance criteria

- The same operation contract produces equivalent results through supported local, IPC and remote paths.
- Cross-tenant and unauthorized cross-site requests are denied before invocation.
- Nested calls inherit time, concurrency and authority limits; recursion cannot exhaust the host.
- Cancelling a page removes its queued child work without asserting that completed writes were undone.
- An unavailable replica is bypassed while a compatible healthy replica remains eligible.
- An ambiguous write outcome cannot create a duplicate through a new retry key.
- Trace output reconstructs parent/child relationships without logging secrets or unbounded input.
- Legacy applications can run without adopting the HMVC integration API.

## Implementation boundary and references

Laravel Rust documents an Axum/Tokio foundation and Tower-layer integration. These are candidate foundations for the dispatcher, not evidence that the proposed HMVC contract already exists. Ordinary application request extraction can consume a body before a handler, so streamed compatibility traffic needs a deliberate streaming path.

- [Laravel Rust installation and foundation](https://laravel.com/rust/docs/installation)
- [Laravel Rust middleware and Tower layers](https://laravel.com/rust/docs/middleware)
- [Laravel Rust request handling](https://laravel.com/rust/docs/requests)
- [Architecture](architecture.md) · [Integration contracts](integration-contracts.md) · [Testing and acceptance](testing-and-acceptance.md)
