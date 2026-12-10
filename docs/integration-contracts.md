# Integration contracts

The load balancer consumes Nucleus's authenticated loopback `GET /api/v1/fabric` resource map. It verifies the schema, fabric and viewing node IDs, collection time, and membership of each configured serving node. The local demo exercises Parallax Nebula's relay with a real Nucleus heartbeat and separately checks HTTP readiness. The panel integration below identifies its tested revision. The cluster lifecycle contracts and example records are proposals. [Working integration](load-balancing.md) · [Nucleus map implementation](https://github.com/Parallax-Web-Services/nucleus/blob/3da01eecab8caf2849823f50df1c9ef618ba7197/internal/dashboard/dashboard.go)

## Parallax Control Panel

Parallax Control Panel (PCP) is the cPanel replacement. The first joint release targets one trusted host. PCP owns the hosting account, desired site state and operation journal. Aperture is the web server and reports what is actually serving. Parachute imports and panel-created sites must use the same authorized provisioning operations. PCP tracks the work in `docs/ENGINEERING_BASELINE.md` and `docs/APERTURE_INTEGRATION.md` in its repository. [PCP engineering baseline](https://github.com/Parallax-Web-Services/pcp/blob/645faa0e13fefb2cbe7051c05a8ea883244f468b/docs/ENGINEERING_BASELINE.md) · [PCP runtime profiles](https://github.com/Parallax-Web-Services/pcp/blob/645faa0e13fefb2cbe7051c05a8ea883244f468b/config/hosting-profiles.json)

| PCP work package | Panel and host agent responsibilities | Aperture responsibilities and evidence |
| --- | --- | --- |
| PCP-001 · Install and operate | Install on a dedicated Ubuntu host. Authenticate the operator, authorize a typed operation for an owned site, and journal its ID before changing host state. Reconcile an interrupted operation using the same idempotency key. | Run the gateway separately from the panel. The agent checks the loopback administration listener’s registry identity and live site readiness, then requests the configured health path using the customer hostname. A stored receipt records what succeeded at that time. |
| PCP-002 · Websites | Review the profile, allocate a site ID, exact hostname and endpoint, manage releases, and expose site-scoped diagnostics. | Serve static and Laravel PHP releases in separate sandboxes. Park the name with `vhost:add` and activate it with `vhost:bind` after readiness. Conflicting ownership must fail. Scoped hostname removal and durable per-site access/error logs are open requirements. The current server status exposes recent gateway activity to the operator. |
| PCP-003 · Databases | Create the site’s database and scoped user, deliver credentials privately, and own database import and export. | Provide the PHP sandbox a private path to its assigned MySQL database. Verify a site can read and write its own data and is denied access to its neighbor’s. This native PHP capability is pending. |
| PCP-004 · Domains and HTTPS | Preview and export DNS changes. Track issuance, renewal and errors. Verify the certificate presented for the exact hostname through an HTTPS request. | Serve the registered HTTP-01 webroot and select the loaded certificate by SNI. Same-site activation preserves the lineage. Record local test-CA evidence separately from public issuance. [Vhosts and Certbot](virtual-hosts.md) |
| PCP-005 · Backup and restore | Capture a consistent copy of site files, configuration, database and uploads, protect it off-host, and restore into a fresh owned site and database. Journal the backup ID, checksums and restore outcome. | Supply durable site-scoped writable storage across worker replacement. Serve the restored release and keep the neighboring hostname available. Native WordPress uploads and end-to-end restore are pending. |

**Working baseline.** PCP verified park, early bind refusal, same-site repeat bind, static and Laravel PHP responses, and continued static service during a PHP outage on a disposable loopback gateway pinned to `aa456aa`. Its host agent can activate a site from a predeclared pool. Editing the list of backends at that pin requires a gateway restart. Aperture added routing-file hot reload in `8a77c7a`. PCP can adopt that behavior after updating its submodule and lock together and exercising reload and rejection through its agent. [Activation behavior](virtual-hosts.md#activate-a-parked-host) · [Routing reload](load-balancing.md#hot-reload-and-rollback)

**Next joint acceptance.** Import a WordPress site through PCP and serve it beside a static site. Check an existing permalink and image, publish a new post with an upload, replace the worker, then restore the off-host backup under a fresh hostname. Read both posts and compare media checksums over HTTPS from the restored site using its own database and files. Record restore time and the neighboring site’s responses. PCP keeps its native WordPress profile blocked pending WordPress PHP entry points and static routing, private database access, persistent uploads, verified restore, and plugin and theme update checks. The Magento profile has its own search, jobs and checkout requirements. Mail migration, reseller access and multi-host failover have later milestones. [Shared-hosting milestone](implementation-plan.md#first-shared-hosting-milestone) · [Current PHP runtime](php-fpm.md#execution-and-limits)

## Identity model

| Identity | Purpose | Lifetime |
| --- | --- | --- |
| `tenant_id` | Authorization and accounting owner | Stable across deployments. |
| `site_id` | Website/application identity | Stable across replicas and machines. |
| `release_id` | Immutable application artifact and runtime configuration | New identity for each release. |
| `instance_id` | One execution of a release in a sandbox | Changes on replacement; never reused to imply continuity. |
| `node_id` | Enrolled compute identity | Bound to machine credentials and enrollment. |
| `component_id` | Logical operation provider within an authorized site/service | Versioned independently from its location. |
| `authority_key` | Stateful game room or individual lot-auction ownership key | Stable across owner failover. |
| `ownership_epoch` | Monotonic fencing value for an authority | Changes on valid ownership transfer. |

An address is a locator, not an identity. Reusing an IP or port must never cause a new process to inherit the old process's authorization.

## Nucleus adapter

The adapter needs the following capabilities; these do not prescribe RPC names or transport:

| Capability | Required result |
| --- | --- |
| Enroll/identify | Authenticated node identity and capabilities. |
| Report local capacity | Node inventory, resource pressure and available isolation backends. A confidential assignment also needs independent guest attestation. |
| Start site instance | Idempotent operation creating an isolated instance of a specific immutable release. |
| Observe lifecycle | Starting, warming, ready, draining, stopped or failed, with revision and reason. |
| Publish membership | Authenticated endpoint records with bounded validity. |
| Drain/stop | Exclude new work, wait within a deadline, then stop according to policy. |

The gateway's health observations supplement membership. A published endpoint is not automatically ready. Local pressure, failed dependencies or an expired credential can make it ineligible immediately.

### Endpoint record sketch

```json
{
  "schema": "aperture.endpoint.v0-draft",
  "tenant_id": "tenant-example",
  "site_id": "site-example",
  "release_id": "release-example",
  "instance_id": "instance-example",
  "node_id": "node-example",
  "transport": "private-http",
  "endpoint_ref": "opaque-private-endpoint",
  "protocols": ["http", "websocket"],
  "membership_revision": 17,
  "valid_until": "2026-12-03T18:05:00Z",
  "lifecycle": "warming"
}
```

Validity is verified against authenticated control data and a clock-skew policy. A revision is ordered within its defined scope; unrelated node clocks do not determine authority. Do not distribute secrets inside endpoint lists.

## Nebula adapter

Nebula owns cluster orchestration and private connectivity. The proposed Aperture adapter needs an idempotent placement operation, capacity reservations, fault-domain and tenant eligibility checks, and reconciliation of desired replicas. Nucleus starts and observes the assigned instance locally. A confidential placement must bind independently verified guest identity to the authorized endpoint. [Nebula platform contract](https://github.com/Parallax-Web-Services/nucleus/blob/3da01eecab8caf2849823f50df1c9ef618ba7197/docs/NEBULA_PLATFORM.md) · [Trusted core and burst capacity](trusted-core-and-burst.md)

Aperture should use an opaque endpoint reference until the transport adapter resolves it. It must validate the peer and authorized site/operation on the receiving side. A private address alone does not authorize cross-site calls. Timeouts and connection failures feed local endpoint eligibility without mutating the authoritative enrollment record.

The verified relay transports Nucleus fabric traffic. Private application delivery needs its own authorized endpoint and a surviving transport path when one relay or ingress fails. [Verified relay path](load-balancing.md)

## Site policy sketch

This sketch illustrates concepts only. Configuration syntax and units must be finalized in code and schema tests.

```yaml
schema: aperture.site-policy.v0-draft
identity:
  tenant_id: tenant-example
  site_id: site-example
runtime:
  profile: laravel-php
  release_id: release-example
compatibility:
  dialect: nginx
  profile: nginx-web-initial
isolation:
  profile: linux-site-v1
availability:
  minimum_ready_replicas: 2
  minimum_failure_domains: 2
scaling:
  maximum_replicas: 8
  capacity_pool: authorized-owned-machines
state:
  binding_set: site-example-state
```

The numeric values are illustrative, not defaults or resource commitments. An infeasible minimum produces a visible unsatisfied policy. It must not be reported as satisfied by two processes on one machine.

## Runtime adapter

Each runtime profile declares artifact preparation, start behavior, readiness, protocol endpoints, writable paths, secret bindings, shutdown/drain behavior and supported execution constraints. Web, queue, scheduler and consumer roles have distinct lifecycle and scaling policies.

Readiness must be specific enough to indicate the application can serve its declared function. Failed readiness cannot trigger an endless restart loop; retries, backoff and failure reporting are bounded.

State bindings reference separately authorized databases, object/file storage, caches and session services. Secret delivery is scoped to the instance. Local artifact caches and runtime caches are keyed to prevent tenant or release confusion.

## Request context

Every dispatch context includes the authenticated tenant/site identity, caller and audience, scoped operation permissions, trace/request identifiers, deployment constraints, remaining deadline and cancellation signal. Stateful operations additionally carry an authority key, validated ownership epoch and operation/idempotency identifier where required.

Across hosts, recompute a local monotonic deadline from an authenticated remaining budget. Do not trust a client's claimed tenant, role, deadline or internal header. Sanitize forwarded identity headers at the public boundary and recreate verified internal context.

## Configuration and status contracts

A compiled revision reports the source dialect, source-file spans, reference server version, active capabilities, unsupported features and content digest. Activation is atomic. A rejected revision leaves the prior valid one available within its existing validity policy.

Status should distinguish desired, admitted, ready, draining and unavailable capacity. Expose reason codes for insufficient authorized capacity, failed sandbox setup, trust expiry, unhealthy dependency and blocked stateful ownership. Owners need to see whether an action is pending or complete.

## Integration acceptance

- Duplicate lifecycle requests produce one instance operation and a stable result.
- Stale or replayed membership cannot replace a newer valid revision.
- Credential rotation does not identify a different workload as the same instance.
- Loss of management permits only policy-authorized continuation, never new authority by assumption.
- Unsupported node isolation features prevent placement.
- Cross-site dispatch is rejected without an explicit authorization path.
- A partitioned former state owner cannot commit writes using an expired or fenced epoch.

See [HMVC and routing](hmvc-and-routing.md), [native isolation](native-isolation.md) and [realtime semantics](realtime-games-and-bidding.md).
