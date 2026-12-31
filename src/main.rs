mod balancer;
#[path = "bin/aperture-static/files.rs"]
mod files;
mod certbot;
mod ingress;
mod limits;
mod transport;
mod vhost;

use std::env::{self, VarError};
use std::error::Error;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::process::ExitCode;
use std::sync::Arc;

use aperture::database::DatabaseManager;
use http_body::Body as _;
use http_body_util::Limited;
use laravel::Application;
use laravel::axum::Router;
use laravel::axum::body::Body;
use laravel::axum::extract::Request;
use laravel::axum::http::{StatusCode, header};
use laravel::axum::response::{IntoResponse, Response};
use laravel::axum::routing::{get_service, post};
use laravel::config::Env;
use laravel::console::{Console, clap};
use laravel::container::Inject;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use transport::{Listener, TlsConfig};
use vhost::Vhosts;

const STREAM_PATH: &str = "/_aperture/stream";
const HEALTH_PATH: &str = "/healthz";

fn main() -> Result<ExitCode, Box<dyn Error>> {
    limits::configure()?;
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("origin")) {
        let path = env::args_os().nth(2).ok_or("origin requires a configuration file")?;
        tokio::runtime::Runtime::new()?.block_on(balancer::origin::run(path))?;
        return Ok(ExitCode::SUCCESS);
    }
    let databases = DatabaseManager::from_env().map_err(|error| error.to_string())?;
    let app = Application::configure()
        .replace_env(Env::default())
        .with_services(move |services| {
            services.instance(databases);
        })
        .with_commands(|commands, _| {
            commands.add::<DatabasePing>();
            commands.add::<VhostAdd>();
            commands.add::<VhostBind>();
            commands.add::<balancer::worker::WorkerCommand>();
        })
        .with_routing(|routing, _| {
            routing.health(HEALTH_PATH);
        })
        .try_create()?;

    match env::args_os().nth(1) {
        Some(command)
            if ["db:ping", "vhost:add", "vhost:bind", "worker"]
                .iter()
                .any(|name| command == *name) =>
        {
            Ok(app.run())
        }
        Some(_) => Err(
            "Unknown command. Available commands are db:ping, vhost:add, vhost:bind and worker."
                .into(),
        ),
        None => {
            tokio::runtime::Runtime::new()?.block_on(serve(app))?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Register an exact hostname and prepare its Certbot webroot.
#[derive(clap::Parser)]
#[command(name = "vhost:add")]
struct VhostAdd {
    hostname: String,
    /// Route to eligible backends configured for this site. Omit to park the host.
    #[arg(long)]
    site: Option<String>,
}

#[laravel::console::command]
impl VhostAdd {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let registry = Vhosts::for_operator()?;
        if let Some(site) = &self.site {
            let pool = balancer::Balancer::from_env().map_err(io::Error::other)?;
            if !pool.has_site(site) {
                return Err(
                    io::Error::other("site has no backends in APERTURE_BALANCER_CONFIG").into(),
                );
            }
        }
        console.line(serde_json::to_string(
            &registry.add(&self.hostname, self.site.as_deref())?,
        )?);
        Ok(())
    }
}

/// Bind a previously parked hostname to an eligible site, preserving its Certbot lineage.
#[derive(clap::Parser)]
#[command(name = "vhost:bind")]
struct VhostBind {
    hostname: String,
    #[arg(long)]
    site: String,
}

#[laravel::console::command]
impl VhostBind {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let result = Vhosts::for_operator()?
            .bind(&self.hostname, &self.site)
            .await?;
        console.line(serde_json::to_string(&result)?);
        Ok(())
    }
}

/// Check reachability of a named database connection or the configured default.
#[derive(clap::Parser)]
#[command(name = "db:ping")]
struct DatabasePing {
    connection: Option<String>,
}

#[laravel::console::command]
impl DatabasePing {
    async fn handle(
        self,
        databases: Inject<DatabaseManager>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let name = match &self.connection {
            Some(name) => name,
            None => databases.default_name()?,
        };
        let driver = databases.ping(name).await?;
        console.line(format!("{name} ({driver}) reachable"));
        Ok(())
    }
}

