mod transport;

use std::env::{self, VarError};
use std::error::Error;
use std::io;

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
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use transport::{Listener, TlsConfig};

const STREAM_PATH: &str = "/_aperture/stream";
const HEALTH_PATH: &str = "/healthz";
const MAX_BODY_BYTES: usize = 1024 * 1024;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let stream_port = port("APERTURE_STREAM_PORT")?;
    let admin_port = port("APERTURE_ADMIN_PORT")?;
    let tls = TlsConfig::from_env()?;
    let stream_listener = Listener::bind(stream_port, tls.as_ref()).await?;
    let admin_listener = Listener::bind(admin_port, tls.as_ref()).await?;

    let stream = Router::new().route(STREAM_PATH, post(stream_fixture));
    let admin = admin_router().await?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let (stop, shutdown) = watch::channel(());

    println!("stream {}", stream_listener.url()?);
    println!("admin {}", admin_listener.url()?);

    tokio::try_join!(
        stream_listener.serve(stream, shutdown.clone()),
        admin_listener.serve(admin, shutdown),
        async move {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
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

async fn admin_router() -> Result<Router, Box<dyn Error>> {
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(|routing, _| {
            routing.health(HEALTH_PATH);
        })
        .try_create()?;
    app.boot().await.map_err(|error| {
        io::Error::other(format!("Laravel administration boot failed: {error}"))
    })?;

    Ok(Router::new().route(HEALTH_PATH, get_service(app.into_router().into_service())))
}

async fn stream_fixture(request: Request) -> Response {
    let body = request.into_body();
    if body
        .size_hint()
        .upper()
        .is_some_and(|bytes| bytes > MAX_BODY_BYTES as u64)
    {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }

    // Poll request data only as the HTTP response consumes it.
    let body = Body::new(Limited::new(body, MAX_BODY_BYTES));
    let data = Body::from_stream(body.into_data_stream());
    ([(header::CONTENT_TYPE, "application/octet-stream")], data).into_response()
}
