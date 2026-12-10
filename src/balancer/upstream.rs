use std::error::Error;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use laravel::axum::body::Body;
use laravel::axum::http::{HeaderMap, HeaderName, HeaderValue, Request, Response, header};
use rustls::pki_types::{CertificateDer, ServerName, pem::PemObject};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

pub(super) type Failure = Box<dyn Error + Send + Sync>;
pub(super) const IO_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BackendTls {
    pub(super) server_name: String,
    pub(super) ca_file: PathBuf,
}

pub(super) struct Target {
    pub address: SocketAddr,
    authority: HeaderValue,
    tls: Option<ClientTls>,
}

struct ClientTls {
    connector: TlsConnector,
    name: ServerName<'static>,
    roots: Arc<rustls::RootCertStore>,
}

impl Target {
    pub(super) fn same_endpoint(&self, other: &Self) -> bool {
        self.address == other.address
            && match (&self.tls, &other.tls) {
                (None, None) => true,
                (Some(a), Some(b)) => a.name == b.name && a.roots.roots == b.roots.roots,
                _ => false,
            }
    }
    pub fn loopback_admin(port: u16, tls: Option<BackendTls>) -> Result<Self, Failure> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut target = Self::new(address, tls)?;
        // The loopback HTTP authority is independent of the name on the admin TLS certificate.
        target.authority = address.to_string().parse()?;
        Ok(target)
    }

    pub fn new(address: SocketAddr, tls: Option<BackendTls>) -> Result<Self, Failure> {
        if address.port() == 0 || address.ip().is_unspecified() {
            return Err("a backend needs a specific address and nonzero port".into());
        }
        if tls.is_none() && !address.ip().is_loopback() {
            return Err("remote backends require certificate-verified TLS".into());
        }
        let (authority, tls) = match tls {
            Some(settings) => {
                let name = ServerName::try_from(settings.server_name.clone())?;
                let mut roots = rustls::RootCertStore::empty();
                let pem =
                    super::read_settings_file(&settings.ca_file, 4 << 20, "backend TLS CA bundle")?;
                for cert in CertificateDer::pem_slice_iter(&pem) {
                    roots.add(cert?)?;
                }
                if roots.is_empty() {
                    return Err("the backend TLS CA file contains no certificates".into());
                }
                let roots = Arc::new(roots);
                let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()?
                .with_root_certificates(roots.clone())
                .with_no_client_auth();
                let host = match name {
                    ServerName::IpAddress(ip) => {
                        SocketAddr::new(ip.into(), address.port()).to_string()
                    }
                    _ => format!("{}:{}", settings.server_name, address.port()),
                };
                (
                    host,
                    Some(ClientTls {
                        connector: TlsConnector::from(Arc::new(config)),
                        name,
                        roots,
                    }),
                )
            }
            None => (address.to_string(), None),
        };
        Ok(Self {
            address,
            authority: authority.parse()?,
            tls,
        })
    }

    pub async fn send(&self, request: Request<Body>) -> Result<Response<UpstreamBody>, Failure> {
        self.send_with_host(request, None, crate::limits::RequestTimeouts::default())
            .await
    }

    pub(super) async fn send_with_host(
        &self,
        mut request: Request<Body>,
        host: Option<HeaderValue>,
        timeouts: crate::limits::RequestTimeouts,
    ) -> Result<Response<UpstreamBody>, Failure> {
        request
            .headers_mut()
            .insert(header::HOST, host.unwrap_or_else(|| self.authority.clone()));
        timeout(timeouts.response, async {
            let socket = timeout(timeouts.connect, TcpStream::connect(self.address)).await??;
            socket.set_nodelay(true)?;
            match &self.tls {
                Some(tls) => {
                    let stream = timeout(
                        timeouts.connect,
                        tls.connector.connect(tls.name.clone(), socket),
                    )
                    .await??;
                    send(stream, request).await
                }
                None => send(socket, request).await,
            }
        })
        .await?
    }
}

async fn send(
    io: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    req: Request<Body>,
) -> Result<Response<UpstreamBody>, Failure> {
    let (mut sender, connection) = http1::Builder::new()
        .max_buf_size(32 * 1024)
        .handshake(TokioIo::new(io))
        .await?;
    // One request per connection. Never replay a request on a new connection.
    let connection = ConnectionTask(tokio::spawn(async move {
        let _ = timeout(crate::limits::get().lifetime, connection.with_upgrades()).await;
    }));
    Ok(sender.send_request(req).await?.map(|body| UpstreamBody {
        body,
        _connection: connection,
    }))
}

// Dropping a cancelled dispatch or a partially consumed response also closes its socket.
struct ConnectionTask(tokio::task::JoinHandle<()>);
impl Drop for ConnectionTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) struct UpstreamBody {
    body: Incoming,
    _connection: ConnectionTask,
}
impl HttpBody for UpstreamBody {
    type Data = Bytes;
    type Error = hyper::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
}

pub(super) fn join_cookie_fields(headers: &mut HeaderMap) -> Result<(), ()> {
    // HTTP/2 and HTTP/3 can split Cookie across field lines for compression.
    // HTTP/1.1 origins and CGI applications expect one semicolon-delimited field.
    let fields = headers.get_all(header::COOKIE);
    if fields.iter().nth(1).is_some() {
        let values: Vec<_> = fields.iter().map(HeaderValue::as_bytes).collect();
        let mut combined = HeaderValue::try_from(values.join(b"; ".as_slice())).map_err(|_| ())?;
        combined.set_sensitive(true);
        headers.insert(header::COOKIE, combined);
    }
    Ok(())
}

pub(super) fn end_to_end(headers: &mut HeaderMap) -> Result<(), ()> {
    let mut nominated = Vec::new();
    for value in headers.get_all(header::CONNECTION) {
        for token in value.to_str().map_err(|_| ())?.split(',') {
            let token = token.trim();
            if !token.is_empty() {
                nominated.push(HeaderName::from_bytes(token.as_bytes()).map_err(|_| ())?);
            }
        }
    }
    for name in nominated {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "proxy-connection",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
    Ok(())
}