async fn serve(app: Application) -> Result<(), Box<dyn Error>> {
    let stream_port = port("APERTURE_STREAM_PORT")?;
    let admin_port = port("APERTURE_ADMIN_PORT")?;
    let balancer = balancer::Balancer::from_env().map_err(|error| error.to_string())?;
    let worker_control = balancer::worker::Control::open(&balancer)?;
    let routing_watch = balancer::reload::Watch::open(&balancer, worker_control.as_ref())?;
    let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let stream_ip = match env::var("APERTURE_STREAM_BIND") {
        Ok(value) => value
            .parse::<IpAddr>()
            .map_err(|_| "APERTURE_STREAM_BIND must be an IP address")?,
        Err(VarError::NotPresent) => loopback,
        Err(VarError::NotUnicode(_)) => return Err("invalid APERTURE_STREAM_BIND".into()),
    };
    let registry = Vhosts::from_env()?;
    let key = transport::configured_key()?;
    let certbot = certbot::Certbot::from_env(registry.as_ref(), key.clone())?;
    let tls = key
        .map(|key| TlsConfig::with_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(key))))
        .transpose()?;
    let managed_tls = certbot
        .as_ref()
        .map(|certs| TlsConfig::with_resolver(certs.clone()))
        .transpose()?;
    let stream_listener = Listener::bind(
        stream_ip,
        stream_port,
        managed_tls.as_ref().or(tls.as_ref()),
    )
    .await?;
    let admin_listener = Listener::bind(loopback, admin_port, tls.as_ref()).await?;

    let acme = match (&certbot, &registry) {
        (Some(certs), Some(registry)) => {
            let redirect_port = match env::var("APERTURE_HTTPS_REDIRECTS") {
                Err(VarError::NotPresent) => true,
                Ok(value) if value == "on" => true,
                Ok(value) if value == "off" => false,
                _ => return Err("APERTURE_HTTPS_REDIRECTS must be on or off".into()),
            };
            let redirect_port = if redirect_port {
                let public_port = if env::var_os("APERTURE_HTTPS_PUBLIC_PORT").is_some() {
                    port("APERTURE_HTTPS_PUBLIC_PORT")?
                } else {
                    443
                };
                if public_port == 0 {
                    return Err("APERTURE_HTTPS_PUBLIC_PORT must be nonzero".into());
                }
                Some(public_port)
            } else {
                None
            };
            let listener = Listener::bind(stream_ip, port("APERTURE_ACME_PORT")?, None).await?;
            Some((listener, registry.mount_acme(certs.clone(), redirect_port)))
        }
        _ if env::var_os("APERTURE_ACME_PORT").is_some() => {
            return Err("APERTURE_ACME_PORT requires APERTURE_CERTBOT_LIVE_DIR".into());
        }
        _ => None,
    };
    let trusted_proxy = match env::var("APERTURE_TRUSTED_PROXY") {
        Ok(value) => Some(value.parse::<IpAddr>()?),
        Err(VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let stream = if trusted_proxy.is_some() {
        if registry.is_none() {
            return Err("private ingress requires APERTURE_VHOST_DIR".into());
        }
        Router::new()
    } else {
        Router::new().route(STREAM_PATH, post(stream_fixture))
    };
    app.boot().await.map_err(|error| {
        io::Error::other(format!("Laravel administration boot failed: {error}"))
    })?;
    let admin = Router::new()
        .route(HEALTH_PATH, get_service(app.into_router().into_service()))
        .route_layer(laravel::axum::middleware::from_fn(aperture::pages::health));
    let (stream, admin) = balancer.routes(stream, admin, registry.as_ref());
    let stream = match trusted_proxy {
        Some(peer) => ingress::mount(stream, peer),
        None => stream,
    };
    let admin = match &registry {
        Some(hosts) => admin.merge(balancer::readiness::route(balancer.clone(), hosts)?),
        None => admin,
    };
    let admin = match &certbot {
        Some(certs) => admin.merge(certs.routes()),
        None => admin,
    }
    .layer(laravel::axum::middleware::from_fn(aperture::pages::errors));
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let hangup = certbot
        .map(|certs| Ok::<_, io::Error>((certs, signal(SignalKind::hangup())?)))
        .transpose()?;
    let (stop, shutdown) = watch::channel(());
    balancer.monitor(shutdown.clone());

    println!("stream {}", stream_listener.url()?);
    println!("admin {}", admin_listener.url()?);
    if let Some((listener, _)) = &acme {
        println!("acme {}", listener.url()?);
    }

    tokio::try_join!(
        balancer::reload::serve(routing_watch, balancer.clone(), shutdown.clone()),
        balancer::worker::serve(worker_control, balancer.clone(), shutdown.clone()),
        stream_listener.serve(stream, shutdown.clone()),
        admin_listener.serve(admin, shutdown.clone()),
        async {
            if let Some((listener, router)) = acme {
                listener.serve(router, shutdown).await?;
            }
            Ok(())
        },
        async move {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
                result = async {
                    let Some((certs, mut hangup)) = hangup else { return std::future::pending().await };
                    while hangup.recv().await.is_some() {
                        let certs = certs.clone();
                        match tokio::task::spawn_blocking(move || certs.reload()).await? {
                            Ok(()) => eprintln!("Certbot certificates reloaded"),
                            Err(error) => eprintln!("Certbot reload rejected: {error}"),
                        }
                    }
                    Ok::<_, io::Error>(())
                } => result?,
            }
            stop.send_replace(());
            Ok(())
        },
    )?;
    Ok(())
}

fn port(name: &str) -> io::Result<u16> {
    match env::var(name) {
        Ok(value) => value.parse().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} must be a port from 0 through 65535"),
            )
        }),
        Err(VarError::NotPresent) => Ok(0),
        Err(VarError::NotUnicode(_)) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name} must be valid UTF-8"),
        )),
    }
}

async fn stream_fixture(request: Request) -> Response {
    let body = request.into_body();
    if body
        .size_hint()
        .upper()
        .is_some_and(|bytes| bytes > limits::get().body_bytes as u64)
    {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }

    // Poll request data only as the HTTP response consumes it.
    let body = Body::new(Limited::new(body, limits::get().body_bytes));
    let data = Body::from_stream(body.into_data_stream());
    ([(header::CONTENT_TYPE, "application/octet-stream")], data).into_response()
}
