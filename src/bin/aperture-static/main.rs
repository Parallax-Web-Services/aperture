mod files;
mod sandbox;

use std::fs::File;
use std::io;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use laravel::axum::{Router, extract::Request, http::StatusCode, response::IntoResponse};
use laravel::console::clap::{self, Parser};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;

const MAX_CONNECTIONS: usize = 16;

/// Serve a public directory from a private, read-only Linux site sandbox.
#[derive(Parser)]
struct Options {
    /// Immutable directory containing the site's public assets.
    public_directory: PathBuf,
    /// Loopback port for Aperture's upstream connection. Zero selects a free port.
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Trusted Bubblewrap executable.
    #[arg(long, default_value = "bwrap")]
    bwrap: PathBuf,
}

fn main() -> io::Result<()> {
    if std::env::args_os().skip(1).eq([sandbox::WORKER_ARG]) {
        let (root, listener) = sandbox::admit_worker()?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(4)
            .build()?
            .block_on(serve(root, listener))
    } else {
        let options = Options::parse();
        sandbox::launch(&options.public_directory, options.port, &options.bwrap)
    }
}

async fn serve(root: File, listener: TcpListener) -> io::Result<()> {
    let root = Arc::new(root);
    let file_jobs = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let router = Router::new()
        .fallback(move |req: Request| {
            let root = root.clone();
            let slot = file_jobs.clone().try_acquire_owned();
            async move {
                let Ok(slot) = slot else {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                };
                let (parts, _) = req.into_parts();
                // A cancelled connection cannot free this slot while its lookup is still running.
                tokio::task::spawn_blocking(move || {
                    let _slot = slot;
                    files::respond(&root, &parts)
                })
                .await
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
            }
        })
        .layer(laravel::axum::middleware::from_fn(aperture::pages::errors));
    listener.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(listener)?;
    println!("static http://{}", listener.local_addr()?);
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                let (socket, _) = accepted?;
                let service = TowerToHyperService::new(router.clone());
                connections.spawn(async move {
                    let mut http = http1::Builder::new();
                    http.timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(3))
                        .max_buf_size(32 * 1024)
                        .keep_alive(false);
                    let _ = timeout(Duration::from_secs(15), http.serve_connection(TokioIo::new(socket), service)).await;
                });
            }
        }
    }
}
