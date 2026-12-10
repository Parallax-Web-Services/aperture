use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use laravel::axum::http::StatusCode;
use laravel::axum::{Error, body::Body};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};

use super::{Dispatch, Membership};
use crate::limits::RequestTimeouts;

#[derive(Clone)]
pub(super) struct Deadline {
    hard: Instant,
    idle: Duration,
    last: Arc<Mutex<Instant>>,
    membership: Option<Arc<Membership>>,
}

#[derive(Clone, Copy)]
pub(super) enum End {
    Timeout,
    Revoked,
}

impl End {
    pub fn status(self) -> StatusCode {
        match self {
            Self::Timeout => StatusCode::GATEWAY_TIMEOUT,
            Self::Revoked => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    fn error(self) -> Error {
        Error::new(match self {
            Self::Timeout => io::Error::new(io::ErrorKind::TimedOut, "site request timed out"),
            Self::Revoked => io::Error::new(
                io::ErrorKind::PermissionDenied,
                "worker membership expired or revoked",
            ),
        })
    }
}

impl Deadline {
    pub fn new(limits: RequestTimeouts, membership: Option<Arc<Membership>>) -> Self {
        let now = Instant::now();
        Self {
            hard: now + limits.request,
            idle: limits.idle,
            last: Arc::new(Mutex::new(now)),
            membership,
        }
    }

    pub fn progress(&self) {
        let mut last = self.last.lock().expect("request clock");
        let now = Instant::now();
        if now < self.hard.min(*last + self.idle) {
            *last = now;
        }
    }

    fn next(&self) -> Instant {
        self.hard
            .min(*self.last.lock().expect("request clock") + self.idle)
    }

    fn ended(&self) -> Option<End> {
        if self
            .membership
            .as_ref()
            .is_some_and(|m| m.until().is_none_or(|t| t <= std::time::Instant::now()))
        {
            Some(End::Revoked)
        } else if Instant::now() >= self.next() {
            Some(End::Timeout)
        } else {
            None
        }
    }

    async fn timeout(&self) {
        loop {
            let next = self.next();
            if Instant::now() >= next {
                return;
            }
            sleep_until(next).await;
        }
    }

    pub async fn elapsed(&self) -> End {
        if let Some(lease) = &self.membership {
            tokio::select! {
                _ = lease.revoked() => End::Revoked,
                _ = self.timeout() => End::Timeout,
            }
        } else {
            self.timeout().await;
            End::Timeout
        }
    }
}

/// Observe successful reads and writes at the client end of the bidirectional tunnel.
pub(super) struct TunnelIo<T>(pub T, pub Deadline);

impl<T: AsyncRead + Unpin> AsyncRead for TunnelIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.0).poll_read(cx, buf);
        if matches!(result, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            self.1.progress();
        }
        result
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for TunnelIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.0).poll_write(cx, buf);
        if matches!(result, Poll::Ready(Ok(n)) if n > 0) {
            self.1.progress();
        }
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

struct ResponseState {
    exchange: Option<(Body, Dispatch)>,
    waker: Option<Waker>,
    ended: Option<End>,
}

impl ResponseState {
    fn expire(&mut self, end: End) {
        if let Some((_, mut dispatch)) = self.exchange.take() {
            dispatch.outcome = "failed";
            self.ended = Some(end);
            if let Some(waker) = self.waker.take() {
                waker.wake();
            }
        }
    }
}

/// A downstream with no flow-control credit may never poll again. The timer still closes
/// the upstream and releases the worker permit. The body itself remains demand-driven.
pub(super) struct ResponseBody {
    state: Arc<Mutex<ResponseState>>,
    deadline: Deadline,
    timer: JoinHandle<()>,
}

impl ResponseBody {
    pub fn wrap(body: Body, mut dispatch: Dispatch, deadline: Deadline) -> Body {
        if body.is_end_stream() {
            dispatch.outcome = "complete";
            return body;
        }
        let state = Arc::new(Mutex::new(ResponseState {
            exchange: Some((body, dispatch)),
            waker: None,
            ended: None,
        }));
        let watch_state = state.clone();
        let watch_deadline = deadline.clone();
        let timer = tokio::spawn(async move {
            let end = watch_deadline.elapsed().await;
            watch_state.lock().expect("response state").expire(end);
        });
        Body::new(Self {
            state,
            deadline,
            timer,
        })
    }
}

impl Drop for ResponseBody {
    fn drop(&mut self) {
        self.timer.abort();
        self.state.lock().expect("response state").exchange.take();
    }
}

impl HttpBody for ResponseBody {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        let mut state = self.state.lock().expect("response state");
        if let Some(end) = self.deadline.ended() {
            state.expire(end);
        }
        if let Some(end) = state.ended.take() {
            return Poll::Ready(Some(Err(end.error())));
        }
        let Some((body, dispatch)) = state.exchange.as_mut() else {
            return Poll::Ready(None);
        };
        let frame = Pin::new(&mut *body).poll_frame(cx);
        match &frame {
            Poll::Pending => {
                state.waker = Some(cx.waker().clone());
                return frame;
            }
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref().filter(|data| !data.is_empty()) {
                    self.deadline.progress();
                    dispatch.bytes += data.len() as u64;
                }
                if !body.is_end_stream() {
                    return frame;
                }
                dispatch.outcome = "complete";
            }
            Poll::Ready(None) => dispatch.outcome = "complete",
            Poll::Ready(Some(Err(_))) => dispatch.outcome = "failed",
        }
        state.exchange.take();
        self.timer.abort();
        frame
    }

    fn is_end_stream(&self) -> bool {
        let state = self.state.lock().expect("response state");
        state.ended.is_none() && state.exchange.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        self.state
            .lock()
            .expect("response state")
            .exchange
            .as_ref()
            .map_or_else(SizeHint::default, |(body, _)| body.size_hint())
    }
}
