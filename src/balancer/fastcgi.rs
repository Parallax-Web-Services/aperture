use std::io;
use std::path::{Component, Path, PathBuf};

use bytes::{Bytes, BytesMut};
use http_body::Body as _;
use http_body_util::BodyExt;
use laravel::axum::{
    body::Body,
    extract::Request,
    http::{
        HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header, request::Parts,
        uri::Authority,
    },
    response::Response,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::{Instant, timeout, timeout_at};

use super::upstream::Failure;
use crate::limits;
use crate::transport::{ClientAddress, TlsServerName};

const BEGIN: u8 = 1;
const END: u8 = 3;
const PARAMS: u8 = 4;
const STDIN: u8 = 5;
const STDOUT: u8 = 6;
const STDERR: u8 = 7;
const HEADER_LIMIT: usize = 32 * 1024;
const RESPONSE_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("request rejected by the PHP front-controller profile ({0})")]
pub(super) struct ClientError(pub StatusCode);

/// Only a dedicated origin process sets this after selecting a verified script.
/// Neither URI parameters nor forwarded HTTP fields can supply it.
#[derive(Clone)]
pub(super) struct Script {
    pub root: String,
    pub name: String,
    pub filename: String,
    pub secure: bool,
}

pub(super) struct Endpoint(PathBuf);
impl Endpoint {
    pub fn new(path: PathBuf) -> Result<Self, Failure> {
        let text = path.to_str().ok_or("PHP-FPM socket path must be UTF-8")?;
        if !path.is_absolute()
            || path.file_name().is_none()
            || text.len() >= 108
            || text.chars().any(char::is_control)
            || path.components().any(|c| c == Component::ParentDir)
        {
            return Err("PHP-FPM requires an absolute local Unix socket path".into());
        }
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub async fn send(&self, request: Request, timeouts: limits::RequestTimeouts) -> Result<Response, Failure> {
        timeout(timeouts.response, self.exchange(request, timeouts)).await?
    }

    async fn exchange(&self, request: Request, timeouts: limits::RequestTimeouts) -> Result<Response, Failure> {
        let deadline = Instant::now() + timeouts.request;
        let (parts, mut body) = request.into_parts();
        let declared = if let Some(value) = parts.headers.get(header::CONTENT_LENGTH) {
            Some(
                value
                    .to_str()
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .ok_or(ClientError(StatusCode::BAD_REQUEST))?,
            )
        } else {
            body.size_hint().exact()
        };
        // PHP reads CGI input using CONTENT_LENGTH. With chunked input the length
        // becomes known only after consuming the gateway's already-limited body.
        let max = if parts.extensions.get::<Script>().is_some() {
            limits::get().body_bytes
        } else {
            limits::PHP_BODY_BYTES
        };
        let length = match declared {
            Some(n) if n > max as u64 => {
                return Err(ClientError(StatusCode::PAYLOAD_TOO_LARGE).into());
            }
            Some(n) => n,
            None => {
                let collected = http_body_util::Limited::new(body, max).collect().await
                    .map_err(|e| if e.is::<http_body_util::LengthLimitError>() {
                        ClientError(StatusCode::PAYLOAD_TOO_LARGE)
                    } else { ClientError(StatusCode::BAD_REQUEST) })?;
                if collected.trailers().is_some() {
                    return Err(ClientError(StatusCode::BAD_REQUEST).into());
                }
                let bytes = collected.to_bytes();
                let n = bytes.len() as u64;
                body = Body::from(bytes);
                n
            }
        };
        let parameters = parameters(&parts, length)?;
        let mut socket = timeout(timeouts.connect, UnixStream::connect(&self.0)).await??;
        // RESPONDER, request ID 1, keep-connection flag clear. One attempt.
        write_record(&mut socket, BEGIN, &[0, 1, 0, 0, 0, 0, 0, 0]).await?;
        write_record(&mut socket, PARAMS, &parameters).await?;
        write_record(&mut socket, PARAMS, &[]).await?;
        let mut remaining = length;
        while let Some(frame) = body.frame().await {
            let data = frame?
                .into_data()
                .map_err(|_| ClientError(StatusCode::BAD_REQUEST))?;
            remaining = remaining
                .checked_sub(data.len() as u64)
                .ok_or(ClientError(StatusCode::BAD_REQUEST))?;
            for piece in data.chunks(u16::MAX as usize) {
                write_record(&mut socket, STDIN, piece).await?;
            }
        }
        if remaining != 0 {
            return Err(ClientError(StatusCode::BAD_REQUEST).into());
        }
        write_record(&mut socket, STDIN, &[]).await?;

        let mut stdout = Output {
            socket,
            records: 0,
            stderr_bytes: 0,
            stdout_closed: false,
        };
        let mut first = BytesMut::new();
        let header_end = loop {
            let previous = first.len();
            let data = stdout
                .next()
                .await?
                .ok_or_else(|| invalid("missing CGI response headers"))?;
            first.extend_from_slice(&data);
            let from = previous.saturating_sub(3);
            if let Some(index) = first[from..].windows(4).position(|s| s == b"\r\n\r\n") {
                let end = from + index + 4;
                if end <= HEADER_LIMIT {
                    break end;
                }
            }
            if first.len() >= HEADER_LIMIT {
                return Err(invalid("CGI response headers too large").into());
            }
        };
        let (status, headers, declared) = response_headers(&first.split_to(header_end))?;
        let suppressed = parts.method == Method::HEAD
            || matches!(status, StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED);
        let mut next = Some(first.freeze());
        let body = if suppressed || declared == Some(0) {
            while let Some(bytes) = next.take() {
                if !bytes.is_empty() {
                    return Err(invalid("unexpected CGI response body").into());
                }
                next = stdout.next().await?;
            }
            Body::empty()
        } else {
            let stream = async_stream::try_stream! {
                let mut count = 0;
                while let Some(bytes) = next.take() {
                    count += bytes.len();
                    if count > RESPONSE_LIMIT || declared.is_some_and(|n| count > n) {
                        Err(invalid("CGI response length exceeded"))?;
                    }
                    // Validate END_REQUEST before releasing the last declared bytes.
                    if declared == Some(count) {
                        if timeout_at(deadline, stdout.next()).await??.is_some() {
                            Err(invalid("CGI response exceeds Content-Length"))?;
                        }
                        if !bytes.is_empty() { yield bytes; }
                        break;
                    }
                    if !bytes.is_empty() { yield bytes; }
                    next = timeout_at(deadline, stdout.next()).await??;
                }
                if declared.is_some_and(|n| count != n) {
                    Err(invalid("incomplete CGI response"))?;
                }
            };
            streaming_body(stream)
        };
        let mut response = Response::new(body);
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        Ok(response)
    }
}

fn streaming_body(
    stream: impl futures_core::Stream<Item = io::Result<Bytes>> + Send + 'static,
) -> Body {
    Body::from_stream(stream)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

async fn write_record(socket: &mut UnixStream, kind: u8, payload: &[u8]) -> io::Result<()> {
    let len = u16::try_from(payload.len())
        .map_err(|_| invalid("FastCGI record too large"))?
        .to_be_bytes();
    socket
        .write_all(&[1, kind, 0, 1, len[0], len[1], 0, 0])
        .await?;
    socket.write_all(payload).await
}

fn put_length(params: &mut Vec<u8>, n: usize) {
    if n < 128 {
        params.push(n as u8);
    } else {
        params.extend_from_slice(&(0x8000_0000 | n as u32).to_be_bytes());
    }
}

fn parameter(params: &mut Vec<u8>, key: &str, value: &[u8]) -> Result<(), ClientError> {
    if params.len() + key.len() + value.len() + 8 > HEADER_LIMIT {
        return Err(ClientError(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE));
    }
    put_length(params, key.len());
    put_length(params, value.len());
    params.extend_from_slice(key.as_bytes());
    params.extend_from_slice(value);
    Ok(())
}

fn parameters(parts: &Parts, length: u64) -> Result<Vec<u8>, ClientError> {
    let bad = || ClientError(StatusCode::BAD_REQUEST);
    let mut hosts = parts.headers.get_all(header::HOST).iter();
    let host = hosts
        .next()
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| bad())?;
    let target = parts.uri.authority().map(|a| a.as_str());
    if hosts.next().is_some()
        || host
            .zip(target)
            .is_some_and(|(a, b)| !a.eq_ignore_ascii_case(b))
    {
        return Err(bad());
    }
    let host = target.or(host).unwrap_or("localhost");
    let authority: Authority = host.parse().map_err(|_| bad())?;
    if host.contains('@') || authority.host().is_empty() {
        return Err(bad());
    }
    let script = parts.extensions.get::<Script>();
    let https = script.map_or_else(|| parts.extensions.get::<TlsServerName>().is_some(), |s| s.secure);
    let server_port = authority
        .port_u16()
        .unwrap_or(if https { 443 } else { 80 })
        .to_string();
    let protocol = format!("{:?}", parts.version);
    let length = length.to_string();
    let mut params = Vec::new();
    for (key, value) in [
        ("GATEWAY_INTERFACE", "CGI/1.1"),
        ("SERVER_SOFTWARE", "Aperture"),
        ("SCRIPT_FILENAME", script.map_or("/app/public/index.php", |s| s.filename.as_str())),
        ("SCRIPT_NAME", script.map_or("/index.php", |s| s.name.as_str())),
        ("DOCUMENT_ROOT", script.map_or("/app/public", |s| s.root.as_str())),
        ("REQUEST_METHOD", parts.method.as_str()),
        (
            "REQUEST_URI",
            parts.uri.path_and_query().ok_or_else(bad)?.as_str(),
        ),
        ("QUERY_STRING", parts.uri.query().unwrap_or("")),
        ("SERVER_PROTOCOL", &protocol),
        ("SERVER_NAME", authority.host()),
        ("SERVER_PORT", &server_port),
        ("HTTP_HOST", host),
        ("REQUEST_SCHEME", if https { "https" } else { "http" }),
        ("CONTENT_LENGTH", &length),
    ] {
        parameter(&mut params, key, value.as_bytes())?;
    }
    if https {
        parameter(&mut params, "HTTPS", b"on")?;
    }
    if let Some(peer) = parts.extensions.get::<ClientAddress>() {
        parameter(
            &mut params,
            "REMOTE_ADDR",
            peer.0.ip().to_string().as_bytes(),
        )?;
        parameter(
            &mut params,
            "REMOTE_PORT",
            peer.0.port().to_string().as_bytes(),
        )?;
    }
    if let Some(value) = parts.headers.get(header::CONTENT_TYPE) {
        parameter(&mut params, "CONTENT_TYPE", value.as_bytes())?;
    }
    for name in parts.headers.keys() {
        let key = name.as_str();
        if matches!(key, "host" | "content-type" | "content-length" | "proxy")
            || key.starts_with("proxy-")
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            continue;
        }
        let key = format!("HTTP_{}", key.replace('-', "_").to_ascii_uppercase());
        let separator: &[u8] = if name == header::COOKIE { b"; " } else { b", " };
        let mut value = Vec::new();
        for (i, field) in parts.headers.get_all(name).iter().enumerate() {
            if i != 0 {
                value.extend_from_slice(separator);
            }
            value.extend_from_slice(field.as_bytes());
        }
        parameter(&mut params, &key, &value)?;
    }
    Ok(params)
}

