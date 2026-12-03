//! Named application connections to operator-configured state stores.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aerospike::policy::{AdminPolicy, AuthMode};
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde::Deserialize;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tarantool_rs::ExecutorExt;
use tokio::sync::OnceCell;
use tokio::time::timeout;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PING_TIMEOUT: Duration = Duration::from_secs(3);
const POOL_SIZE: u32 = 8;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Config {
    default: Option<String>,
    connections: BTreeMap<String, DriverConfig>,
}

#[derive(Deserialize)]
#[serde(tag = "driver", rename_all = "lowercase", deny_unknown_fields)]
enum DriverConfig {
    Tarantool {
        address: String,
        credentials: Option<Credentials>,
    },
    Picodata {
        url_env: String,
    },
    Aerospike {
        seeds: Vec<String>,
        credentials: Option<Credentials>,
        tls_ca_file: Option<PathBuf>,
    },
    Valkey {
        url_env: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    username: String,
    password_env: String,
}

/// Engine-specific handles preserve each driver's native operations.
pub enum Connection {
    Tarantool(tarantool_rs::Connection),
    Picodata(PgPool),
    Aerospike(aerospike::Client),
    Valkey(ConnectionManager),
}

#[derive(Debug, thiserror::Error)]
pub enum DatabaseError {
    #[error("could not read APERTURE_DATABASE_CONFIG: {0}")]
    ReadConfig(std::io::Error),
    #[error("invalid database configuration at line {line}, column {column}")]
    ParseConfig { line: usize, column: usize },
    #[error(
        "database connection names must be nonempty ASCII letters, digits, underscores, or hyphens"
    )]
    InvalidName,
    #[error("database connection '{0}' is not configured")]
    UnknownConnection(String),
    #[error("no default database connection is configured")]
    NoDefault,
    #[error("database connection '{name}' ({driver}) has {reason}")]
    InvalidOptions {
        name: String,
        driver: &'static str,
        reason: &'static str,
    },
    #[error("database connection '{name}' ({driver}) failed to connect")]
    Connect { name: String, driver: &'static str },
    #[error("database connection '{name}' ({driver}) timed out during {operation}")]
    TimedOut {
        name: String,
        driver: &'static str,
        operation: &'static str,
    },
    #[error("database connection '{name}' ({driver}) failed its health probe")]
    Ping { name: String, driver: &'static str },
}

#[derive(Default)]
pub struct DatabaseManager {
    default: Option<String>,
    connections: BTreeMap<String, Slot>,
}

struct Slot {
    config: DriverConfig,
    connection: OnceCell<Connection>,
}

impl DatabaseManager {
    pub fn from_env() -> Result<Self, DatabaseError> {
        let Some(path) = std::env::var_os("APERTURE_DATABASE_CONFIG") else {
            return Ok(Self::default());
        };
        let config = std::fs::read(path).map_err(DatabaseError::ReadConfig)?;
        Self::from_json(&config)
    }

    pub fn from_json(json: &[u8]) -> Result<Self, DatabaseError> {
        let Config {
            default,
            connections,
        } = serde_json::from_slice(json).map_err(|error| DatabaseError::ParseConfig {
            line: error.line(),
            column: error.column(),
        })?;
        if connections.keys().any(|name| !valid_name(name)) {
            return Err(DatabaseError::InvalidName);
        }
        if let Some(name) = &default
            && !connections.contains_key(name)
        {
            return Err(DatabaseError::UnknownConnection(name.clone()));
        }

        Ok(Self {
            default,
            connections: connections
                .into_iter()
                .map(|(name, config)| {
                    (
                        name,
                        Slot {
                            config,
                            connection: OnceCell::new(),
                        },
                    )
                })
                .collect(),
        })
    }

    pub fn default_name(&self) -> Result<&str, DatabaseError> {
        self.default.as_deref().ok_or(DatabaseError::NoDefault)
    }

    pub async fn default_connection(&self) -> Result<&Connection, DatabaseError> {
        self.connection(self.default_name()?).await
    }

    /// Connect on first use. A failed initialization leaves the slot available for a later call.
    pub async fn connection(&self, name: &str) -> Result<&Connection, DatabaseError> {
        let slot = self
            .connections
            .get(name)
            .ok_or_else(|| DatabaseError::UnknownConnection(name.to_owned()))?;
        let driver = slot.config.driver();
        timeout(
            CONNECT_TIMEOUT,
            slot.connection
                .get_or_try_init(|| slot.config.connect(name)),
        )
        .await
        .map_err(|_| DatabaseError::TimedOut {
            name: name.to_owned(),
            driver,
            operation: "connection",
        })?
    }

    pub async fn ping(&self, name: &str) -> Result<&'static str, DatabaseError> {
        let connection = self.connection(name).await?;
        let driver = connection.driver();
        let healthy = timeout(PING_TIMEOUT, connection.ping())
            .await
            .map_err(|_| DatabaseError::TimedOut {
                name: name.to_owned(),
                driver,
                operation: "health probe",
            })?;
        if healthy {
            Ok(driver)
        } else {
            Err(DatabaseError::Ping {
                name: name.to_owned(),
                driver,
            })
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

impl DriverConfig {
    fn driver(&self) -> &'static str {
        match self {
            Self::Tarantool { .. } => "tarantool",
            Self::Picodata { .. } => "picodata",
            Self::Aerospike { .. } => "aerospike",
            Self::Valkey { .. } => "valkey",
        }
    }

    async fn connect(&self, name: &str) -> Result<Connection, DatabaseError> {
        let driver = self.driver();
        let invalid = |reason| DatabaseError::InvalidOptions {
            name: name.to_owned(),
            driver,
            reason,
        };
        let failed = || DatabaseError::Connect {
            name: name.to_owned(),
            driver,
        };
        let secret = |variable: &str| {
            std::env::var(variable)
                .ok()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| invalid("a missing or empty environment value"))
        };

        match self {
            Self::Tarantool {
                address,
                credentials,
            } => {
                if address.is_empty() {
                    return Err(invalid("an empty address"));
                }
                let mut builder = tarantool_rs::Connection::builder();
                builder.timeout(PING_TIMEOUT);
                if let Some(credentials) = credentials {
                    let password = secret(&credentials.password_env)?;
                    builder.auth(&credentials.username, password.as_str());
                }
                builder
                    .build(address.clone())
                    .await
                    .map(Connection::Tarantool)
                    .map_err(|_| failed())
            }
            Self::Picodata { url_env } => {
                let url = secret(url_env)?;
                if !(url.starts_with("postgres://") || url.starts_with("postgresql://")) {
                    return Err(invalid("an invalid PostgreSQL URL"));
                }
                let options = url
                    .parse::<PgConnectOptions>()
                    .map_err(|_| invalid("an invalid PostgreSQL URL"))?;
                PgPoolOptions::new()
                    .max_connections(POOL_SIZE)
                    .acquire_timeout(CONNECT_TIMEOUT)
                    .connect_with(options)
                    .await
                    .map(Connection::Picodata)
                    .map_err(|_| failed())
            }
            Self::Aerospike {
                seeds,
                credentials,
                tls_ca_file,
            } => {
                if seeds.is_empty() || seeds.iter().any(|seed| seed.trim().is_empty()) {
                    return Err(invalid("an empty seed list or address"));
                }
                let mut policy = aerospike::ClientPolicy {
                    max_conns_per_node: POOL_SIZE as usize,
                    opening_connection_threshold: POOL_SIZE as usize,
                    ..Default::default()
                };
                if let Some(credentials) = credentials {
                    policy.auth_mode = AuthMode::Internal(
                        credentials.username.clone(),
                        secret(&credentials.password_env)?,
                    );
                }
                if let Some(path) = tls_ca_file {
                    let certificates: Vec<_> = CertificateDer::pem_file_iter(path)
                        .and_then(Iterator::collect)
                        .map_err(|_| invalid("an unreadable or invalid TLS CA file"))?;
                    let mut roots = rustls::RootCertStore::empty();
                    for certificate in certificates {
                        roots
                            .add(certificate)
                            .map_err(|_| invalid("an invalid TLS CA certificate"))?;
                    }
                    if roots.is_empty() {
                        return Err(invalid("an empty TLS CA file"));
                    }
                    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
                        rustls::crypto::ring::default_provider(),
                    ))
                    .with_safe_default_protocol_versions()
                    .map_err(|_| invalid("an unsupported TLS policy"))?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                    policy.tls_policy = Some(aerospike::TlsPolicy::new(Arc::new(tls)));
                }
                aerospike::Client::new(&policy, &seeds.join(","))
                    .await
                    .map(Connection::Aerospike)
                    .map_err(|_| failed())
            }
            Self::Valkey { url_env } => {
                let url = secret(url_env)?;
                if !(url.starts_with("redis://") || url.starts_with("rediss://"))
                    || url.contains('#')
                {
                    return Err(invalid("an invalid Redis protocol URL"));
                }
                let client = redis::Client::open(url)
                    .map_err(|_| invalid("an invalid Redis protocol URL"))?;
                let config = ConnectionManagerConfig::new()
                    .set_number_of_retries(1)
                    .set_connection_timeout(Some(PING_TIMEOUT))
                    .set_response_timeout(Some(PING_TIMEOUT))
                    .set_concurrency_limit(64);
                ConnectionManager::new_with_config(client, config)
                    .await
                    .map(Connection::Valkey)
                    .map_err(|_| failed())
            }
        }
    }
}

impl Connection {
    pub fn driver(&self) -> &'static str {
        match self {
            Self::Tarantool(_) => "tarantool",
            Self::Picodata(_) => "picodata",
            Self::Aerospike(_) => "aerospike",
            Self::Valkey(_) => "valkey",
        }
    }

    async fn ping(&self) -> bool {
        match self {
            Self::Tarantool(connection) => connection.ping().await.is_ok(),
            Self::Picodata(pool) => sqlx::raw_sql("SELECT 1").execute(pool).await.is_ok(),
            Self::Aerospike(client) => client
                .info(&AdminPolicy::default(), &["build"])
                .await
                .is_ok_and(|fields| fields.contains_key("build")),
            Self::Valkey(connection) => redis::cmd("PING")
                .query_async::<String>(&mut connection.clone())
                .await
                .is_ok_and(|response| response == "PONG"),
        }
    }
}
