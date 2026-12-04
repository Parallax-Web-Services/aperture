use std::error::Error;
use std::future::IntoFuture;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Buf, Bytes};
use h3::error::{Code, StreamError};
use h3::server::{RequestResolver, RequestStream};
use http_body::{Body as HttpBody, Frame, SizeHint};
use http_body_util::BodyExt;
use laravel::axum::body::Body;
use laravel::axum::http::{HeaderMap, header};
use laravel::axum::{BoxError, Router};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tower::ServiceExt;

use super::{HANDSHAKE_TIMEOUT, HEADER_TIMEOUT, MAX_HEADERS, MAX_STREAMS};

pub(super) async fn serve(
    incoming: quinn::Incoming,
    router: Router,
    mut shutdown: watch::Receiver<()>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let (quic, mut connection) = tokio::select! {
        result = timeout(HANDSHAKE_TIMEOUT, async {
            let quic = incoming.into_future().await?;
            let connection = h3::server::builder()
                .max_field_section_size(u64::from(MAX_HEADERS))
                .build(h3_quinn::Connection::new(quic.clone()))
                .await?;
            Ok::<_, Box<dyn Error + Send + Sync>>((quic, connection))
        }) => result??,
        _ = shutdown.changed() => return Ok(()),
    };

    let name = quic
        .handshake_data()
        .and_then(|data| data.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .and_then(|data| data.server_name);
    let router = router.layer(laravel::axum::Extension(super::TlsServerName(name)));
    let mut requests = JoinSet::new();
    let mut draining = false;
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => {
                // GOAWAY identifies the first request that may be retried.
                connection.shutdown(1).await?;
                draining = true;
                break;
            }
            _ = requests.join_next(), if !requests.is_empty() => {}
            resolver = connection.accept(), if requests.len() < MAX_STREAMS as usize => {
                let Some(resolver) = resolver? else { break };
                requests.spawn(serve_request(resolver, router.clone(), quic.remote_address()));
            }
        }
    }

    while requests.join_next().await.is_some() {}
    if draining {
        // Leave QUIC running to deliver queued response bytes until peer close or the outer deadline.
        quic.closed().await;
    }
    Ok(())
}

async fn serve_request(
    resolver: RequestResolver<h3_quinn::Connection, Bytes>,
    router: Router,
    peer: std::net::SocketAddr,
) -> Result<(), StreamError> {
    let Ok(request) = timeout(HEADER_TIMEOUT, resolver.resolve_request()).await else {
        return Ok(());
    };
    let (mut request, stream) = request?;
    request.extensions_mut().insert(super::ClientAddress(peer));
    let (mut send, mut receive) = stream.split();
    let Ok(remaining) = content_length(request.headers()) else {
        send.stop_stream(Code::H3_MESSAGE_ERROR);
        receive.stop_sending(Code::H3_MESSAGE_ERROR);
        return Ok(());
    };
    let request = request.map(|()| {
        Body::new(RequestBody {
            receive,
            remaining,
            started: false,
            reading_trailers: false,
            finished: false,
        })
    });
    let response = router
        .oneshot(request)
        .await
        .unwrap_or_else(|never| match never {});
    let (parts, mut body) = response.into_parts();
    send.send_response(laravel::axum::http::Response::from_parts(parts, ()))
        .await?;

    while let Some(frame) = body.frame().await {
        let frame = match frame {
            Ok(frame) => frame,
            Err(error) => {
                let code =
                    std::iter::successors(Some(&error as &dyn Error), |&error| error.source())
                        .find_map(|cause| match cause.downcast_ref::<io::Error>() {
                            Some(error) if error.kind() == io::ErrorKind::InvalidData => {
                                Some(Code::H3_MESSAGE_ERROR)
                            }
                            _ => None,
                        })
                        .unwrap_or(Code::H3_REQUEST_CANCELLED);
                send.stop_stream(code);
                return Ok(());
            }
        };
        match frame.into_data() {
            Ok(bytes) => send.send_data(bytes).await?,
            Err(frame) => {
                if let Ok(trailers) = frame.into_trailers() {
                    send.send_trailers(trailers).await?;
                }
            }
        }
    }
    send.finish().await
}

fn content_length(headers: &HeaderMap) -> Result<Option<u64>, ()> {
    let mut values = headers.get_all(header::CONTENT_LENGTH).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() || !value.as_bytes().iter().all(u8::is_ascii_digit) {
        return Err(());
    }
    let value = value.to_str().map_err(|_| ())?;
    value.parse().map(Some).map_err(|_| ())
}

struct RequestBody {
    receive: RequestStream<h3_quinn::RecvStream, Bytes>,
    remaining: Option<u64>,
    started: bool,
    reading_trailers: bool,
    finished: bool,
}

impl HttpBody for RequestBody {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        if self.finished {
            return Poll::Ready(None);
        }
        self.started = true;
        if !self.reading_trailers {
            if let Some(mut data) = ready!(self.receive.poll_recv_data(cx))? {
                let count = data.remaining();
                if let Some(remaining) = &mut self.remaining {
                    let Some(next) = remaining.checked_sub(count as u64) else {
                        return Poll::Ready(Some(Err(self.invalid_length())));
                    };
                    *remaining = next;
                }
                return Poll::Ready(Some(Ok(Frame::data(data.copy_to_bytes(count)))));
            }
            if self.remaining.is_some_and(|remaining| remaining != 0) {
                return Poll::Ready(Some(Err(self.invalid_length())));
            }
            self.reading_trailers = true;
        }

        let trailers = ready!(self.receive.poll_recv_trailers(cx))?;
        self.finished = true;
        Poll::Ready(trailers.map(|trailers| Ok(Frame::trailers(trailers))))
    }

    fn size_hint(&self) -> SizeHint {
        self.remaining.map(SizeHint::with_exact).unwrap_or_default()
    }

    fn is_end_stream(&self) -> bool {
        self.finished
    }
}

impl RequestBody {
    fn invalid_length(&mut self) -> BoxError {
        self.finished = true;
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Request data does not match Content-Length",
        )
        .into()
    }
}

impl Drop for RequestBody {
    fn drop(&mut self) {
        // The Quinn adapter owns the receive half inside its read future once reading starts.
        if !self.started {
            self.receive.stop_sending(Code::H3_NO_ERROR);
        }
    }
}
