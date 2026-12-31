mod http3;

use std::env;
use std::error::Error;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use hyper_util::service::TowerToHyperService;
use laravel::axum::Router;
use laravel::axum::http::{HeaderValue, header};
use laravel::axum::middleware;
use laravel::axum::response::Response;
use quinn::crypto::rustls::QuicServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::server::ResolvesServerCert;
use rustls::sign::CertifiedKey;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;

use crate::limits;

const STREAM_WINDOW: u32 = 64 * 1024;
const CONNECTION_WINDOW: u32 = 256 * 1024;

pub struct TlsConfig {
    tcp: TlsAcceptor,
    quic: quinn::ServerConfig,
}

#[derive(Clone)]
pub struct TlsServerName(pub Option<String>);

#[derive(Clone, Copy)]
pub struct ClientAddress(pub std::net::SocketAddr);

type Tunnel = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// The connection task owns the upgraded transport. A handler can schedule
/// exactly one tunnel, but cannot detach it from listener admission or shutdown.
#[derive(Clone)]
pub struct TunnelSender(mpsc::Sender<Tunnel>);

impl TunnelSender {
    pub fn attach(&self, tunnel: impl Future<Output = ()> + Send + 'static) -> Result<(), ()> {
        self.0.try_send(Box::pin(tunnel)).map_err(|_| ())
    }
}

pub fn configured_key() -> Result<Option<Arc<CertifiedKey>>, Box<dyn Error>> {
    let (cert, key) = match (
        env::var_os("APERTURE_TLS_CERT"),
        env::var_os("APERTURE_TLS_KEY"),
    ) {
        (None, None) => return Ok(None),
        (Some(cert), Some(key)) => (cert, key),
        _ => return Err("APERTURE_TLS_CERT and APERTURE_TLS_KEY must be set together".into()),
    };

    Ok(Some(Arc::new(load_key(Path::new(&cert), Path::new(&key))?)))
}

pub fn load_key(cert: &Path, key: &Path) -> io::Result<CertifiedKey> {
    let certificates = CertificateDer::pem_file_iter(cert)
        .and_then(Iterator::collect)
        .map_err(|error| {
            io::Error::other(format!("TLS certificate {}: {error}", cert.display()))
        })?;
    let key = PrivateKeyDer::from_pem_file(key)
        .map_err(|error| io::Error::other(format!("TLS private key {}: {error}", key.display())))?;
    CertifiedKey::from_der(certificates, key, &rustls::crypto::ring::default_provider()).map_err(
        |error| io::Error::other(format!("Invalid TLS certificate or private key: {error}")),
    )
}

impl TlsConfig {
    pub fn with_resolver(resolver: Arc<dyn ResolvesServerCert>) -> Result<Self, Box<dyn Error>> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut tcp = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])?
            .with_no_client_auth()
            .with_cert_resolver(resolver);
        tcp.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

        let mut quic_tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_cert_resolver(tcp.cert_resolver.clone());
        quic_tls.alpn_protocols = vec![b"h3".to_vec()];

        let mut quic =
            quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(quic_tls)?));
        let mut transport = quinn::TransportConfig::default();
        transport
            .max_concurrent_bidi_streams(limits::get().streams.into())
            .max_concurrent_uni_streams(8_u32.into())
            .stream_receive_window(STREAM_WINDOW.into())
            .receive_window(CONNECTION_WINDOW.into())
            .send_window(CONNECTION_WINDOW.into())
            .datagram_receive_buffer_size(None);
        quic.transport_config(Arc::new(transport));
        quic.max_incoming(limits::get().connections)
            .incoming_buffer_size(u64::from(STREAM_WINDOW))
            .incoming_buffer_size_total(u64::from(CONNECTION_WINDOW));

        Ok(Self {
            tcp: TlsAcceptor::from(Arc::new(tcp)),
            quic,
        })
    }
}

pub struct Listener {
    tcp: TcpListener,
    secure: Option<SecureListener>,
}

struct SecureListener {
    tls: TlsAcceptor,
    quic: quinn::Endpoint,
    alt_svc: HeaderValue,
}

impl Listener {
    pub async fn bind(
        ip: IpAddr,
        port: u16,
        tls: Option<&TlsConfig>,
    ) -> Result<Self, Box<dyn Error>> {
        let tcp = TcpListener::bind((ip, port)).await?;
        let secure = match tls {
            Some(tls) => {
                let address = tcp.local_addr()?;
                let quic = quinn::Endpoint::server(tls.quic.clone(), address)
                    .map_err(|error| format!("Could not bind QUIC on UDP {address}: {error}"))?;
                Some(SecureListener {
                    tls: tls.tcp.clone(),
                    quic,
                    alt_svc: format!("h3=\":{}\"; ma=300", address.port()).parse()?,
                })
            }
            None => None,
        };
        Ok(Self { tcp, secure })
    }

    pub fn local_port(&self) -> io::Result<u16> {
        Ok(self.tcp.local_addr()?.port())
    }

    pub fn url(&self) -> io::Result<String> {
        let scheme = if self.secure.is_some() {
            "https"
        } else {
            "http"
        };
        Ok(format!("{scheme}://{}", self.tcp.local_addr()?))
    }

