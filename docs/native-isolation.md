# Native site isolation

Status: accepted product requirement; implementation mechanisms below are proposed.

Date: 2026-12-03

The [load-balancing demo](load-balancing.md#run-the-fabric-demo) exercises two synthetic HTTP workers in separate Linux namespaces. Each worker checks its own read-only release, writable scratch, and sibling-file exclusion. The production admission and resource controls below remain design requirements.

The fixed [static site worker](static-sites.md) grants one immutable public directory by file descriptor, a loopback listener, and the worker's own runtime libraries. Its file opens enforce the document-root boundary in the kernel. The acceptance fixture checks sibling-file exclusion and verifies which release continues serving after a directory replacement.

## Purpose

Every site instance runs inside an operating-system-enforced sandbox. This includes static sites, Laravel Rust and Go executables, PHP applications, WordPress, Magento, background workers, and application-owned WebSocket handlers. Scaling a site creates another isolated instance with the same policy.

Aperture's shared gateway contains platform code only. Tenant code, including native Rust libraries, must not be loaded into that gateway. Rust memory safety helps implementation quality; the site boundary is enforced separately by the operating system.

Linux is the proposed first supported sandbox backend. Docker and Kubernetes are not required interfaces. Other platforms must implement and pass the same isolation contract before they can host sites.

## Responsibility boundary

| Component | Responsibility |
| --- | --- |
| Positronic Control Plane | Express site policy, authorized resources, and permitted capabilities. |
| Nucleus | Enroll machines, report local capacity and enforce the local instance lifecycle. |
| Privileged sandbox launcher | Perform a narrow, validated set of host operations needed to establish isolation. |
| Aperture gateway | Route authorized traffic to ready instances; enforce connection and request budgets. |
| Site sandbox | Execute the site's processes and serve its files using only granted resources. |
| Nebula | Place authorized workloads, reconcile capacity and carry private traffic between machines. |

The gateway and application workers run without host administration privileges. A compromise of the public request handler must not expose an arbitrary command-execution interface to the launcher.

The launcher accepts a versioned workload specification, validates identity and allowed mounts, creates the boundary, and then starts a specified executable. It does not accept arbitrary host shell commands. Its protocol is proposed and must be reconciled with the existing Nucleus implementation; see [integration contracts](integration-contracts.md).

## Sandbox contract

| Boundary | Required behavior |
| --- | --- |
| Identity | Distinct site identity and instance identity; processes receive an explicitly assigned OS identity. |
| Filesystem | A restricted root, immutable release content where possible, and named writable mounts. Host paths and other sites' roots remain inaccessible. |
| Processes | Tenant processes cannot inspect, signal, or trace another site's processes. All descendants remain within the instance's resource boundary. |
| Resources | Enforce CPU, memory, process-count, storage, and connection budgets. Record limit violations per site. |
| Network | Explicit ingress and egress rules, including private services, DNS, and metadata endpoints. |
| Secrets | Deliver only the credentials this site needs. Keep them out of shared logs, public configuration output, and process arguments. |
| Privileges | Drop unnecessary capabilities, prohibit privilege escalation, and restrict system calls according to a tested runtime profile. |
| Administration | Keep provisioning, debugging, and host management endpoints separate from public application routes. |

Linux cgroups organize processes and constrain resource distribution. The proposed backend combines them with process and filesystem isolation. Systemd exposes relevant execution controls, including restricted roots and private namespaces, and is a candidate supervisor rather than a mandatory new orchestration service. [Kernel cgroup documentation](https://docs.kernel.org/admin-guide/cgroup-v2.html); [systemd execution controls](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html).

The implementation must probe the actual machine's capabilities. Unsupported required controls are admission failures. It must never launch a site with weaker isolation because a kernel option, namespace, permission, or resource controller is missing.

## Lifecycle

```mermaid
stateDiagram-v2
    direction TB
    [*] --> Validating
    Validating --> Rejected: Invalid policy or missing capability
    Validating --> Prepared: Boundary and grants established
    Prepared --> Starting: Start site executable
    Starting --> Ready: Health and readiness pass
    Starting --> Stopped: Startup fails
    Ready --> Draining: Stop admitting new work
    Ready --> Stopped: Fatal failure
    Draining --> Stopped: Work completes or drain limit expires
    Stopped --> [*]
    Rejected --> [*]
```

Isolation is established before any tenant-controlled startup hook runs. An instance is published as eligible only after the launcher confirms its policy and application readiness passes. A stopped instance loses routing eligibility and its ephemeral credentials and resources are cleaned up. Persistent volumes follow the site's retention policy, not the lifetime of a process.

## Files, static sites, and compatibility

Static delivery uses a restricted file responder inside the site's boundary. Request paths, symlinks, aliases, encoded traversal attempts, directory indexes, and writable uploads must not escape the granted root. Access decisions must remain valid between validation and file opening; a preceding string-prefix check is insufficient.

Read `.htaccess` and other site-owned configuration under the same filesystem restrictions. Configuration processing must not allow a tenant to read arbitrary host includes, load native code into the gateway, mount host paths, or write privileged logs. Keep source locations in diagnostics without revealing other tenants' configuration or secrets.

The [compatibility layer](configuration-compatibility.md) must distinguish a supported directive from a directive prohibited by isolation policy. A prohibited directive prevents activation with an actionable explanation. It is not silently ignored or permitted to weaken the sandbox.

## Runtime and application state

An instance may contain several cooperating processes belonging to one site, such as a file responder and PHP workers. Scheduled jobs and queue consumers can use separate instance roles with their own limits. They retain the same site identity and explicitly scoped grants.

Runtime versions and extensions are deployment inputs. A site's PHP extension or application binary must not modify another site's runtime installation. Release artifacts are versioned; writable uploads, sessions, and durable data are declared separately. See [runtime support](runtime-support.md).

HMVC calls inside one sandbox may use direct execution. Calls across sandbox boundaries use authenticated IPC or Nebula transport, scoped application authorization, deadlines, and bounded payloads. A shared machine never implies shared tenant authority.

## Acceptance criteria

| Check | Required result |
| --- | --- |
| Site-to-site access | A compromised test site cannot read another site's files or secrets, inspect its processes, or access ungranted service endpoints. |
| Static traversal | Traversal and symlink mutation tests cannot open files outside the site's granted roots. |
| Resource exhaustion | Memory, CPU, process, disk, and connection pressure are contained and attributed; neighboring sites retain their reserved capacity. |
| Failed setup | No tenant code executes when any required isolation step fails. |
| Lifecycle cleanup | Crashes and partial startup failures leave no routable orphan, reusable secret, or uncontrolled descendant process. |
| Policy enforcement | A configuration change cannot expand privileges beyond the site's authorized policy. |

These tests define the initial boundary; they do not establish immunity from kernel vulnerabilities. Native sandboxes share a host kernel. The proposed confidential VM profile protects private execution on eligible owner-controlled devices and requires independent attestation before key release. [Mixed-trust deployment](trusted-core-and-burst.md)

Related: [architecture](architecture.md), [HA and autoscaling](high-availability-and-autoscaling.md), [testing](testing-and-acceptance.md), [decisions](decisions.md).
