# Native database connectivity and resilient in-memory state

Aperture's Laravel Rust application exposes Valkey for caching and coordination, YugabyteDB for distributed SQL, FoundationDB for distributed transactions, and Aerospike for hyperscale NoSQL records. Resilient in-memory storage is a workload goal. Each engine has its own storage model, commit semantics, and recovery requirements. Nucleus supplies compute membership and workload lifecycle, and Nebula supplies private connectivity. [Architecture](architecture.md) · [Engine selection and provenance](software-provenance.md)

## Configure named connections

Set `APERTURE_DATABASE_CONFIG` to an operator-managed JSON file. The default is optional. Names can contain ASCII letters, digits, underscores, and hyphens. URLs and passwords come from the environment variables named in the file. With the setting unset, the HTTP listeners can start independently. The four-driver example requires the FoundationDB build described below.

```json
{
  "default": "orders",
  "connections": {
    "orders": {"driver": "yugabytedb", "url_env": "YUGABYTE_URL"},
    "ledger": {"driver": "foundationdb", "cluster_file": "/etc/aperture/ledger.cluster"},
    "players": {"driver": "aerospike", "seeds": ["127.0.0.1:3000"]},
    "sessions": {"driver": "valkey", "url_env": "VALKEY_URL"}
  }
}
```

| Driver | Native client | Connection settings |
| --- | --- | --- |
| YugabyteDB | SQLx 0.9.0 (MIT or Apache-2.0), PostgreSQL wire protocol | `url_env` names a `postgres://` or `postgresql://` URL for a YSQL endpoint. Use `sslmode=verify-full` and a trusted CA for TLS deployments. The pool allows eight connections per name. [YugabyteDB YSQL](https://docs.yugabyte.com/stable/api/ysql/) · [SQLx options](https://docs.rs/sqlx/0.9.0/sqlx/postgres/struct.PgConnectOptions.html) |
| FoundationDB | Community Rust binding over Apple's native 7.4 C API | `cluster_file` is the operator's FoundationDB cluster file containing its identity and coordinators. Point each name at the intended cluster. The client requests a read version for the live health probe. [Cluster files](https://apple.github.io/foundationdb/administration.html#cluster-file) · [Binding revision](https://github.com/foundationdb-rs/foundationdb-rs/tree/c5076331d5e535d74f9f493bcad62671097532ff) |
| Aerospike | Aerospike Rust client 3.0.0 (Apache-2.0) | `seeds` lists cluster endpoints. Optional `credentials` select internal authentication. Set `tls_ca_file` and use `host:tls-name:port` seeds for certificate-verified TLS. [Aerospike Rust client](https://aerospike.com/docs/develop/client/rust/) |
| Valkey | redis-rs 1.7.0 (BSD-3-Clause), RESP | `url_env` names a `redis://` or `rediss://` URL for a reachable server endpoint. [Valkey protocol](https://valkey.io/topics/protocol/) · [redis-rs connection manager](https://docs.rs/redis/1.7.0/redis/aio/struct.ConnectionManager.html) |

Resolve `aperture::database::DatabaseManager` through Laravel Rust's service container. Use `default_connection().await` or `connection("ledger").await`. Aperture initializes a named client on first use and reuses it. Each `Connection` variant exposes the native driver. FoundationDB transactions default to a five-second timeout and zero retries through the native error handler. Applications must resolve an ambiguous commit by operation ID before resubmitting a mutation.

### Build and probe

The standard build includes Valkey, YugabyteDB, and Aerospike. For a configuration containing `foundationdb`, install libclang for the build and Apple's FoundationDB 7.4.8 client package for linking and runtime. The Rust binding includes the 7.4 API headers and manages one client network thread per process. A build missing the feature rejects an active FoundationDB configuration at startup. [FoundationDB client packages](https://github.com/apple/foundationdb/releases/tag/7.4.8)

Use the [installed CLI](cli.md) to check the default connection or a named connection.

```sh
aperture db:ping
aperture db:ping ledger
```

For FoundationDB only, build the optional driver from the repository root. Run these probes in the same shell so they use your new executable.

```sh
cargo build --locked --features foundationdb
export PATH="$PWD/target/debug:$PATH"
aperture db:ping
```

`db:ping` performs a live read-only probe and exits nonzero on failure. The existing HTTP `/healthz` endpoint reports Laravel's boot state, so a database probe does not sit on the streaming request path. Database connections are supplied by the operator and stay outside public request handling.

After the four-driver build, run the optional Docker fixture suite against disposable databases on loopback.

```sh
python3 tests/database_fixtures.py
```

### Migrating retired connections

Configurations using `tarantool` or `picodata` fail validation. To move a workload, create a new named connection, migrate its schema or key layout and data, then verify transaction behavior and reads before switching the application's default. Changing the driver name alone cannot migrate data or stored procedures. [Decision record](software-provenance.md#aperture-engine-decisions)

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

The single-node suite exercised the console probe on all four engines. It committed a parameterized YSQL write and read it back on YugabyteDB 2026.1.3.1-b6. FoundationDB 7.4.8 accepted a transaction and rejected a conflicting transaction that had read the old value. After the server stopped, its live probe exited with an error within the test deadline. Aerospike Community Edition 8.0.0 and Valkey 9.1.2 each passed a native write and read. The fixtures pin their image digests. [Fixture setup](../tests/database_fixtures.py) · [Transaction checks](../tests/database_connections.rs)

Qualify production policies with a tenant-scoped session fixture and an order or bid fixture on independent hosts. Kill a gateway, a database process, and a voting host separately. Partition the prior owner from the required quorum and verify that it can no longer commit mutations. Lose an acknowledgement after commit and retry the same operation through a surviving gateway. Then stop all in-memory replicas and restore from durable recovery data. Publish recovery time, acknowledged state loss, and p95 and p99 latency under the declared load. See [testing and acceptance](testing-and-acceptance.md).
