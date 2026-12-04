# Working on Aperture

## Project identity

Aperture is Parallax's distributed web server. Preserve the Apache → Aperture naming and the product direction in [README.md](README.md). Laravel Rust means the Rust framework, not an assumed PHP control application paired with an unrelated Rust service.

Nebula is **Parallax's cluster orchestration and private connectivity layer**. Do not substitute the unrelated Slack-origin project based on the shared name. Nucleus is the per-device execution engine for membership, inventory and local workload lifecycle. Verify their actual repositories and APIs before implementing an adapter.

## Start here

1. Read the [architecture](docs/architecture.md), [decisions](docs/decisions.md) and [implementation plan](docs/implementation-plan.md).
2. Inspect the repository, current branch and existing build/toolchain files. This documentation tranche does not establish that any executable code exists.
3. Choose one implementation work package with a clear acceptance boundary. Reuse existing project conventions where present.
4. Report what changed, what was demonstrated and what remains unsupported.

## Engineering boundaries

- Keep site identities, deployment versions, instances and physical nodes distinct.
- Every tenant workload runs in its own site sandbox. Tenant PHP, Go or Rust code must never become a plugin inside the shared gateway process.
- Use the raw streaming request layer for compatible serving and proxying. Framework form processing, sessions and CSRF middleware belong only on endpoints that intentionally need them.
- Preserve the configuration dialect and source locations through parsing, semantic validation and execution.
- Reject active unsupported directives and unavailable isolation requirements. Do not silently weaken them to make a demo pass.
- Treat control-plane membership as authorization input and readiness as a live observation. Neither alone proves an endpoint is usable.
- Keep current traffic independent of synchronous control-plane calls while honoring trust expiry and revocation.
- Bound request bodies, queues, child calls, retries, connection counts and drain deadlines.
- Never retry an ambiguous write as though a timeout proved it did not execute.
- Keep stateful ownership fencing in the authority that accepts writes. A routing flag alone cannot prevent an old owner from writing.
- Make containers optional. Do not introduce Kubernetes, a sidecar mesh or additional always-on services without demonstrating the requirement.

## Sources and examples

Draft schemas in the docs are proposals, not existing APIs. Do not present an invented command as runnable. Verify framework versions and integration entry points against local code and official sources, then pin the chosen versions.

Use Markdown and Mermaid for documentation diagrams. Keep diagrams compact, avoid generated imagery, and retain relative links so the documentation works in the repository.

## Validation

Use [testing and acceptance](docs/testing-and-acceptance.md) to select tests that address a concrete compatibility, isolation or failure risk. A configuration parser test does not substitute for differential behavior tests. A process restart does not prove machine-level high availability.

Documentation-only changes need structural and consistency checks; they do not need unrelated application tests. Record unrun or unavailable checks honestly.

## Scope and operations

After each completed round that changes Aperture, commit and push that round's changes to the current branch's upstream. Follow any explicit request to keep a round local.

Carry out authorized repository work, local builds and isolated tests without repeatedly requesting confirmation. Do not interpret a documentation or code task as authority to repoint live domains, replace running web servers, provision paid capacity or send messages to others. Use the authorization already established in the current task when it covers those actions.