fn response_headers(bytes: &[u8]) -> io::Result<(StatusCode, HeaderMap, Option<usize>)> {
    let mut slots = [httparse::EMPTY_HEADER; 100];
    let httparse::Status::Complete((_, fields)) =
        httparse::parse_headers(bytes, &mut slots).map_err(|_| invalid("invalid CGI headers"))?
    else {
        return Err(invalid("incomplete CGI headers"));
    };
    let mut status = None;
    let mut length = None;
    let mut headers = HeaderMap::new();
    for field in fields {
        let name = HeaderName::from_bytes(field.name.as_bytes())
            .map_err(|_| invalid("invalid CGI header name"))?;
        let value = HeaderValue::from_bytes(field.value)
            .map_err(|_| invalid("invalid CGI header value"))?;
        if name == "status" {
            let code = value
                .to_str()
                .ok()
                .and_then(|s| s.split_whitespace().next())
                .and_then(|code| StatusCode::from_bytes(code.as_bytes()).ok())
                .filter(|s| !s.is_informational())
                .ok_or_else(|| invalid("invalid CGI status"))?;
            if status.replace(code).is_some() {
                return Err(invalid("duplicate CGI status"));
            }
        } else {
            if name == header::CONTENT_LENGTH {
                let n = value
                    .to_str()
                    .ok()
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| invalid("invalid CGI Content-Length"))?;
                if length.replace(n).is_some() || n > RESPONSE_LIMIT {
                    return Err(invalid("invalid CGI Content-Length"));
                }
                // Match Apache's default CGI profile: verify the application's length
                // here and let the public HTTP transport frame the response itself.
                continue;
            }
            if name == header::TRANSFER_ENCODING {
                return Err(invalid("CGI transfer coding is unsupported"));
            }
            headers.append(name, value);
        }
    }
    Ok((
        status.unwrap_or_else(|| {
            if headers.contains_key(header::LOCATION) {
                StatusCode::FOUND
            } else {
                StatusCode::OK
            }
        }),
        headers,
        length,
    ))
}

