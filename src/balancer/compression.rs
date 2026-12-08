//! Opt-in streaming gzip for explicitly public, non-sensitive responses.
use std::io::{self, Write};

use aperture::encoding::{AcceptEncoding, compressible};
use bytes::Bytes;
use flate2::{Compression, write::GzEncoder};
use http_body::Body as _;
use http_body_util::BodyExt;
use laravel::axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, response::Parts},
};

const MIN_BYTES: u64 = 256;
const CHUNK_BYTES: usize = 16 * 1024;

fn cache_directives(headers: &HeaderMap) -> Option<Vec<String>> {
    let mut directives = Vec::new();
    for value in headers.get_all(header::CACHE_CONTROL) {
        // Do not guess about quoted values (which may themselves contain a
        // comma). This conservative profile leaves those responses unchanged.
        let value = value.to_str().ok()?;
        if value.contains('"') {
            return None;
        }
        for item in value.split(',').map(str::trim) {
            directives.push(item.to_ascii_lowercase());
        }
    }
    Some(directives)
}

fn named(directives: &[String], name: &str) -> bool {
    directives.iter().any(|directive|
        directive.split('=').next().is_some_and(|key| key.trim() == name))
}

fn public_response(headers: &HeaderMap) -> bool {
    let Some(directives) = cache_directives(headers) else { return false };
    directives.iter().any(|d| d == "public")
        && !["private", "no-store", "no-cache", "no-transform"]
            .iter().any(|name| named(&directives, name))
        && !headers.contains_key(header::SET_COOKIE)
}

fn add_vary(headers: &mut HeaderMap, name: &'static str) {
    let present = headers.get_all(header::VARY).iter().any(|v| {
        v.to_str().ok().is_some_and(|value|
            value.split(',').map(str::trim)
                .any(|field| field == "*" || field.eq_ignore_ascii_case(name)))
    });
    if !present {
        headers.append(header::VARY, HeaderValue::from_static(name));
    }
}

pub(super) struct Policy {
    enabled: bool,
    head: bool,
    safe_request: bool,
    encodings: Option<AcceptEncoding>,
}

impl Policy {
    pub fn capture(request: &Request, enabled: bool) -> Self {
        let enabled = enabled && matches!(*request.method(), Method::GET | Method::HEAD);
        let headers = request.headers();
        let safe_request = enabled
            && request.uri().query().is_none()
            && ![
                header::COOKIE, header::AUTHORIZATION, header::PROXY_AUTHORIZATION,
                header::RANGE, header::IF_RANGE, header::IF_MATCH, header::IF_NONE_MATCH,
                header::IF_MODIFIED_SINCE, header::IF_UNMODIFIED_SINCE,
            ].iter().any(|name| headers.contains_key(name))
            && cache_directives(headers).is_some_and(|d| !named(&d, "no-transform"));
        Self {
            enabled,
            head: request.method() == Method::HEAD,
            safe_request,
            encodings: enabled.then(|| AcceptEncoding::parse(headers).ok()).flatten(),
        }
    }

    pub fn apply(self, parts: &mut Parts, body: Body, declared_trailers: bool) -> Body {
        if !self.enabled || parts.status != StatusCode::OK
            || parts.headers.contains_key(header::CONTENT_ENCODING)
            || parts.headers.contains_key(header::CONTENT_RANGE)
        {
            return body;
        }
        let Some(encodings) = self.encodings else { return body };
        let identity = encodings.quality("identity");
        let gzip = encodings.quality("gzip");

        let content_type = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok());
        let length = parts.headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .or_else(|| body.size_hint().exact().filter(|_| !self.head));
        let candidate = !declared_trailers
            && public_response(&parts.headers)
            && content_type.is_some_and(compressible)
            && length.is_none_or(|n| n >= MIN_BYTES);
        if candidate {
            add_vary(&mut parts.headers, "Accept-Encoding");
            add_vary(&mut parts.headers, "Cookie");
            add_vary(&mut parts.headers, "Authorization");
        }

        if candidate && self.safe_request && gzip > 0 && gzip >= identity {
            parts.headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            for name in [
                "content-length", "etag", "last-modified", "accept-ranges",
                "content-md5", "digest", "content-digest", "repr-digest",
            ] {
                parts.headers.remove(name);
            }
            return if self.head { Body::empty() } else { stream_gzip(body) };
        }

        if identity == 0 {
            // An explicitly excluded identity representation must not be
            // replaced with compression that violates the security policy.
            parts.status = StatusCode::NOT_ACCEPTABLE;
            parts.headers.clear();
            parts.headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
            parts.headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return Body::empty();
        }
        body
    }
}

fn stream_gzip(mut body: Body) -> Body {
    let stream = async_stream::try_stream! {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(io::Error::other)?;
            let data = frame.into_data().map_err(|_| {
                io::Error::other("unexpected upstream trailers during gzip encoding")
            })?;
            for chunk in data.chunks(CHUNK_BYTES) {
                encoder.write_all(chunk)?;
                // Flush in bounded chunks to preserve streaming/backpressure.
                encoder.flush()?;
                let encoded = std::mem::take(encoder.get_mut());
                if !encoded.is_empty() {
                    yield Bytes::from(encoded);
                }
                tokio::task::yield_now().await;
            }
        }
        let tail = encoder.finish()?;
        if !tail.is_empty() {
            yield Bytes::from(tail);
        }
    };
    body_from_stream(stream)
}

fn body_from_stream(
    stream: impl futures_core::Stream<Item = io::Result<Bytes>> + Send + 'static,
) -> Body {
    Body::from_stream(stream)
}
