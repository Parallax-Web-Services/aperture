//! Exact-name vhost registrations and bindings. Only the operator and Certbot write the registry.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::Arc;

use laravel::axum::extract::{Request, State};
use laravel::axum::http::{HeaderValue, StatusCode, header, uri::Authority};
use laravel::axum::response::{IntoResponse, Response};
use laravel::axum::routing::get;
use laravel::axum::{Extension, Router, middleware};
use rustix::fs::{Mode, OFlags, RenameFlags, open, openat, renameat_with};
use rustix::io::Errno;
use serde::Serialize;
use tower::ServiceExt;

use crate::balancer::{self, Balancer};
use crate::certbot::Certbot;
use crate::transport::TlsServerName;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const CHALLENGE_PREFIX: &str = "/.well-known/acme-challenge/";
const MAX_CHALLENGE_BYTES: u64 = 1024;

#[derive(Clone, Debug)]
pub struct Vhosts {
    path: PathBuf,
    directory: Arc<File>,
}

#[derive(Serialize)]
pub struct Registration {
    hostname: String,
    site: Option<String>,
    created: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    bound: Option<bool>,
    certbot_webroot: PathBuf,
}

impl std::fmt::Display for Registration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.site {
            Some(site) => write!(f, "{} routes to {site}.", self.hostname),
            None => write!(f, "{} is parked.", self.hostname),
        }
    }
}

