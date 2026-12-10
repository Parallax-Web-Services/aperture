//! Operator-controlled, bounded gateway limits. Defaults preserve the M0 profile.
use std::env::{self, VarError};
use std::io;
use std::sync::OnceLock;
use std::time::Duration;

pub const PHP_BODY_BYTES: usize = 1024 * 1024;
static LIMITS: OnceLock<Limits> = OnceLock::new();

pub struct Limits {
    pub body_bytes: usize,
    pub connections: usize,
    pub streams: u32,
    pub header_bytes: u32,
    pub handshake: Duration,
    pub headers: Duration,
    pub lifetime: Duration,
    pub idle: Duration,
    pub drain: Duration,
    pub upstream_connect: Duration,
    pub upstream_response: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            body_bytes: 1024 * 1024,
            connections: 32,
            streams: 16,
            header_bytes: 32 * 1024,
            handshake: Duration::from_secs(5),
            headers: Duration::from_secs(5),
            lifetime: Duration::from_secs(15),
            idle: Duration::from_secs(15),
            drain: Duration::from_secs(15),
            upstream_connect: Duration::from_secs(3),
            upstream_response: Duration::from_secs(3),
        }
    }
}

fn number(name: &str, default: u64, min: u64, max: u64) -> io::Result<u64> {
    match env::var(name) {
        Err(VarError::NotPresent) => Ok(default),
        Ok(value) => value.parse::<u64>().ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput,
                format!("{name} must be an integer from {min} through {max}"))),
        Err(VarError::NotUnicode(_)) => Err(io::Error::new(io::ErrorKind::InvalidInput,
            format!("{name} must be valid UTF-8"))),
    }
}

pub fn configure() -> io::Result<()> {
    let d = Limits::default();
    let lifetime = number("APERTURE_CONNECTION_TIMEOUT_SECS", d.lifetime.as_secs(), 1, 86400)?;
    let limits = Limits {
        body_bytes: number("APERTURE_MAX_BODY_BYTES", d.body_bytes as u64, 1, 1 << 30)? as usize,
        connections: number("APERTURE_MAX_CONNECTIONS", d.connections as u64, 1, 1024)? as usize,
        streams: number("APERTURE_MAX_STREAMS", u64::from(d.streams), 1, 128)? as u32,
        header_bytes: number("APERTURE_MAX_HEADER_BYTES", u64::from(d.header_bytes), 8192, 262144)? as u32,
        handshake: Duration::from_secs(number("APERTURE_HANDSHAKE_TIMEOUT_SECS", d.handshake.as_secs(), 1, 120)?),
        headers: Duration::from_secs(number("APERTURE_HEADER_TIMEOUT_SECS", d.headers.as_secs(), 1, 120)?),
        lifetime: Duration::from_secs(lifetime),
        idle: Duration::from_secs(number("APERTURE_REQUEST_IDLE_TIMEOUT_SECS", lifetime, 1, 86400)?),
        drain: Duration::from_secs(number("APERTURE_DRAIN_TIMEOUT_SECS", d.drain.as_secs(), 1, 3600)?),
        upstream_connect: Duration::from_secs(number("APERTURE_UPSTREAM_CONNECT_TIMEOUT_SECS", d.upstream_connect.as_secs(), 1, 120)?),
        upstream_response: Duration::from_secs(number("APERTURE_UPSTREAM_RESPONSE_TIMEOUT_SECS", d.upstream_response.as_secs(), 1, 3600)?),
    };
    LIMITS.set(limits).map_err(|_| io::Error::other("gateway limits already initialized"))
}

pub fn get() -> &'static Limits {
    LIMITS.get_or_init(Limits::default)
}


#[derive(Clone, Copy)]
pub struct RequestTimeouts {
    pub connect: Duration,
    pub response: Duration,
    pub request: Duration,
    pub idle: Duration,
}

impl Default for RequestTimeouts {
    fn default() -> Self {
        let limits = get();
        Self {
            connect: limits.upstream_connect,
            response: limits.upstream_response,
            request: limits.lifetime,
            idle: limits.idle,
        }
    }
}

/// Optional named-site limits may tighten, but never exceed, gateway ceilings.
#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SiteTimeouts {
    pub upstream_connect_secs: Option<u64>,
    pub upstream_response_secs: Option<u64>,
    pub request_lifetime_secs: Option<u64>,
    pub idle_secs: Option<u64>,
}

impl SiteTimeouts {
    pub fn resolve(&self) -> io::Result<RequestTimeouts> {
        fn bounded(name: &str, value: Option<u64>, ceiling: Duration) -> io::Result<Duration> {
            match value {
                None => Ok(ceiling),
                Some(n) if n > 0 && n <= ceiling.as_secs() => Ok(Duration::from_secs(n)),
                _ => Err(io::Error::new(io::ErrorKind::InvalidInput,
                    format!("{name} must be positive and no greater than {} seconds", ceiling.as_secs()))),
            }
        }
        let global = RequestTimeouts::default();
        Ok(RequestTimeouts {
            connect: bounded("upstream_connect_secs", self.upstream_connect_secs, global.connect)?,
            response: bounded("upstream_response_secs", self.upstream_response_secs, global.response)?,
            request: bounded("request_lifetime_secs", self.request_lifetime_secs, global.request)?,
            idle: bounded("idle_secs", self.idle_secs, global.idle)?,
        })
    }
}
