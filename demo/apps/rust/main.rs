use std::io;
use std::os::fd::{FromRawFd, OwnedFd};

use laravel::axum::{
    Router,
    body::Bytes,
    extract::OriginalUri,
    http::{HeaderMap, HeaderValue, StatusCode},
    routing::{get, post},
};

async fn echo(
    OriginalUri(uri): OriginalUri,
    incoming: HeaderMap,
    body: Bytes,
) -> (StatusCode, HeaderMap, Bytes) {
    let mut headers = HeaderMap::new();
    headers.insert(
        "content-type",
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert("x-site", HeaderValue::from_static("rust"));
    for (source, dest) in [
        ("host", "x-site-host"),
        ("x-forwarded-proto", "x-site-scheme"),
        ("x-forwarded-for", "x-site-client"),
    ] {
        if let Some(value) = incoming.get(source) {
            headers.insert(dest, value.clone());
        }
    }
    if let Ok(query) = HeaderValue::from_str(uri.query().unwrap_or_default()) {
        headers.insert("x-site-query", query);
    }
    (StatusCode::CREATED, headers, body)
}

#[tokio::main(worker_threads = 2)]
async fn main() -> io::Result<()> {
    if std::env::var("LISTEN_FDS").as_deref() != Ok("1")
        || std::env::var("LISTEN_PID").ok() != Some(std::process::id().to_string())
    {
        return Err(io::Error::other(
            "expected one socket from the site launcher",
        ));
    }
    // SAFETY: the launcher transferred ownership of its listening TCP socket at fd 3.
    let descriptor = unsafe { OwnedFd::from_raw_fd(3) };
    let socket = std::net::TcpListener::from(descriptor);
    socket.set_nonblocking(true)?;
    let routes = Router::new()
        .route("/healthz", get(|| async { StatusCode::NO_CONTENT }))
        .route("/", get(|| async { "rust\n" }))
        .route("/echo", post(echo));
    laravel::axum::serve(tokio::net::TcpListener::from_std(socket)?, routes).await
}