    pub async fn serve(self, router: Router, mut shutdown: watch::Receiver<()>) -> io::Result<()> {
        let Self { tcp, secure } = self;
        let tcp_router = match &secure {
            Some(secure) => {
                let alt_svc = secure.alt_svc.clone();
                router
                    .clone()
                    .layer(middleware::map_response(move |mut response: Response| {
                        let alt_svc = alt_svc.clone();
                        async move {
                            response.headers_mut().insert(header::ALT_SVC, alt_svc);
                            response
                        }
                    }))
            }
            None => router.clone(),
        };
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                _ = shutdown.changed() => break,
                _ = connections.join_next(), if !connections.is_empty() => {}
                socket = tcp.accept(), if connections.len() < limits::get().connections => {
                    let (socket, _) = socket?;
                    let tls = secure.as_ref().map(|secure| secure.tls.clone());
                    let router = tcp_router.clone();
                    let shutdown = shutdown.clone();
                    connections.spawn(async move {
                        let _ = timeout(limits::get().lifetime, serve_tcp(socket, tls, router, shutdown)).await;
                    });
                }
                Some(incoming) = accept_quic(secure.as_ref()), if connections.len() < limits::get().connections => {
                    let router = router.clone();
                    let shutdown = shutdown.clone();
                    connections.spawn(async move {
                        let _ = timeout(limits::get().lifetime, http3::serve(incoming, router, shutdown)).await;
                    });
                }
            }
        }

        drop(tcp);
        if let Some(secure) = &secure {
            secure.quic.set_server_config(None);
        }
        if timeout(limits::get().drain, async {
            while connections.join_next().await.is_some() {}
        }).await.is_err() {
            connections.abort_all();
            while connections.join_next().await.is_some() {}
        }
        Ok(())
    }
}

async fn accept_quic(secure: Option<&SecureListener>) -> Option<quinn::Incoming> {
    match secure {
        Some(secure) => secure.quic.accept().await,
        None => std::future::pending().await,
    }
}

async fn serve_tcp(
    socket: TcpStream,
    tls: Option<TlsAcceptor>,
    router: Router,
    mut shutdown: watch::Receiver<()>,
) {
    let Ok(peer) = socket.peer_addr() else { return };
    let router = router.layer(laravel::axum::Extension(ClientAddress(peer)));
    let mut http = auto::Builder::new(TokioExecutor::new());
    http.http1()
        .timer(TokioTimer::new())
        .header_read_timeout(limits::get().headers)
        .max_buf_size(limits::get().header_bytes as usize)
        .keep_alive(false);
    http.http2()
        .max_concurrent_streams(limits::get().streams)
        .max_header_list_size(limits::get().header_bytes)
        .initial_stream_window_size(STREAM_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW)
        .max_send_buf_size(STREAM_WINDOW as usize);

    match tls {
        Some(tls) => {
            let socket = tokio::select! {
                result = timeout(limits::get().handshake, tls.accept(socket)) => {
                    let Ok(Ok(socket)) = result else { return };
                    socket
                }
                _ = shutdown.changed() => return,
            };
            let h2 = socket.get_ref().1.alpn_protocol() == Some(b"h2");
            let name = TlsServerName(socket.get_ref().1.server_name().map(str::to_owned));
            drive_tcp(
                http,
                socket,
                router.layer(laravel::axum::Extension(name)),
                shutdown,
                Some(h2),
            )
            .await;
        }
        None => drive_tcp(http, socket, router, shutdown, None).await,
    }
}

async fn drive_tcp(
    http: auto::Builder<TokioExecutor>,
    socket: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    router: Router,
    mut shutdown: watch::Receiver<()>,
    negotiated_h2: Option<bool>,
) {
    let (sender, mut receiver) = mpsc::channel(1);
    let router = router.layer(laravel::axum::Extension(TunnelSender(sender)));
    let service = TowerToHyperService::new(router);
    // Hyper's auto builder ignores http1_only/http2_only for upgradeable
    // connections. Keep TLS ALPN strict by using explicit protocol drivers.
    macro_rules! drive {
        ($connection:expr) => {{
            let connection = $connection;
            tokio::pin!(connection);
            tokio::select! {
                result = &mut connection => result.is_ok(),
                _ = shutdown.changed() => {
                    connection.as_mut().graceful_shutdown();
                    let _ = connection.await;
                    false
                }
            }
        }};
    }
    let completed = match negotiated_h2 {
        Some(true) => {
            let http = http.http2_only();
            drive!(http.serve_connection(TokioIo::new(socket), service))
        }
        Some(false) => {
            let mut http = hyper::server::conn::http1::Builder::new();
            http.timer(TokioTimer::new())
                .header_read_timeout(limits::get().headers)
                .max_buf_size(limits::get().header_bytes as usize)
                .keep_alive(false);
            drive!(http.serve_connection(TokioIo::new(socket), service).with_upgrades())
        }
        None => drive!(http.serve_connection_with_upgrades(TokioIo::new(socket), service)),
    };
    if completed && let Ok(tunnel) = receiver.try_recv() {
        // Still inside the same listener task and its absolute lifetime limit.
        // Stop immediately on gateway shutdown; the peer can reconnect elsewhere.
        tokio::select! {
            _ = tunnel => {}
            _ = shutdown.changed() => {}
        }
    }
}
