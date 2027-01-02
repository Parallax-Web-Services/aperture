mod compression;
mod fabric;
mod fastcgi;
mod idle;
pub(super) mod origin;
pub(super) mod readiness;
pub(super) mod reload;
mod status;
mod upstream;
mod websocket;
pub(super) mod worker;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use http_body::Body as HttpBody;
use http_body_util::{BodyExt, Limited};
use laravel::axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderName, HeaderValue, StatusCode, Uri, Version, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::limits::{RequestTimeouts, SiteTimeouts};
use upstream::{Failure, Target};

const MAX_SERVERS: usize = 32;
const PROBE_INTERVAL: Duration = Duration::from_secs(1);
const READY_TTL: Duration = Duration::from_secs(6);
const RECENT: usize = 32;

pub(crate) fn read_settings_file(
    path: &Path,
    limit: u64,
    description: &str,
) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(format!(
            "{description} must be a regular file"
        )));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other(format!(
            "{description} exceeds {limit} bytes"
        )));
    }
    Ok(bytes)
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    RoundRobin,
    LeastConnections,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    mode: Mode,
    #[serde(default = "default_limit")]
    max_in_flight_per_backend: usize,
    nucleus: Option<fabric::Config>,
    #[serde(default)]
    site_body_limits: BTreeMap<String, usize>,
    #[serde(default)]
    site_timeouts: BTreeMap<String, SiteTimeouts>,
    backends: Vec<BackendConfig>,
}
fn default_limit() -> usize {
    8
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackendConfig {
    name: String,
    site: Option<String>,
    address: Option<SocketAddr>,
    php_fpm_socket: Option<PathBuf>,
    application_host: Option<String>,
    tls: Option<upstream::BackendTls>,
    #[serde(default)]
    websocket: bool,
    #[serde(default)]
    compress_public: bool,
    #[serde(default = "health_path")]
    health_path: String,
    node_id: Option<String>,
}
fn health_path() -> String {
    "/healthz".into()
}

struct Backend {
    name: String,
    site: Option<String>,
    target: BackendTarget,
    address: String,
    probe: Uri,
    application_host: Option<HeaderValue>,
    websocket: bool,
    compress_public: bool,
    node: Option<String>,
}

enum BackendTarget {
    Http(Target),
    Php(fastcgi::Endpoint),
}

impl Backend {
    fn same_assignment(&self, other: &Self) -> bool {
        self.name == other.name
            && self.site == other.site
            && self.node == other.node
            && self.application_host == other.application_host
            && match (&self.target, &other.target) {
                (BackendTarget::Http(a), BackendTarget::Http(b)) => a.same_endpoint(b),
                (BackendTarget::Php(a), BackendTarget::Php(b)) => a.path() == b.path(),
                _ => false,
            }
    }
}

impl BackendTarget {
    fn address(&self) -> String {
        match self {
            Self::Http(target) => target.address.to_string(),
            Self::Php(endpoint) => format!("unix:{}", endpoint.path().display()),
        }
    }

    async fn send(
        &self,
        mut req: Request,
        host: Option<HeaderValue>,
        timeouts: RequestTimeouts,
    ) -> Result<Response, Failure> {
        match self {
            Self::Http(target) => {
                *req.uri_mut() = Uri::from(
                    req.uri()
                        .path_and_query()
                        .cloned()
                        .ok_or("missing request path")?,
                );
                *req.version_mut() = Version::HTTP_11;
                req.extensions_mut().clear();
                Ok(target
                    .send_with_host(req, host, timeouts)
                    .await?
                    .map(Body::new))
            }
            Self::Php(endpoint) => endpoint.send(req, timeouts).await,
        }
    }

    async fn ready(&self, path: &Uri, host: Option<HeaderValue>) -> bool {
        let probe = Request::get(path.clone()).body(Body::empty()).unwrap();
        let Ok(Ok(reply)) = tokio::time::timeout(
            upstream::IO_TIMEOUT,
            self.send(probe, host, RequestTimeouts::default()),
        )
        .await
        else {
            return false;
        };
        if !reply.status().is_success() {
            return false;
        }
        match self {
            Self::Http(_) => true,
            Self::Php(_) => tokio::time::timeout(
                upstream::IO_TIMEOUT,
                Limited::new(reply.into_body(), 8192).collect(),
            )
            .await
            .is_ok_and(|result| result.is_ok()),
        }
    }
}

#[derive(Default)]
struct Counters {
    /// Odd revisions hold this worker out of routing until the matching resume.
    admission_revision: u64,
    checked: Option<(Instant, bool)>,
    active: usize,
    answered: u64,
    completed: u64,
    failed: u64,
    interrupted: u64,
    bytes: u64,
    last: Option<(u16, Instant)>,
}
#[derive(Clone, Serialize)]
struct Activity {
    id: u64,
    backend: String,
    method: String,
    path: String,
    protocol: String,
    #[serde(skip)]
    started: Instant,
    milliseconds: u64,
    status: Option<u16>,
    outcome: &'static str,
}
struct Traffic {
    routes: Arc<Routing>,
    generation: u64,
    previous: Option<(u64, Arc<[u8]>)>,
    reload_error: Option<String>,
    servers: HashMap<String, Counters>,
    endpoint_active: HashMap<String, EndpointUse>,
    next: usize,
    received: u64,
    in_flight: usize,
    body_bytes: u64,
    requests: u64,
    rejected: u64,
    active: BTreeMap<u64, Activity>,
    recent: VecDeque<Activity>,
    fabric: Option<fabric::Snapshot>,
    leases: HashMap<String, watch::Sender<Option<Instant>>>,
    authority_epoch: u64,
    fabric_high_water: u64,
}

impl Traffic {
    fn lease(&mut self, node: &str) -> Arc<Membership> {
        let until = self
            .fabric
            .as_ref()
            .and_then(|view| view.valid_until(node))
            .expect("only online members are admitted");
        let sender = self
            .leases
            .entry(node.to_owned())
            .or_insert_with(|| watch::channel(Some(until)).0);
        Arc::new(Membership(sender.subscribe()))
    }

    fn update_fabric(&mut self, view: Option<fabric::Snapshot>, new_authority: bool) {
        let now = Instant::now();
        self.leases.retain(|node, sender| {
            if sender.receiver_count() == 0 {
                return false;
            }
            // An expired or revoked lease stays closed even if this node is readmitted
            // before the task serving an old request gets another turn on the executor.
            let until = if !new_authority && sender.borrow().is_some_and(|old| old > now) {
                view.as_ref()
                    .and_then(|v| v.valid_until(node))
                    .filter(|t| *t > now)
            } else {
                None
            };
            sender.send_replace(until);
            until.is_some()
        });
        self.fabric = view;
    }
}

struct EndpointUse {
    site: Option<String>,
    active: usize,
}

pub struct Balancer {
    started: Instant,
    config_path: Option<PathBuf>,
    management: tokio::sync::Mutex<()>,
    traffic: Mutex<Traffic>,
}

struct Routing {
    bytes: Arc<[u8]>,
    mode: Mode,
    limit: usize,
    backends: Vec<Backend>,
    site_body_limits: BTreeMap<String, usize>,
    default_timeouts: RequestTimeouts,
    site_timeouts: BTreeMap<String, RequestTimeouts>,
    source: Option<fabric::Source>,
}

impl Routing {
    fn same_authority(&self, other: &Self) -> bool {
        match (&self.source, &other.source) {
            (Some(a), Some(b)) => a.same_authority(b),
            (None, None) => true,
            _ => false,
        }
    }

    fn parse(bytes: Option<Arc<[u8]>>) -> Result<Self, Failure> {
        let config = bytes
            .as_deref()
            .map(serde_json::from_slice::<Config>)
            .transpose()?;
        let enabled = config.is_some();
        let config = config.unwrap_or(Config {
            mode: Mode::default(),
            max_in_flight_per_backend: default_limit(),
            nucleus: None,
            site_body_limits: BTreeMap::new(),
            site_timeouts: BTreeMap::new(),
            backends: Vec::new(),
        });
        if (enabled && config.backends.is_empty())
            || config.backends.len() > MAX_SERVERS
            || !(1..=64).contains(&config.max_in_flight_per_backend)
        {
            return Err(
                "configure 1 to 32 backends and a per-backend concurrency limit from 1 to 64"
                    .into(),
            );
        }
        let source = config.nucleus.map(fabric::Source::new).transpose()?;
        let mut names = HashSet::new();
        let mut addresses = HashSet::new();
        let mut backends = Vec::new();
        for entry in config.backends {
            let application_host = match entry.application_host {
                None => None,
                Some(host) if entry.site.is_some() && entry.address.is_some() => {
                    let name = crate::vhost::hostname(&host)
                        .ok_or("application_host must be an exact DNS hostname")?;
                    Some(HeaderValue::from_str(&name)?)
                }
                Some(_) => return Err("application_host requires a named HTTP site backend".into()),
            };
            let target = match (entry.address, entry.php_fpm_socket, entry.tls) {
                (Some(address), None, tls) => BackendTarget::Http(Target::new(address, tls)?),
                (None, Some(path), None) => BackendTarget::Php(fastcgi::Endpoint::new(path)?),
                _ => return Err("configure one HTTP address or one local PHP-FPM socket per backend; TLS applies to HTTP addresses".into()),
            };
            if entry.websocket && !matches!(&target, BackendTarget::Http(_)) {
                return Err("websocket requires an HTTP backend".into());
            }
            if let Some(site) = &entry.site
                && (!crate::vhost::valid_site(site)
                    || std::env::var_os("APERTURE_VHOST_DIR").is_none())
            {
                return Err("a site backend needs a valid site ID and APERTURE_VHOST_DIR".into());
            }
            let address = target.address();
            if entry.name.is_empty()
                || entry.name.len() > 64
                || !entry
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                || !names.insert(entry.name.clone())
                || !addresses.insert(address.clone())
            {
                return Err("invalid or duplicate backend name or address".into());
            }
            if source.is_some() != entry.node_id.is_some()
                || entry
                    .node_id
                    .as_deref()
                    .is_some_and(|s| !fabric::valid_id(s))
            {
                return Err("each fabric backend needs a pinned Nucleus node ID".into());
            }
            let probe: Uri = entry.health_path.parse()?;
            if !entry.health_path.starts_with('/')
                || entry.health_path.starts_with("//")
                || probe.authority().is_some()
                || probe.query().is_some()
            {
                return Err("backend health_path must be an absolute path without a query".into());
            }
            backends.push(Backend {
                name: entry.name,
                site: entry.site,
                address,
                target,
                probe,
                application_host,
                websocket: entry.websocket,
                compress_public: entry.compress_public,
                node: entry.node_id,
            });
        }
        for (site, &limit) in &config.site_body_limits {
            let mut matching = backends
                .iter()
                .filter(|b| b.site.as_deref() == Some(site.as_str()))
                .peekable();
            if matching.peek().is_none() || limit == 0 || limit > crate::limits::get().body_bytes {
                return Err(format!("invalid body limit for site {site}: declare an existing site and a positive limit within APERTURE_MAX_BODY_BYTES").into());
            }
            if limit > crate::limits::PHP_BODY_BYTES
                && matching.any(|b| matches!(&b.target, BackendTarget::Php(_)))
            {
                return Err(format!("site {site} uses the bounded PHP-FPM profile; its body limit cannot exceed 1 MiB").into());
            }
        }
        let mut site_timeouts = BTreeMap::new();
        for (site, limits) in config.site_timeouts {
            if !backends
                .iter()
                .any(|b| b.site.as_deref() == Some(site.as_str()))
            {
                return Err(format!("site_timeouts references unknown site {site}").into());
            }
            site_timeouts.insert(site, limits.resolve()?);
        }
        Ok(Self {
            bytes: bytes.unwrap_or_default(),
            mode: config.mode,
            limit: config.max_in_flight_per_backend,
            site_body_limits: config.site_body_limits,
            default_timeouts: RequestTimeouts::default(),
            site_timeouts,
            backends,
            source,
        })
    }

    fn body_limit(&self, site: Option<&str>) -> usize {
        let limit = site
            .and_then(|s| self.site_body_limits.get(s).copied())
            .unwrap_or(crate::limits::get().body_bytes);
        if self
            .backends
            .iter()
            .any(|b| b.site.as_deref() == site && matches!(&b.target, BackendTarget::Php(_)))
        {
            limit.min(crate::limits::PHP_BODY_BYTES)
        } else {
            limit
        }
    }

    fn timeouts(&self, site: Option<&str>) -> RequestTimeouts {
        site.and_then(|name| self.site_timeouts.get(name).copied())
            .unwrap_or(self.default_timeouts)
    }
}

impl Balancer {
    pub fn is_standalone(&self) -> bool {
        self.lock().routes.backends.is_empty()
    }

    pub fn configured(file: Option<PathBuf>) -> Result<Arc<Self>, Failure> {
        let path = file.or_else(|| std::env::var_os("APERTURE_BALANCER_CONFIG").map(PathBuf::from));
        let bytes = path.as_deref().map(reload::read_file).transpose()?;
        Self::new(path, Routing::parse(bytes)?)
    }

    pub async fn preview(
        address: std::net::SocketAddrV4,
        kind: crate::preview::Kind,
    ) -> Result<Arc<Self>, Failure> {
        let name = kind.name();
        let path = if kind.php() {
            "/_aperture/ready"
        } else {
            "/index.html"
        };
        let config = serde_json::json!({
            "mode": "round_robin",
            "backends": [{"name": name, "address": address, "health_path": path}]
        });
        let mut routes = Routing::parse(Some(serde_json::to_vec(&config)?.into()))?;
        let backend = &mut routes.backends[0];
        // The loopback-only preview checks Host before forwarding the public port.
        if kind.php() {
            // A cold PHP checkout can take longer than a production origin.
            // Keep the request deadline and any explicit response limit.
            if std::env::var_os("APERTURE_UPSTREAM_RESPONSE_TIMEOUT_SECS").is_none() {
                routes.default_timeouts.response = routes.default_timeouts.request;
            }
            backend.application_host = Some(HeaderValue::from_static("127.0.0.1"));
        }
        if !backend
            .target
            .ready(&backend.probe, backend.application_host.clone())
            .await
        {
            return Err(format!(
                "The {name} site did not pass its {path} check. Check the project setup and logs."
            )
            .into());
        }
        let pool = Self::new(None, routes)?;
        pool.lock().servers.get_mut(name).unwrap().checked = Some((Instant::now(), true));
        Ok(pool)
    }

    fn new(path: Option<PathBuf>, routes: Routing) -> Result<Arc<Self>, Failure> {
        let routes = Arc::new(routes);
        let servers = routes
            .backends
            .iter()
            .map(|b| (b.name.clone(), Counters::default()))
            .collect();
        Ok(Arc::new(Self {
            started: Instant::now(),
            config_path: path,
            management: tokio::sync::Mutex::new(()),
            traffic: Mutex::new(Traffic {
                routes,
                generation: 1,
                previous: None,
                reload_error: None,
                servers,
                endpoint_active: HashMap::new(),
                next: 0,
                received: 0,
                in_flight: 0,
                body_bytes: 0,
                requests: 0,
                rejected: 0,
                active: BTreeMap::new(),
                recent: VecDeque::new(),
                fabric: None,
                leases: HashMap::new(),
                fabric_high_water: 0,
                authority_epoch: 1,
            }),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Traffic> {
        self.traffic.lock().expect("balancer state")
    }

    pub fn has_site(&self, site: &str) -> bool {
        self.lock()
            .routes
            .backends
            .iter()
            .any(|b| b.site.as_deref() == Some(site))
    }

    pub fn routes(
        self: &Arc<Self>,
        stream: Router,
        admin: Router,
        registry: Option<&crate::vhost::Vhosts>,
    ) -> (Router, Router) {
        let stream = if self.is_standalone() {
            stream
        } else {
            stream.merge(
                Router::new()
                    .route("/server-status", get(|| async { StatusCode::NOT_FOUND }))
                    .fallback(proxy)
                    .with_state(self.clone()),
            )
        };
        let admin = admin.merge(
            Router::new()
                .route("/server-status", get(status::page))
                .with_state(self.clone()),
        );
        let stream = match registry {
            Some(hosts) => hosts.mount(stream, Some(self.clone())),
            None => stream,
        };
        let stream = stream
            .layer(laravel::axum::middleware::from_fn(aperture::pages::errors))
            .layer(laravel::axum::middleware::from_fn_with_state(
                self.clone(),
                status::count_request,
            ));
        (stream, admin)
    }

    pub fn monitor(self: &Arc<Self>, mut shutdown: watch::Receiver<()>) {
        if self.is_standalone() {
            return;
        }
        let pool = self.clone();
        let mut fabric_stop = shutdown.clone();
        tokio::spawn(async move {
            loop {
                let (routes, epoch) = {
                    let state = pool.lock();
                    (state.routes.clone(), state.authority_epoch)
                };
                if let Some(source) = &routes.source {
                    let observed = tokio::select! { _ = fabric_stop.changed() => break, r = source.observe() => r };
                    let mut state = pool.lock();
                    if epoch == state.authority_epoch {
                        match observed {
                            fabric::Observation::Valid(snapshot)
                                if snapshot.collected > state.fabric_high_water =>
                            {
                                state.fabric_high_water = snapshot.collected;
                                state.update_fabric(Some(snapshot), false);
                            }
                            fabric::Observation::Valid(snapshot)
                                if snapshot.collected == state.fabric_high_water => {}
                            fabric::Observation::Unavailable => {}
                            _ => state.update_fabric(None, false),
                        }
                    }
                }
                tokio::select! { _ = fabric_stop.changed() => break, _ = tokio::time::sleep(PROBE_INTERVAL) => {} }
            }
        });
        let pool = self.clone();
        tokio::spawn(async move {
            loop {
                let mut probes = JoinSet::new();
                let routes = pool.lock().routes.clone();
                for index in 0..routes.backends.len() {
                    let routes = routes.clone();
                    let pool = pool.clone();
                    probes.spawn(async move {
                        let backend = &routes.backends[index];
                        let revision = {
                            let state = pool.lock();
                            if !Arc::ptr_eq(&routes, &state.routes) {
                                return;
                            }
                            state.servers[&backend.name].admission_revision
                        };
                        let healthy = backend
                            .target
                            .ready(&backend.probe, backend.application_host.clone())
                            .await;
                        let mut state = pool.lock();
                        if !Arc::ptr_eq(&routes, &state.routes) {
                            return;
                        }
                        let server = state
                            .servers
                            .get_mut(&backend.name)
                            .expect("configured worker");
                        if server.admission_revision == revision {
                            server.checked = Some((Instant::now(), healthy));
                        }
                    });
                }
                while !probes.is_empty() {
                    tokio::select! { _ = shutdown.changed() => return, _ = probes.join_next() => {} }
                }
                tokio::select! { _ = shutdown.changed() => return, _ = tokio::time::sleep(PROBE_INTERVAL) => {} }
            }
        });
    }
}

impl Routing {
    fn membership(&self, state: &Traffic, i: usize, now: Instant) -> &'static str {
        match self.backends[i].node.as_deref() {
            None => "configured",
            Some(id) => state
                .fabric
                .as_ref()
                .map_or("unverified", |s| s.membership(id, now)),
        }
    }

    fn health(&self, state: &Traffic, i: usize, now: Instant) -> &'static str {
        match state.servers[&self.backends[i].name].checked {
            None => "checking",
            Some((time, _)) if now.duration_since(time) >= READY_TTL => "stale",
            Some((_, false)) => "down",
            Some((_, true)) => "ready",
        }
    }

    fn routing(&self, state: &Traffic, i: usize, now: Instant) -> &'static str {
        let server = &state.servers[&self.backends[i].name];
        let active = self.load(state, i);
        if server.admission_revision % 2 == 1 {
            if active == 0 { "drained" } else { "draining" }
        } else if self.health(state, i, now) != "ready"
            || !matches!(self.membership(state, i, now), "online" | "configured")
        {
            "excluded"
        } else if active >= self.limit {
            "saturated"
        } else {
            "available"
        }
    }

    fn load(&self, state: &Traffic, i: usize) -> usize {
        let backend = &self.backends[i];
        let endpoint = state
            .endpoint_active
            .get(&backend.address)
            .map_or(0, |usage| usage.active);
        state.servers[&backend.name].active.max(endpoint)
    }
}

impl Balancer {
    fn reserve(
        self: &Arc<Self>,
        request: &Request,
        site: Option<&str>,
        websocket: bool,
    ) -> Result<Dispatch, StatusCode> {
        let mut state = self.lock();
        let routes = state.routes.clone();
        if request
            .body()
            .size_hint()
            .upper()
            .is_some_and(|n| n > routes.body_limit(site) as u64)
        {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        state.requests += 1;
        let now = Instant::now();
        let len = routes.backends.len();
        let mut eligible = (0..len)
            .map(|o| (state.next + o) % len)
            .filter(|&i| routes.backends[i].site.as_deref() == site)
            .filter(|&i| !websocket || routes.backends[i].websocket)
            .filter(|&i| routes.routing(&state, i, now) == "available");
        let selected = match routes.mode {
            Mode::RoundRobin => eligible.next(),
            Mode::LeastConnections => eligible.min_by_key(|&i| routes.load(&state, i)),
        };
        let Some(i) = selected else {
            state.rejected += 1;
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        };
        state.next = (i + 1) % len;
        state
            .servers
            .get_mut(&routes.backends[i].name)
            .expect("configured worker")
            .active += 1;
        state
            .endpoint_active
            .entry(routes.backends[i].address.clone())
            .or_insert_with(|| EndpointUse {
                site: routes.backends[i].site.clone(),
                active: 0,
            })
            .active += 1;
        let id = state.requests;
        state.active.insert(
            id,
            Activity {
                id,
                backend: routes.backends[i].name.clone(),
                method: request.method().to_string(),
                path: request.uri().path().chars().take(120).collect(),
                protocol: format!("{:?}", request.version()),
                started: now,
                milliseconds: 0,
                status: None,
                outcome: "waiting",
            },
        );
        Ok(Dispatch {
            membership: routes.backends[i]
                .node
                .as_ref()
                .map(|node| state.lease(node)),
            routes,
            pool: self.clone(),
            index: i,
            id,
            bytes: 0,
            outcome: "interrupted",
        })
    }
}

struct Dispatch {
    membership: Option<Arc<Membership>>,
    routes: Arc<Routing>,
    pool: Arc<Balancer>,
    index: usize,
    id: u64,
    bytes: u64,
    outcome: &'static str,
}

struct Membership(watch::Receiver<Option<Instant>>);

impl Membership {
    fn until(&self) -> Option<Instant> {
        *self.0.borrow()
    }

    async fn revoked(&self) {
        let mut updates = self.0.clone();
        while let Some(until) = self.until().filter(|until| *until > Instant::now()) {
            tokio::select! {
                result = updates.changed() => if result.is_err() { return },
                _ = tokio::time::sleep_until(until.into()) => {}
            }
        }
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        let mut state = self.pool.lock();
        let backend = &self.routes.backends[self.index];
        let count = state
            .endpoint_active
            .get_mut(&backend.address)
            .expect("active endpoint");
        count.active -= 1;
        if count.active == 0 {
            state.endpoint_active.remove(&backend.address);
        }
        let server = state.servers.get_mut(&backend.name).expect("active worker");
        server.active -= 1;
        server.bytes += self.bytes;
        match self.outcome {
            "complete" => server.completed += 1,
            "failed" => server.failed += 1,
            _ => server.interrupted += 1,
        }
        if server.active == 0 && !state.routes.backends.iter().any(|b| b.name == backend.name) {
            state.servers.remove(&backend.name);
        }
        if let Some(mut activity) = state.active.remove(&self.id) {
            activity.milliseconds = activity.started.elapsed().as_millis() as u64;
            activity.outcome = self.outcome;
            if state.recent.len() == RECENT {
                state.recent.pop_back();
            }
            state.recent.push_front(activity);
        }
    }
}

async fn proxy(State(pool): State<Arc<Balancer>>, request: Request) -> Response {
    if pool.config_path.is_none()
        && !status::loopback_authority(&request)
        && request
            .extensions()
            .get::<crate::link::Verified>()
            .is_none()
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    proxy_request(pool, request, None).await
}

fn prepare_proxy_headers(
    parts: &mut laravel::axum::http::request::Parts,
    application: bool,
) -> Result<Option<HeaderValue>, ()> {
    let public_host = if application {
        // The vhost router already matched the request authority to this site. Capture it
        // before removing hop-by-hop fields, including any nominated by Connection.
        let host = parts
            .uri
            .authority()
            .and_then(|a| HeaderValue::from_str(a.as_str()).ok())
            .or_else(|| parts.headers.get(header::HOST).cloned());
        Some(host.ok_or(())?)
    } else {
        None
    };
    upstream::end_to_end(&mut parts.headers)?;
    if matches!(parts.version, Version::HTTP_2 | Version::HTTP_3) {
        upstream::join_cookie_fields(&mut parts.headers)?;
    }
    let forwarded: Vec<HeaderName> = parts
        .headers
        .keys()
        .filter(|name| {
            // WSGI and Rack map HTTP field names to CGI variables.
            let alias;
            let name = if application && name.as_str().contains('_') {
                alias = name.as_str().replace('_', "-");
                alias.as_str()
            } else {
                name.as_str()
            };
            matches!(name, "forwarded" | "x-real-ip")
                || name.starts_with("x-forwarded-")
                || (application && name == "client-ip")
        })
        .cloned()
        .collect();
    for name in forwarded {
        parts.headers.remove(name);
    }
    if application {
        let secure = parts
            .extensions
            .get::<crate::transport::TlsServerName>()
            .is_some();
        parts.headers.insert(
            "x-forwarded-proto",
            HeaderValue::from_static(if secure { "https" } else { "http" }),
        );
        if let Some(peer) = parts.extensions.get::<crate::transport::ClientAddress>() {
            let client =
                HeaderValue::from_str(&peer.0.ip().to_string()).expect("IP addresses are ASCII");
            parts.headers.insert("x-forwarded-for", client);
        }
    }
    Ok(public_host)
}

pub(super) async fn proxy_request(
    pool: Arc<Balancer>,
    mut request: Request,
    site: Option<&str>,
) -> Response {
    let handshake = match websocket::Handshake::from_request(&request) {
        Ok(value) => value,
        Err(status) => return status.into_response(),
    };
    if request.uri().path() == "/server-status" {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut dispatch = match pool.reserve(&request, site, handshake.is_some()) {
        Ok(dispatch) => dispatch,
        Err(status) => return status.into_response(),
    };
    let routes = dispatch.routes.clone();
    let body_limit = routes.body_limit(site);
    let timeouts = routes.timeouts(site);
    let deadline = idle::Deadline::new(timeouts, dispatch.membership.clone());
    let compression = compression::Policy::capture(
        &request,
        routes.backends[dispatch.index].compress_public && handshake.is_none(),
    );
    let tunnel = if let Some(handshake) = handshake {
        let Some(sender) = request
            .extensions()
            .get::<crate::transport::TunnelSender>()
            .cloned()
        else {
            return StatusCode::NOT_IMPLEMENTED.into_response();
        };
        let client = hyper::upgrade::on(&mut request);
        Some((handshake, sender, client))
    } else {
        None
    };
    let (mut parts, body) = request.into_parts();
    let index = dispatch.index;
    let application = routes.backends[index].application_host.is_some();
    let Ok(public_host) = prepare_proxy_headers(&mut parts, application) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if parts.uri.path_and_query().is_none() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if let Some((handshake, _, _)) = &tunnel {
        if handshake.prepare(&mut parts.headers).is_err() {
            return StatusCode::BAD_REQUEST.into_response();
        }
    }
    let upload_clock = deadline.clone();
    let body = body.map_frame(move |frame| {
        if frame.data_ref().is_some_and(|data| !data.is_empty()) {
            upload_clock.progress();
        }
        frame
    });
    let req = Request::from_parts(parts, Body::new(Limited::new(body, body_limit)));
    let exchange = tokio::select! {
        biased;
        end = deadline.elapsed() => {
            dispatch.outcome = "failed";
            return end.status().into_response();
        }
        result = routes.backends[index].target.send(req, public_host, timeouts) => result,
    };
    let response = match exchange {
        Ok(response) => response,
        Err(error) => {
            dispatch.outcome = "failed";
            let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error.as_ref());
            while let Some(err) = cause {
                if let Some(error) = err.downcast_ref::<fastcgi::ClientError>() {
                    return error.0.into_response();
                }
                if err.is::<http_body_util::LengthLimitError>() {
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                }
                if err.is::<tokio::time::error::Elapsed>() {
                    return StatusCode::GATEWAY_TIMEOUT.into_response();
                }
                cause = err.source();
            }
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    deadline.progress();
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        if let Some((handshake, sender, client)) = tunnel {
            return websocket::finish(handshake, sender, client, response, dispatch, deadline);
        }
        dispatch.outcome = "failed";
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let (mut parts, body) = response.into_parts();
    let declared_trailers = parts.headers.contains_key(header::TRAILER);
    if parts.status.is_client_error() || parts.status.is_server_error() {
        parts.extensions.insert(aperture::pages::OriginError);
    }
    if parts.status == StatusCode::SWITCHING_PROTOCOLS
        || upstream::end_to_end(&mut parts.headers).is_err()
    {
        dispatch.outcome = "failed";
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let body = compression.apply(&mut parts, body, declared_trailers);
    let code = parts.status.as_u16();
    {
        let mut state = pool.lock();
        let server = state
            .servers
            .get_mut(&routes.backends[index].name)
            .expect("active worker");
        server.answered += 1;
        server.last = Some((code, Instant::now()));
        let activity = state.active.get_mut(&dispatch.id).unwrap();
        activity.status = Some(code);
        activity.outcome = "streaming";
    }
    Response::from_parts(parts, idle::ResponseBody::wrap(body, dispatch, deadline))
}
