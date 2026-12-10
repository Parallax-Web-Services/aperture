//! A bounded HTTP/1.1 WebSocket proxy, not a native WebSocket application runtime.
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::STANDARD};
use http_body::Body as _;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use laravel::axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Version, header},
    response::{IntoResponse, Response},
};
use sha1::{Digest, Sha1};

use super::{
    Dispatch,
    idle::{Deadline, TunnelIo},
    upstream,
};
use crate::transport::TunnelSender;

const KEY: &str = "sec-websocket-key";
const VERSION: &str = "sec-websocket-version";
const ACCEPT: &str = "sec-websocket-accept";
const PROTOCOL: &str = "sec-websocket-protocol";
const EXTENSIONS: &str = "sec-websocket-extensions";
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    Some(value)
}

fn connection_upgrade(headers: &HeaderMap) -> bool {
    let mut found = false;
    for value in headers.get_all(header::CONNECTION) {
        let Ok(value) = value.to_str() else {
            return false;
        };
        for token in value.split(',').map(str::trim) {
            if HeaderName::from_bytes(token.as_bytes()).is_err() {
                return false;
            }
            found |= token.eq_ignore_ascii_case("upgrade");
        }
    }
    found
}

fn protocols(headers: &HeaderMap) -> Result<Vec<String>, ()> {
    let mut protocols = Vec::new();
    for value in headers.get_all(PROTOCOL) {
        for protocol in value.to_str().map_err(|_| ())?.split(',').map(str::trim) {
            if HeaderName::from_bytes(protocol.as_bytes()).is_err()
                || protocols.len() >= 64
                || protocols.iter().any(|p| p == protocol)
            {
                return Err(());
            }
            protocols.push(protocol.to_owned());
        }
    }
    Ok(protocols)
}

pub(super) struct Handshake {
    key: String,
    accept: HeaderValue,
    protocols: Vec<String>,
}

impl Handshake {
    pub fn from_request(request: &Request) -> Result<Option<Self>, StatusCode> {
        if request.method() == Method::CONNECT {
            return Err(StatusCode::NOT_IMPLEMENTED);
        }
        let headers = request.headers();
        if !headers.contains_key(header::UPGRADE) {
            return Ok(None);
        }
        if request.version() != Version::HTTP_11
            || !single(headers, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        {
            return Err(StatusCode::NOT_IMPLEMENTED);
        }
        if request.method() != Method::GET
            || !connection_upgrade(headers)
            || single(headers, VERSION) != Some("13")
            || headers.contains_key(header::TRANSFER_ENCODING)
            || (headers.contains_key(header::CONTENT_LENGTH)
                && single(headers, "content-length") != Some("0"))
            || request.body().size_hint().exact() != Some(0)
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let key = single(headers, KEY).ok_or(StatusCode::BAD_REQUEST)?;
        let decoded = STANDARD.decode(key).map_err(|_| StatusCode::BAD_REQUEST)?;
        if decoded.len() != 16 || STANDARD.encode(decoded) != key {
            return Err(StatusCode::BAD_REQUEST);
        }
        let mut sha = Sha1::new();
        sha.update(key.as_bytes());
        sha.update(GUID.as_bytes());
        let accept = HeaderValue::from_str(&STANDARD.encode(sha.finalize()))
            .map_err(|_| StatusCode::BAD_REQUEST)?;
        Ok(Some(Self {
            key: key.to_owned(),
            accept,
            protocols: protocols(headers).map_err(|_| StatusCode::BAD_REQUEST)?,
        }))
    }

    pub fn prepare(&self, headers: &mut HeaderMap) -> Result<(), ()> {
        // The ordinary proxy sanitizer has removed all hop-by-hop fields,
        // including Connection-nominated fields. Required WebSocket fields
        // must have survived; never reinstate other stripped headers.
        if single(headers, KEY) != Some(self.key.as_str())
            || single(headers, VERSION) != Some("13")
            || protocols(headers)? != self.protocols
        {
            return Err(());
        }
        // No extension negotiation in this first profile; frame contents
        // remain opaque and message limits/authentication belong to the origin.
        headers.remove(EXTENSIONS);
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        Ok(())
    }

    fn check_response(&self, headers: &mut HeaderMap) -> Result<(), ()> {
        if !connection_upgrade(headers)
            || !single(headers, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
            || single(headers, ACCEPT) != self.accept.to_str().ok()
            || headers.contains_key(EXTENSIONS)
            || headers.contains_key(header::TRANSFER_ENCODING)
            || headers.contains_key(header::CONTENT_LENGTH)
        {
            return Err(());
        }
        let selected = protocols(headers)?;
        if selected.len() > 1 || selected.iter().any(|value| !self.protocols.contains(value)) {
            return Err(());
        }
        upstream::end_to_end(headers)?;
        if single(headers, ACCEPT) != self.accept.to_str().ok() || protocols(headers)? != selected {
            return Err(());
        }
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        Ok(())
    }
}

pub(super) fn finish(
    handshake: Handshake,
    sender: TunnelSender,
    client: OnUpgrade,
    mut response: Response,
    mut dispatch: Dispatch,
    deadline: Deadline,
) -> Response {
    if handshake.check_response(response.headers_mut()).is_err() {
        dispatch.outcome = "failed";
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let origin = hyper::upgrade::on(&mut response);
    let (parts, body) = response.into_parts();
    {
        let mut state = dispatch.pool.lock();
        let name = &dispatch.routes.backends[dispatch.index].name;
        let backend = state
            .servers
            .get_mut(name)
            .expect("active WebSocket worker");
        backend.answered += 1;
        backend.last = Some((101, Instant::now()));
        if let Some(activity) = state.active.get_mut(&dispatch.id) {
            activity.status = Some(101);
            activity.outcome = "websocket";
        }
    }
    if sender
        .attach(async move {
            tokio::select! {
                biased;
                _ = deadline.elapsed() => {}
                _ = relay(client, origin, body, dispatch, deadline.clone()) => {}
            }
        })
        .is_err()
    {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    Response::from_parts(parts, Body::empty())
}

async fn relay(
    client: OnUpgrade,
    origin: OnUpgrade,
    origin_body: Body,
    mut dispatch: Dispatch,
    deadline: Deadline,
) {
    // Keep the HTTP upstream task alive until ownership of its socket transfers.
    let Ok((client, origin)) = tokio::try_join!(client, origin) else {
        dispatch.outcome = "failed";
        return;
    };
    drop(origin_body);
    let mut client = TunnelIo(TokioIo::new(client), deadline);
    let mut origin = TokioIo::new(origin);
    let copy = tokio::io::copy_bidirectional(&mut client, &mut origin);
    tokio::pin!(copy);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            result = &mut copy => {
                match result {
                    Ok((_sent, received)) => {
                        dispatch.bytes += received;
                        dispatch.outcome = "complete";
                    }
                    Err(_) => dispatch.outcome = "failed",
                }
                break;
            }
            _ = tick.tick() => {
                // Keep a draining worker's existing sessions until their
                // deadline, but cut off revoked/expired fabric membership.
                let authorized = {
                    let state = dispatch.pool.lock();
                    let old = &dispatch.routes.backends[dispatch.index];
                    state.routes.same_authority(&dispatch.routes)
                        && state.routes.backends.iter().enumerate().any(|(i, b)|
                            b.websocket && b.same_assignment(old) && matches!(
                                state.routes.membership(&state, i, Instant::now()), "online" | "configured"))
                };
                if !authorized {
                    break;
                }
            }
        }
    }
}
