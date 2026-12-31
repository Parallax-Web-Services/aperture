use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aperture::encoding::{AcceptEncoding, compressible};

use laravel::axum::{
    body::Body,
    http::{HeaderMap, Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use percent_encoding::percent_decode_str;
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
use rustix::io::Errno;
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;

pub fn open_beneath(root: &File, path: &Path) -> rustix::io::Result<File> {
    let fd = match openat2(
        root,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    ) {
        // Some systemd syscall filters do not implement openat2. Keep the
        // same no-symlink, beneath-root and no-mount-crossing guarantees.
        Err(Errno::NOSYS) => return open_components(root, path),
        other => other?,
    };
    Ok(File::from(fd))
}

fn open_components(root: &File, path: &Path) -> rustix::io::Result<File> {
    use rustix::fs::{AtFlags, StatxFlags, openat, statx};
    use std::path::Component;

    fn mount(file: &File) -> rustix::io::Result<u64> {
        let info = statx(file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
        if info.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
            return Err(Errno::NOTSUP);
        }
        Ok(info.stx_mnt_id)
    }
    let expected = mount(root)?;
    let mut parent = root.try_clone().map_err(|_| Errno::MFILE)?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        let name = match part {
            Component::Normal(name) => name,
            Component::CurDir => continue,
            _ => return Err(Errno::ACCESS),
        };
        let flags = OFlags::CLOEXEC | OFlags::NOFOLLOW | if parts.peek().is_some() {
            OFlags::PATH | OFlags::DIRECTORY
        } else {
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY
        };
        let child = File::from(openat(&parent, name, flags, Mode::empty())?);
        if mount(&child)? != expected {
            return Err(Errno::XDEV);
        }
        parent = child;
    }
    Ok(parent)
}

fn open_status(error: Errno) -> StatusCode {
    match error {
        Errno::NOENT | Errno::NOTDIR => StatusCode::NOT_FOUND,
        Errno::ACCESS | Errno::PERM | Errno::LOOP | Errno::XDEV | Errno::NXIO => {
            StatusCode::FORBIDDEN
        }
        Errno::NAMETOOLONG => StatusCode::URI_TOO_LONG,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

pub(crate) fn relative_path(raw: &str) -> Result<PathBuf, StatusCode> {
    if raw.len() > 4096 {
        return Err(StatusCode::URI_TOO_LONG);
    }
    let mut path = PathBuf::new();
    for part in raw.split('/').filter(|s| !s.is_empty()) {
        let bytes = part.as_bytes();
        for (i, byte) in bytes.iter().enumerate() {
            if *byte == b'%'
                && !bytes
                    .get(i + 1..i + 3)
                    .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
            {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
        let name = percent_decode_str(part)
            .decode_utf8()
            .map_err(|_| StatusCode::BAD_REQUEST)?;
        if name.contains('/') {
            return Err(StatusCode::NOT_FOUND);
        }
        if name.contains('\\') || name.bytes().any(|b| b.is_ascii_control()) {
            return Err(StatusCode::BAD_REQUEST);
        }
        match name.as_ref() {
            "." => {}
            ".." => {
                if !path.pop() {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            s if s.starts_with('.') => return Err(StatusCode::FORBIDDEN),
            s => path.push(s),
        }
    }
    if path.as_os_str().is_empty() {
        path.push(".");
    }
    Ok(path)
}

fn content_type(path: &Path) -> Option<&'static str> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "html" | "htm" => "text/html",
            "css" => "text/css",
            "js" | "mjs" => "text/javascript",
            "txt" => "text/plain",
            "json" => "application/json",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "svg" => "image/svg+xml",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "ico" => "image/x-icon",
            "woff2" => "font/woff2",
            "mp4" => "video/mp4",
            "mp3" => "audio/mpeg",
            "m4a" => "audio/mp4",
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "webm" => "video/webm",
            "woff" => "font/woff",
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            "eot" => "application/vnd.ms-fontobject",
            "xml" => "text/xml",
            "bmp" => "image/bmp",
            "avif" => "image/avif",
            "pdf" => "application/pdf",
            "vtt" => "text/vtt",
            _ => return None,
        },
    )
}

fn header_text(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}

fn date(headers: &HeaderMap, name: header::HeaderName) -> Option<SystemTime> {
    // Apache's date parser uses zero as its invalid-date sentinel.
    httpdate::parse_http_date(header_text(headers, name)?)
        .ok()
        .filter(|time| *time != UNIX_EPOCH)
}

fn precondition(
    headers: &HeaderMap,
    modified: SystemTime,
    now: SystemTime,
    strong_date: bool,
    etag: Option<&str>,
) -> Option<StatusCode> {
    let date_usable = strong_date || !headers.contains_key(header::RANGE);
    if let Some(value) = header_text(headers, header::IF_MATCH) {
        if value.trim() != "*" {
            return Some(StatusCode::PRECONDITION_FAILED);
        }
    } else if date_usable
        && date(headers, header::IF_UNMODIFIED_SINCE).is_some_and(|time| modified > time)
    {
        return Some(StatusCode::PRECONDITION_FAILED);
    }
    if let Some(value) = header_text(headers, header::IF_NONE_MATCH) {
        if value.trim() == "*" || etag.is_some_and(|tag| weak_etag_matches(value, tag)) {
            return Some(StatusCode::NOT_MODIFIED);
        }
    } else if date_usable
        && date(headers, header::IF_MODIFIED_SINCE)
            .is_some_and(|time| modified <= time && time <= now)
    {
        return Some(StatusCode::NOT_MODIFIED);
    }
    None
}

fn weak_etag_matches(value: &str, tag: &str) -> bool {
    let tag = tag.strip_prefix("W/").unwrap_or(tag);
    let mut quoted = false;
    let mut start = 0;
    for (i, byte) in value.bytes().enumerate() {
        match byte {
            b'"' => quoted = !quoted,
            b',' if !quoted => {
                let part = value[start..i].trim();
                if part.strip_prefix("W/").unwrap_or(part) == tag {
                    return true;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    if quoted {
        return false;
    }
    let part = value[start..].trim();
    part.strip_prefix("W/").unwrap_or(part) == tag
}

enum Range {
    Full,
    Bytes(u64, u64),
    Unsatisfiable,
}

fn byte_range(parts: &Parts, length: u64, modified: SystemTime, strong_date: bool) -> Range {
    if length == 0
        || (parts.headers.contains_key(header::IF_RANGE)
            && (!strong_date || date(&parts.headers, header::IF_RANGE) != Some(modified)))
    {
        return Range::Full;
    }
    let Some(spec) =
        header_text(&parts.headers, header::RANGE).and_then(|value| value.strip_prefix("bytes="))
    else {
        return Range::Full;
    };
    let Some((first, last)) = spec.split_once('-') else {
        return Range::Full;
    };
    if !first
        .bytes()
        .chain(last.bytes())
        .all(|b| b.is_ascii_digit())
    {
        return Range::Full;
    }
    let (start, end) = match (first.is_empty(), last.is_empty()) {
        (true, true) => return Range::Full,
        (true, false) => {
            let suffix = last.parse().unwrap_or(u64::MAX);
            (length.saturating_sub(suffix), length.saturating_sub(1))
        }
        (false, _) => {
            let start = first.parse().unwrap_or(u64::MAX);
            let end = last.parse().unwrap_or(u64::MAX);
            if end < start {
                return Range::Full;
            }
            (start, end.min(length.saturating_sub(1)))
        }
    };
    if start >= length {
        Range::Unsatisfiable
    } else {
        Range::Bytes(start, end)
    }
}

pub fn respond(root: &File, parts: &Parts) -> Response {
    if parts.method != Method::GET && parts.method != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, HEAD")],
        )
            .into_response();
    }
    serve_file(root, parts).unwrap_or_else(IntoResponse::into_response)
}

fn serve_file(root: &File, parts: &Parts) -> Result<Response, StatusCode> {
    serve_path(root, parts, relative_path(parts.uri.path())?)
}

pub(crate) fn serve_path(root: &File, parts: &Parts, mut path: PathBuf) -> Result<Response, StatusCode> {
    if parts.method != Method::GET && parts.method != Method::HEAD {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let mut file = open_beneath(root, &path).map_err(open_status)?;
    let mut metadata = file
        .metadata()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if metadata.is_dir() {
        if !parts.uri.path().ends_with('/') {
            // Keep redirects on the public origin even when the gateway rewrites Host.
            let mut location = format!("/{}/", parts.uri.path().trim_start_matches('/'));
            if let Some(query) = parts.uri.query() {
                location.push('?');
                location.push_str(query);
            }
            return Ok((
                StatusCode::MOVED_PERMANENTLY,
                [(header::LOCATION, location)],
            )
                .into_response());
        }
        file = open_beneath(&file, Path::new("index.html")).map_err(|error| {
            if error == Errno::NOENT {
                StatusCode::FORBIDDEN
            } else {
                open_status(error)
            }
        })?;
        path.push("index.html");
        metadata = file
            .metadata()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    } else if parts.uri.path().ends_with('/') && !path.ends_with("index.html") {
        return Err(StatusCode::NOT_FOUND);
    }
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(StatusCode::FORBIDDEN);
    }
    let mime = content_type(&path).ok_or(StatusCode::FORBIDDEN)?;
    let encoding = AcceptEncoding::parse(&parts.headers).map_err(|_| StatusCode::BAD_REQUEST)?;
    let mut selected = "identity";
    let mut selected_quality = encoding.quality(selected);
    let mut vary = false;
    let source_modified = metadata.modified().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if compressible(mime) {
        // Candidates are opened and checked inside the same sandbox and root.
        // Prefer br, zstd, gzip in that order for equal client weights.
        for (coding, suffix) in [("br", ".br"), ("zstd", ".zst"), ("gzip", ".gz")] {
            let mut variant_path = path.as_os_str().to_os_string();
            variant_path.push(suffix);
            let Ok(variant) = open_beneath(root, Path::new(&variant_path)) else { continue };
            let Ok(info) = variant.metadata() else { continue };
            if !info.is_file() || info.nlink() != 1 || info.len() == 0
                || !info.modified().is_ok_and(|time| time >= source_modified)
            {
                continue;
            }
            vary = true;
            let q = encoding.quality(coding);
            if q > 0 && (q > selected_quality || (q == selected_quality && selected == "identity")) {
                selected = coding;
                selected_quality = q;
                file = variant;
                metadata = info;
            }
        }
    }
    if selected_quality == 0 {
        return Ok((StatusCode::NOT_ACCEPTABLE, [(header::VARY, "Accept-Encoding")]).into_response());
    }
    // HTTP dates have one-second precision.
    let now = SystemTime::now();
    let modified = metadata
        .modified()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .max(source_modified)
        .clamp(UNIX_EPOCH, now);
    let modified = httpdate::HttpDate::from(modified);
    let mut response = Response::builder().header(header::LAST_MODIFIED, modified.to_string());
    // Preserve the original Apache differential profile for assets with no
    // variants. For negotiated assets use distinct weak representation tags.
    let etag = vary.then(|| format!("W/\"{:x}-{:x}-{:x}-{:x}-{:x}-{selected}\"",
        metadata.dev(), metadata.ino(), metadata.len(), metadata.mtime(), metadata.mtime_nsec()));
    if let Some(tag) = &etag {
        response = response.header(header::VARY, "Accept-Encoding").header(header::ETAG, tag.as_str());
    }
    if selected != "identity" {
        response = response.header(header::CONTENT_ENCODING, selected);
    }
    let modified = SystemTime::from(modified);
    let strong_date = now.duration_since(modified).unwrap_or_default().as_secs() >= 60;
    if let Some(status) = precondition(&parts.headers, modified, now, strong_date, etag.as_deref()) {
        return Ok(response.status(status).body(Body::empty()).unwrap());
    }
    let size = metadata.len();
    let length = match byte_range(parts, size, modified, strong_date) {
        Range::Full => size,
        Range::Unsatisfiable => {
            return Ok(response
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .body(Body::empty())
                .unwrap());
        }
        Range::Bytes(start, end) => {
            file.seek(SeekFrom::Start(start))
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            response = response
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
            end - start + 1
        }
    };
    let body = if parts.method == Method::HEAD || length == 0 {
        Body::empty()
    } else {
        Body::from_stream(ReaderStream::with_capacity(
            tokio::fs::File::from_std(file).take(length),
            16 * 1024,
        ))
    };
    Ok(response
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, length)
        .header(header::ACCEPT_RANGES, "bytes")
        .body(body)
        .unwrap())
}

#[cfg(test)]
mod component_tests {
    use super::*;

    #[test]
    fn component_opens_reject_links_and_parent_paths() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("safe")).unwrap();
        std::fs::write(root.path().join("safe/file"), "data").unwrap();
        std::os::unix::fs::symlink("safe", root.path().join("link")).unwrap();
        std::os::unix::fs::symlink("file", root.path().join("safe/link")).unwrap();
        let dir = File::open(root.path()).unwrap();
        assert!(open_components(&dir, Path::new("safe/file")).is_ok());
        for bad in ["link/file", "safe/link", "safe/../safe/file", "/safe/file"] {
            assert!(open_components(&dir, Path::new(bad)).is_err());
        }
    }
}