pub fn valid_site(site: &str) -> bool {
    (1..=64).contains(&site.len())
        && site
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn hostname(input: &str) -> Option<String> {
    let name = input.strip_suffix('.').unwrap_or(input);
    let valid_label = |label: &str| {
        let bytes = label.as_bytes();
        (1..=63).contains(&bytes.len())
            && bytes[0].is_ascii_alphanumeric()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    };
    (name.len() <= 253
        && name.split('.').all(valid_label)
        && rustls::pki_types::DnsName::try_from(name).is_ok())
    .then(|| name.to_ascii_lowercase())
}

impl Vhosts {
    pub fn for_operator() -> io::Result<Self> {
        Self::from_env()?.ok_or_else(|| io::Error::other("set APERTURE_VHOST_DIR to manage vhosts"))
    }

    pub fn identity(&self) -> io::Result<String> {
        let metadata = self.directory.metadata()?;
        Ok(format!("{:x}-{:x}", metadata.dev(), metadata.ino()))
    }

    pub fn from_env() -> io::Result<Option<Self>> {
        let Some(path) = std::env::var_os("APERTURE_VHOST_DIR").map(PathBuf::from) else {
            return Ok(None);
        };
        Self::open(path).map(Some)
    }

    pub fn open(path: PathBuf) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::other(
                "APERTURE_VHOST_DIR must be an absolute directory",
            ));
        }
        let fd = open(&path, DIRECTORY, Mode::empty())
            .map_err(|e| io::Error::other(format!("APERTURE_VHOST_DIR {}: {e}", path.display())))?;
        let directory = File::from(fd);
        if directory.metadata()?.mode() & 0o002 != 0 {
            return Err(io::Error::other(
                "APERTURE_VHOST_DIR must not be world-writable",
            ));
        }
        Ok(Self {
            path,
            directory: Arc::new(directory),
        })
    }

    pub fn open_host(&self, name: &str) -> rustix::io::Result<File> {
        openat(&*self.directory, name, DIRECTORY, Mode::empty()).map(File::from)
    }

    pub fn add(&self, input: &str, site: Option<&str>) -> io::Result<Registration> {
        let name = hostname(input)
            .ok_or_else(|| io::Error::other("expected an exact ASCII DNS hostname"))?;
        let staged = tempfile::Builder::new()
            .prefix(".adding-")
            .permissions(std::fs::Permissions::from_mode(0o750))
            .tempdir_in(&self.path)?;
        if let Some(site) = site {
            if !valid_site(site) {
                return Err(io::Error::other("invalid site ID"));
            }
            let mut binding = File::create_new(staged.path().join("site"))?;
            binding.write_all(site.as_bytes())?;
            binding.sync_all()?;
        }
        File::open(staged.path())?.sync_all()?;
        let created = match renameat_with(
            &*self.directory,
            staged.path().file_name().expect("temporary directory name"),
            &*self.directory,
            name.as_str(),
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => true,
            Err(Errno::EXIST) => {
                if read_site(&self.open_host(&name)?)?.as_deref() != site {
                    return Err(io::Error::other(
                        "hostname is already registered with a different site binding",
                    ));
                }
                false
            }
            Err(error) => return Err(error.into()),
        };
        self.directory.sync_all()?;
        Ok(Registration {
            certbot_webroot: self.path.join(&name),
            hostname: name,
            site: site.map(str::to_owned),
            created,
            bound: None,
        })
    }

    pub async fn bind(&self, input: &str, site: &str, port: u16) -> io::Result<Registration> {
        let name = hostname(input)
            .ok_or_else(|| io::Error::other("expected an exact ASCII DNS hostname"))?;
        if !valid_site(site) {
            return Err(io::Error::other("invalid site ID"));
        }
        let host = self.open_host(&name).map_err(|e| match e {
            Errno::NOENT => io::Error::other("hostname is not registered"),
            _ => e.into(),
        })?;
        let bound = match read_site(&host)? {
            Some(current) if current == site => false,
            Some(_) => {
                return Err(io::Error::other(
                    "hostname is already bound to a different site",
                ));
            }
            None => {
                let mut staged = tempfile::Builder::new()
                    .prefix(".binding-")
                    .permissions(std::fs::Permissions::from_mode(0o640))
                    .tempfile_in(&self.path)?;
                staged.write_all(site.as_bytes())?;
                staged.as_file().sync_all()?;
                balancer::readiness::check(self, site, port)
                    .await
                    .map_err(io::Error::other)?;
                // Publish only the missing marker. The host directory is also Certbot's webroot.
                match renameat_with(
                    &*self.directory,
                    staged.path().file_name().expect("temporary file name"),
                    &host,
                    "site",
                    RenameFlags::NOREPLACE,
                ) {
                    Ok(()) => true,
                    Err(Errno::EXIST) if read_site(&host)?.as_deref() == Some(site) => false,
                    Err(Errno::EXIST) => {
                        return Err(io::Error::other(
                            "hostname is already bound to a different site",
                        ));
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        };
        host.sync_all()?;
        self.directory.sync_all()?;
        Ok(Registration {
            certbot_webroot: self.path.join(&name),
            hostname: name,
            site: Some(site.to_owned()),
            created: false,
            bound: Some(bound),
        })
    }

    pub fn mount(&self, base: Router, pool: Option<Arc<Balancer>>) -> Router {
        self.mount_routes(base, pool, None)
    }

    pub fn mount_acme(&self, certs: Arc<Certbot>, redirect_port: Option<u16>) -> Router {
        self.mount_routes(Router::new(), None, redirect_port.map(|port| (certs, port)))
    }

    fn mount_routes(
        &self,
        base: Router,
        pool: Option<Arc<Balancer>>,
        redirect: Option<(Arc<Certbot>, u16)>,
    ) -> Router {
        let mut hosted = Router::new().route("/.well-known/acme-challenge/{token}", get(challenge));
        if pool.is_some() {
            hosted = hosted.route("/", get(parked));
        }
        base.layer(middleware::from_fn_with_state(
            HostRoutes {
                registry: self.clone(),
                hosted,
                pool,
                redirect,
            },
            select_host,
        ))
    }
}

fn read_site(directory: &File) -> io::Result<Option<String>> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = match openat(directory, "site", flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut site = String::new();
    if file.metadata()?.is_file() {
        file.take(65).read_to_string(&mut site)?;
    }
    if !valid_site(&site) {
        return Err(io::Error::other("invalid site binding"));
    }
    Ok(Some(site))
}

#[derive(Clone)]
struct HostRoutes {
    registry: Vhosts,
    hosted: Router,
    pool: Option<Arc<Balancer>>,
    redirect: Option<(Arc<Certbot>, u16)>,
}

#[derive(Clone)]
struct Host {
    name: String,
    directory: Arc<File>,
}

impl Host {
    fn challenge(&self, token: &str) -> io::Result<Response> {
        let well_known = openat(&*self.directory, ".well-known", DIRECTORY, Mode::empty())?;
        let challenges = openat(&well_known, "acme-challenge", DIRECTORY, Mode::empty())?;
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = File::from(openat(&challenges, token, flags, Mode::empty())?);
        if !file.metadata()?.is_file() {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        let mut bytes = Vec::new();
        file.take(MAX_CHALLENGE_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_CHALLENGE_BYTES {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        Ok((
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response())
    }
}

fn request_hostname(request: &Request) -> Option<String> {
    fn host_port(authority: &Authority) -> Option<(String, Option<u16>)> {
        let host = authority.host();
        let port = match authority.as_str().strip_prefix(host)? {
            "" => None,
            suffix => {
                let port = suffix.strip_prefix(':')?;
                if !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                Some(port.parse().ok()?)
            }
        };
        let name = hostname(host).or_else(|| {
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .ok()
                .map(|ip| ip.to_string())
        })?;
        Some((name, port))
    }
    let mut headers = request.headers().get_all(header::HOST).iter();
    let host = match headers.next() {
        Some(value) => Some(host_port(&value.to_str().ok()?.parse().ok()?)?),
        None => None,
    };
    if headers.next().is_some() {
        return None;
    }
    match request.uri().authority() {
        Some(authority) => {
            let target = host_port(authority)?;
            if host.is_some_and(|header| header != target) {
                return None;
            }
            Some(target.0)
        }
        None => host.map(|h| h.0),
    }
}

async fn select_host(
    State(routes): State<HostRoutes>,
    mut request: Request,
    next: middleware::Next,
) -> Response {
    let Some(name) = request_hostname(&request) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let is_challenge = request.uri().path().starts_with(CHALLENGE_PREFIX);
    let tls_name = request
        .extensions()
        .get::<TlsServerName>()
        .map(|tls| tls.0.as_deref());
    if let Some(Some(sni)) = tls_name
        && hostname(sni).as_deref() != Some(&name)
    {
        return StatusCode::MISDIRECTED_REQUEST.into_response();
    }
    let lookup_name = name.clone();
    let lookup = tokio::task::spawn_blocking(move || -> io::Result<_> {
        if hostname(&lookup_name).is_none() {
            return Ok(None);
        }
        let directory = match routes.registry.open_host(&lookup_name) {
            Ok(directory) => directory,
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let site = read_site(&directory)?;
        Ok(Some((Arc::new(directory), site)))
    })
    .await;
    let (directory, site) = match lookup {
        Ok(Ok(Some(binding))) => binding,
        Ok(Ok(None)) if !is_challenge => return next.run(request).await,
        Ok(Ok(None)) => return StatusCode::NOT_FOUND.into_response(),
        Ok(Err(e))
            if matches!(
                e.raw_os_error().map(Errno::from_raw_os_error),
                Some(Errno::NOTDIR | Errno::LOOP | Errno::ACCESS)
            ) =>
        {
            return StatusCode::NOT_FOUND.into_response();
        }
        _ => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    if tls_name == Some(None) {
        return StatusCode::MISDIRECTED_REQUEST.into_response();
    }
    if !is_challenge {
        if let Some((certs, port)) = &routes.redirect {
            // Never redirect unknown hosts or issue certificates based on request headers.
            // A registered host without a loaded managed lineage remains pending.
            if !certs.has_managed_certificate(&name) {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(header::RETRY_AFTER, "60"), (header::CACHE_CONTROL, "no-store")],
                ).into_response();
            }
            let Some(path) = request.uri().path_and_query().map(|p| p.as_str()) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            if !path.starts_with('/') {
                return StatusCode::BAD_REQUEST.into_response();
            }
            let authority = if *port == 443 { name.clone() } else { format!("{name}:{port}") };
            let Ok(location) = HeaderValue::from_str(&format!("https://{authority}{path}")) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            return (StatusCode::PERMANENT_REDIRECT, [(header::LOCATION, location)]).into_response();
        }
    }
    if !is_challenge && let (Some(pool), Some(site)) = (routes.pool, site) {
        return balancer::proxy_request(pool, request, Some(&site)).await;
    }
    request.extensions_mut().insert(Host { name, directory });
    routes
        .hosted
        .oneshot(request)
        .await
        .unwrap_or_else(|never| match never {})
}

async fn parked(Extension(host): Extension<Host>, request: Request) -> Response {
    aperture::pages::parked(request.method(), request.headers(), &host.name)
}

async fn challenge(Extension(host): Extension<Host>, request: Request) -> Response {
    // Use the raw path. Decoding a percent escape must never introduce a filename.
    let token = request
        .uri()
        .path()
        .strip_prefix(CHALLENGE_PREFIX)
        .unwrap_or_default();
    if token.is_empty()
        || token.len() > 128
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let token = token.to_owned();
    match tokio::task::spawn_blocking(move || host.challenge(&token)).await {
        Ok(Ok(response)) => response,
        Ok(Err(error))
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::NotADirectory
                    | io::ErrorKind::PermissionDenied
            ) || error.raw_os_error() == Some(Errno::LOOP.raw_os_error()) =>
        {
            StatusCode::NOT_FOUND.into_response()
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