struct Output {
    socket: UnixStream,
    records: usize,
    stderr_bytes: usize,
    stdout_closed: bool,
}
impl Output {
    async fn next(&mut self) -> io::Result<Option<Bytes>> {
        loop {
            self.records += 1;
            if self.records > 4096 {
                return Err(invalid("too many FastCGI records"));
            }
            let mut header = [0; 8];
            self.socket.read_exact(&mut header).await?;
            if header[0] != 1 || header[2..4] != [0, 1] {
                return Err(invalid("unexpected FastCGI version or request ID"));
            }
            let len = u16::from_be_bytes([header[4], header[5]]) as usize;
            let mut content = vec![0; len + header[6] as usize];
            self.socket.read_exact(&mut content).await?;
            content.truncate(len);
            match header[1] {
                STDOUT if len == 0 => self.stdout_closed = true,
                STDOUT if !self.stdout_closed => return Ok(Some(Bytes::from(content))),
                STDERR => {
                    self.stderr_bytes += len;
                    if self.stderr_bytes > 65536 {
                        return Err(invalid("excessive CGI stderr"));
                    }
                }
                END if len == 8 && content[..5] == [0; 5] => return Ok(None),
                _ => return Err(invalid("invalid FastCGI response record")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cgi_status_and_keeps_separate_cookies() {
        let (status, fields, length) = response_headers(
            b"Status: 201 Created\r\nSet-Cookie: first=a\r\nSet-Cookie: second=b\r\nContent-Length: 3\r\n\r\n"
        ).unwrap();
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(fields.get_all(header::SET_COOKIE).iter().count(), 2);
        assert_eq!(length, Some(3));
        assert!(!fields.contains_key(header::CONTENT_LENGTH));
        assert!(!fields.contains_key("status"));
    }

    #[test]
    fn rejects_ambiguous_response_framing() {
        for fields in [
            "Status: 200\r\nStatus: 204\r\n",
            "Status: 100 Continue\r\n",
            "Content-Length: 7\r\nContent-Length: 8\r\n",
            "Content-Length: 8388609\r\n",
            "Transfer-Encoding: chunked\r\n",
        ] {
            assert!(response_headers(format!("{fields}\r\n").as_bytes()).is_err());
        }
    }

    #[test]
    fn encodes_short_and_long_fastcgi_parameter_lengths_and_enforces_limit() {
        let mut bytes = Vec::new();
        parameter(&mut bytes, "A", &[b'x'; 128]).unwrap();
        assert_eq!(&bytes[..6], &[1, 128, 0, 0, 128, b'A']);
        assert_eq!(
            parameter(&mut bytes, "B", &vec![0; HEADER_LIMIT])
                .unwrap_err()
                .0,
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE
        );
    }
}
