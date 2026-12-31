//! Loopback site worker. An operator launches one process per site in a
//! read-only mount namespace containing that site and at most one FPM socket.
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{
    compression,
    fastcgi::{ClientError, Endpoint, Script},
    upstream,
};
use crate::{files, ingress, limits, transport::Listener};
use laravel::axum::{
    Router,
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode as Code, header, uri::Authority},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio::sync::watch;

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Panel,
    Infinity,
    Wordpress,
    Php,
    FrontController,
    Redirect,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    prefix: String,
    root: PathBuf,
    csp: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    params: BTreeMap<String, String>,
    target: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    hosts: Vec<String>,
    port: u16,
    mode: Mode,
    root: Option<PathBuf>,
    socket: Option<PathBuf>,
    uploads: Option<PathBuf>,
    destination: Option<String>,
    review: Option<Review>,
    session_script: Option<String>,
    #[serde(default)]
    local: bool,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    rules: Vec<Rule>,
    #[serde(default)]
    redirects: BTreeMap<String, String>,
    #[serde(default)]
    deny_prefixes: Vec<String>,
}

fn validate(c: &Config) -> Result<(), Box<dyn std::error::Error>> {
    let php = matches!(
        c.mode,
        Mode::Panel | Mode::Wordpress | Mode::Php | Mode::FrontController
    );
    if c.hosts.is_empty()
        || c.port == 0
        || c.hosts
            .iter()
            .any(|h| h.is_empty() || h.contains(['/', ':', '@']))
        || c.socket.is_some() != php
        || c.root.is_some() != (c.mode != Mode::Redirect)
        || c.destination.is_some() != (c.mode == Mode::Redirect)
        || c.local && c.mode != Mode::Panel
        || c.session_script.is_some() && c.mode != Mode::Wordpress
        || c.preview && c.mode != Mode::Wordpress
        || c.review.is_some() && c.mode != Mode::Panel
        || c.mode == Mode::Wordpress && c.uploads.is_none()
        || c.rules
            .iter()
            .any(|r| r.params.is_empty() || !r.target.starts_with('/'))
    {
        return Err("invalid origin profile".into());
    }
    for path in c
        .root
        .iter()
        .chain(c.uploads.iter())
        .chain(c.review.iter().map(|r| &r.root))
    {
        if !path.is_absolute() || !path.is_dir() {
            return Err("missing origin directory".into());
        }
    }
    if let Some(r) = &c.review {
        if !r.prefix.starts_with("/review/")
            || r.prefix.len() < 24
            || r.prefix.ends_with('/')
            || r.csp.is_empty()
        {
            return Err("invalid private review".into());
        }
        HeaderValue::from_str(&r.csp)?;
    }
    if let Some(socket) = &c.socket {
        Endpoint::new(socket.clone()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub async fn run(path: OsString) -> Result<(), Box<dyn std::error::Error>> {
    let cfg: Config = serde_json::from_slice(&std::fs::read(path)?)?;
    validate(&cfg)?;
    let local = cfg.local;
    let listener = Listener::bind(Ipv4Addr::LOCALHOST.into(), cfg.port, None).await?;
    let cfg = Arc::new(cfg);
    let router = Router::new().fallback(move |req: Request| {
        let cfg = cfg.clone();
        async move { handle(&cfg, req).await }
    });
    let router = if local {
        router
    } else {
        ingress::mount(router, Ipv4Addr::LOCALHOST.into())
    };
    let (stop, rx) = watch::channel(());
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::spawn(async move {
        tokio::select! { _=term.recv()=>{}, _=tokio::signal::ctrl_c()=>{} }
        let _ = stop.send(());
    });
    listener.serve(router, rx).await?;
    Ok(())
}

type Reply = Result<Response, Code>;

fn redirect(status: Code, target: &str) -> Reply {
    let value = HeaderValue::from_str(target).map_err(|_| Code::BAD_REQUEST)?;
    Ok((status, [(header::LOCATION, value)]).into_response())
}

fn set(res: &mut Response, key: &'static str, value: &'static str) {
    res.headers_mut()
        .insert(key, HeaderValue::from_static(value));
}

fn available(cfg: &Config) -> bool {
    use std::os::unix::fs::FileTypeExt;
    cfg.root.as_ref().is_none_or(|p| {
        File::open(p).is_ok_and(|dir| {
            let index = if cfg.mode == Mode::Infinity {
                "index.html"
            } else {
                "index.php"
            };
            files::open_beneath(&dir, Path::new(index)).is_ok()
                || (cfg.mode == Mode::Php
                    && files::open_beneath(&dir, Path::new("index.html")).is_ok())
        })
    }) && cfg
        .socket
        .as_ref()
        .is_none_or(|s| s.metadata().is_ok_and(|m| m.file_type().is_socket()))
}

async fn handle(cfg: &Config, mut req: Request) -> Response {
    let Ok(authority) = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .parse::<Authority>()
    else {
        return Code::BAD_REQUEST.into_response();
    };
    if !cfg
        .hosts
        .iter()
        .any(|h| h.eq_ignore_ascii_case(authority.host()))
        || authority.as_str().contains('@')
    {
        return Code::MISDIRECTED_REQUEST.into_response();
    }
    if req.uri().path() == "/_pcp_aperture_ready" {
        return if available(cfg) {
            Code::NO_CONTENT
        } else {
            Code::SERVICE_UNAVAILABLE
        }
        .into_response();
    }
    if req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|n| n.to_str().ok()?.parse::<usize>().ok())
        .is_some_and(|n| n > limits::get().body_bytes)
    {
        return Code::PAYLOAD_TOO_LARGE.into_response();
    }
    let raw = req.uri().path();
    let path = match files::relative_path(raw) {
        Err(_)
            if cfg.mode == Mode::Panel
                && matches!(
                    raw,
                    "/.well-known/oauth-authorization-server"
                        | "/.well-known/oauth-protected-resource"
                        | "/.well-known/oauth-protected-resource/mcp"
                ) =>
        {
            raw[1..].to_owned()
        }
        Ok(p) if p == Path::new(".") => String::new(),
        Ok(p) => p.to_string_lossy().into_owned(),
        Err(code) => return code.into_response(),
    };
    // The gateway has already validated the client IP. Don't allow an
    // application to interpret the cleartext loopback hop as public HTTP.
    for name in [
        "x-forwarded-for",
        "x-forwarded-proto",
        "x-forwarded-host",
        "x-real-ip",
        "forwarded",
    ] {
        req.headers_mut().remove(name);
    }
    let mut res = match cfg.mode {
        Mode::Infinity => infinity(cfg, req, &path),
        Mode::Panel => panel(cfg, req, &path).await,
        Mode::Redirect => redirect(Code::MOVED_PERMANENTLY, cfg.destination.as_deref().unwrap()),
        _ => application(cfg, req, &path).await,
    }
    .unwrap_or_else(IntoResponse::into_response);
    if cfg.mode == Mode::Infinity {
        set(
            &mut res,
            "referrer-policy",
            "strict-origin-when-cross-origin",
        );
        set(&mut res, "x-content-type-options", "nosniff");
    }
    if cfg.session_script.is_some() {
        set(&mut res, "cache-control", "private, no-store");
        set(&mut res, "x-robots-tag", "noindex, nofollow, noarchive");
    }
    if cfg.preview {
        res.headers_mut().append("content-security-policy",
            HeaderValue::from_static("default-src 'self' data: blob:; script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:; style-src 'self' 'unsafe-inline'; connect-src 'self'; form-action 'self'; base-uri 'self'"));
        set(&mut res, "x-dns-prefetch-control", "off");
        set(&mut res, "referrer-policy", "no-referrer");
    }
    res
}

fn public_file(root: &Path, req: Request, path: &str, cache: Option<&'static str>) -> Reply {
    let dir = File::open(root).map_err(|_| Code::NOT_FOUND)?;
    let (parts, _) = req.into_parts();
    let mut res = if parts.uri.path().strip_prefix('/') == Some(path) {
        files::respond(&dir, &parts)
    } else {
        files::serve_path(&dir, &parts, PathBuf::from(path))?
    };
    if let Some(cache) = cache {
        set(&mut res, "cache-control", cache)
    }
    match res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        Some("text/html") => set(&mut res, "content-type", "text/html; charset=utf-8"),
        Some("text/xml") => set(&mut res, "content-type", "text/xml; charset=utf-8"),
        Some("text/plain") => set(&mut res, "content-type", "text/plain; charset=utf-8"),
        Some("text/javascript") => set(&mut res, "content-type", "application/javascript"),
        _ => {}
    }
    Ok(res)
}

fn legacy<'a>(cfg: &'a Config, query: &str) -> Option<&'a str> {
    cfg.rules
        .iter()
        .find(|rule| {
            rule.params.iter().all(|(key, value)| {
                query
                    .split('&')
                    .filter_map(|a| a.split_once('='))
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .is_some_and(|(_, v)| v == value)
            })
        })
        .map(|rule| rule.target.as_str())
}

fn infinity(cfg: &Config, req: Request, path: &str) -> Reply {
    let query = req.uri().query().unwrap_or("");
    if matches!(path, "" | "index.php") {
        if let Some(target) = legacy(cfg, query) {
            let mut res = redirect(Code::MOVED_PERMANENTLY, target)?;
            if path.is_empty() {
                set(&mut res, "cache-control", "no-cache");
            }
            return Ok(res);
        }
    }
    if let Some(target) = cfg.redirects.get(&path.to_ascii_lowercase()) {
        let with_query = if path.ends_with(".php") || query.is_empty() {
            target.clone()
        } else {
            format!("{target}?{query}")
        };
        return redirect(Code::MOVED_PERMANENTLY, &with_query);
    }
    let root = cfg.root.as_ref().unwrap();
    let policy = compression::Policy::capture(&req, true);
    let (mut res, cache) = if let Some(relative) = path.strip_prefix("wp-content/uploads/") {
        let ext = relative
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "mp3" | "mp4" | "m4a" | "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "pdf"
        ) {
            return Err(Code::NOT_FOUND);
        }
        let media = cfg.uploads.as_ref().ok_or(Code::NOT_FOUND)?;
        (public_file(media, req, relative, None)?, "max-age=604800")
    } else {
        let (file, cache) = if path.starts_with("assets/") {
            (
                path.to_owned(),
                if path.ends_with(".js") || path.ends_with(".css") {
                    "no-cache"
                } else {
                    "max-age=86400"
                },
            )
        } else if path.starts_with("media/") {
            let file = ["jpg", "webp", "png"]
                .iter()
                .map(|ext| format!("{path}.{ext}"))
                .find(|p| root.join(p).is_file())
                .ok_or(Code::NOT_FOUND)?;
            (file, "max-age=86400")
        } else if matches!(path, "sitemap.xml" | "robots.txt") {
            (path.to_owned(), "max-age=3600")
        } else if path.starts_with("wp-content/") {
            return Err(Code::NOT_FOUND);
        } else if path.is_empty() {
            ("index.html".into(), "no-cache")
        } else {
            (format!("{path}/index.html"), "no-cache")
        };
        (public_file(root, req, &file, None)?, cache)
    };
    // Only immutable files selected above are eligible for compression.
    // Preserve revalidation on HTML and unversioned scripts.
    set(&mut res, "cache-control", "public");
    let (mut parts, body) = res.into_parts();
    let body = policy.apply(&mut parts, body, false);
    parts
        .headers
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    Ok(Response::from_parts(parts, body))
}

fn review(cfg: &Review, req: Request, path: &str) -> Reply {
    let prefix = cfg.prefix.trim_start_matches('/');
    let file = if path == prefix {
        if !req.uri().path().ends_with('/') {
            return redirect(Code::FOUND, &format!("{}/", cfg.prefix));
        }
        "index.html"
    } else {
        path.strip_prefix(prefix)
            .and_then(|p| p.strip_prefix('/'))
            .ok_or(Code::NOT_FOUND)?
    };
    let mut res = public_file(&cfg.root, req, file, Some("private, no-store"))?;
    res.headers_mut().insert(
        "content-security-policy",
        HeaderValue::from_str(&cfg.csp).map_err(|_| Code::INTERNAL_SERVER_ERROR)?,
    );
    set(
        &mut res,
        "x-robots-tag",
        "noindex, nofollow, noarchive, noimageindex",
    );
    set(&mut res, "x-content-type-options", "nosniff");
    set(&mut res, "x-frame-options", "DENY");
    set(&mut res, "referrer-policy", "no-referrer");
    if file.ends_with(".woff2") || file.ends_with(".woff") || file.ends_with(".ttf") {
        set(&mut res, "access-control-allow-origin", "*");
    }
    Ok(res)
}

async fn panel(cfg: &Config, req: Request, path: &str) -> Reply {
    let root = cfg.root.as_ref().unwrap();
    if path.starts_with("review/") {
        return review(cfg.review.as_ref().ok_or(Code::NOT_FOUND)?, req, path);
    }
    if matches!(path, "transfers.js" | "style.css" | "parallax-mark.svg") {
        return public_file(root, req, path, None);
    }
    php(cfg, req, root, "index.php", None).await
}

fn login_asset(path: &str) -> bool {
    if matches!(
        path,
        "wp-login.php" | "wp-admin/load-styles.php" | "wp-admin/load-scripts.php"
    ) {
        return true;
    }
    let mut parts = path.split('/');
    matches!(parts.next(), Some("wp-admin" | "wp-includes"))
        && matches!(parts.next(), Some("css" | "js" | "images" | "fonts"))
        && matches!(
            path.rsplit('.').next(),
            Some(
                "css"
                    | "js"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "svg"
                    | "woff"
                    | "woff2"
                    | "ttf"
                    | "gif"
                    | "ico"
            )
        )
}

fn denied(path: &str) -> bool {
    path.split('/').any(|part| {
        part == "wp-config.php"
            || part.starts_with("wp-config.php.")
            || part.starts_with("wp-config.php~")
            || part == "error_log"
            || part.starts_with("error_log.")
            || part.ends_with(".sql")
            || part.ends_with(".sql.gz")
            || part.ends_with(".log")
            || part.ends_with(".log.gz")
    })
}

async fn application(cfg: &Config, req: Request, path: &str) -> Reply {
    let root = cfg
        .root
        .as_ref()
        .unwrap()
        .canonicalize()
        .map_err(|_| Code::SERVICE_UNAVAILABLE)?;
    if cfg.mode == Mode::FrontController {
        return php(cfg, req, &root, "index.php", None).await;
    }
    let lower = path.to_ascii_lowercase();
    if denied(&lower)
        || cfg
            .deny_prefixes
            .iter()
            .any(|p| lower == p.trim_end_matches('/') || lower.starts_with(p))
    {
        return Err(Code::NOT_FOUND);
    }
    if let Some(script) = &cfg.session_script {
        if matches!(lower.as_str(), "xmlrpc.php" | "wp-cron.php") {
            return Err(Code::FORBIDDEN);
        }
        // Login assets must never fall through to a private application route.
        if login_asset(path) {
            if path.ends_with(".php") {
                return php(cfg, req, &root, path, None).await;
            }
            return public_file(&root, req, path, None);
        }
        {
            let mut check = Request::new(Body::empty());
            *check.uri_mut() = "/_session".parse().unwrap();
            for name in [header::HOST, header::COOKIE, header::USER_AGENT] {
                for v in req.headers().get_all(&name) {
                    check.headers_mut().append(name.clone(), v.clone());
                }
            }
            if let Some(peer) = req.extensions().get::<crate::transport::ClientAddress>() {
                check.extensions_mut().insert(*peer);
            }
            let approved = php(cfg, check, &root, "check-session.php", Some(script)).await?;
            match approved.status() {
                Code::NO_CONTENT => {}
                Code::UNAUTHORIZED => return redirect(Code::FOUND, "/wp-login.php"),
                Code::FORBIDDEN => return Err(Code::FORBIDDEN),
                _ => return Err(Code::SERVICE_UNAVAILABLE),
            }
        }
    }
    if let Some(file) = path.strip_prefix("wp-content/uploads/") {
        let uploads = cfg.uploads.as_ref().ok_or(Code::NOT_FOUND)?;
        if lower.contains(".php") || lower.contains(".phar") || lower.contains(".phtml") {
            return Err(Code::NOT_FOUND);
        }
        let mut res = public_file(uploads, req, file, None)?;
        set(&mut res, "x-content-type-options", "nosniff");
        return Ok(res);
    }
    let dir = File::open(&root).map_err(|_| Code::SERVICE_UNAVAILABLE)?;
    let metadata = |name: &str| {
        files::open_beneath(&dir, Path::new(name))
            .ok()
            .and_then(|f| f.metadata().ok())
    };
    if path.is_empty() {
        if cfg.mode == Mode::Php && !metadata("index.php").is_some_and(|m| m.is_file()) {
            return public_file(&root, req, "index.html", None);
        }
        return php(cfg, req, &root, "index.php", None).await;
    }
    if let Some(info) = metadata(path) {
        if info.is_dir() {
            if !req.uri().path().ends_with('/') {
                let query = req.uri().query().map_or(String::new(), |q| format!("?{q}"));
                return redirect(
                    Code::MOVED_PERMANENTLY,
                    &format!("/{}/{query}", req.uri().path().trim_start_matches('/')),
                );
            }
            let name = format!("{path}/index.php");
            if metadata(&name).is_some_and(|m| m.is_file()) {
                return php(cfg, req, &root, &name, None).await;
            }
            return public_file(&root, req, path, None);
        }
        if !info.is_file() || req.uri().path().ends_with('/') {
            return Err(Code::NOT_FOUND);
        }
        if path.ends_with(".php") {
            return php(cfg, req, &root, path, None).await;
        }
        if lower.contains(".php") || lower.contains(".phtml") || lower.contains(".phar") {
            return Err(Code::NOT_FOUND);
        }
        return public_file(&root, req, path, None);
    }
    if lower.ends_with(".php") {
        return Err(Code::NOT_FOUND);
    }
    php(cfg, req, &root, "index.php", None).await
}

async fn php(
    cfg: &Config,
    mut req: Request,
    root: &Path,
    name: &str,
    session: Option<&str>,
) -> Reply {
    let filename = if let Some(script) = session {
        // The operator supplies a fixed PHP-only helper outside the document root.
        script.to_owned()
    } else {
        let dir = File::open(root).map_err(|_| Code::SERVICE_UNAVAILABLE)?;
        let file = files::open_beneath(&dir, Path::new(name)).map_err(|_| Code::NOT_FOUND)?;
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Err(Code::NOT_FOUND);
        }
        root.join(name)
            .to_str()
            .ok_or(Code::BAD_REQUEST)?
            .to_owned()
    };
    upstream::end_to_end(req.headers_mut()).map_err(|_| Code::BAD_REQUEST)?;
    req.extensions_mut().insert(Script {
        filename,
        root: root.to_str().ok_or(Code::BAD_REQUEST)?.to_owned(),
        name: format!("/{name}"),
        secure: !cfg.local,
    });
    let fpm =
        Endpoint::new(cfg.socket.clone().unwrap()).map_err(|_| Code::INTERNAL_SERVER_ERROR)?;
    let mut response = fpm
        .send(req, limits::RequestTimeouts::default())
        .await
        .map_err(|err| {
            if let Some(ClientError(code)) = err.downcast_ref::<ClientError>() {
                return *code;
            }
            eprintln!("FastCGI request failed: {err}");
            if err.is::<tokio::time::error::Elapsed>() {
                Code::GATEWAY_TIMEOUT
            } else {
                Code::BAD_GATEWAY
            }
        })?;
    upstream::end_to_end(response.headers_mut()).map_err(|_| Code::BAD_GATEWAY)?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_paths_and_login_assets() {
        assert!(login_asset("wp-admin/css/login.min.css"));
        assert!(!login_asset("wp-content/uploads/image.png"));
        assert!(!login_asset("wp-admin/users.php"));
        assert!(denied("wp-config.php.bak"));
        assert!(denied("stuff/dump.sql.gz"));
        assert!(files::relative_path("/wp-content/uploads/%2eenv").is_err());
        assert!(files::relative_path("/%2e%2e/sibling").is_err());
    }
    #[tokio::test]
    async fn denied_directories_and_missing_login_assets_do_not_reach_php() {
        let root = tempfile::tempdir().unwrap();
        let c: Config = serde_json::from_value(serde_json::json!({
            "mode":"wordpress","root":root.path(),"hosts":["site.test"],"port":19912,
            "deny_prefixes":["cgi-bin/"],"session_script":"/private/helper.php"
        }))
        .unwrap();
        for path in [
            "/cgi-bin/",
            "/cgi-bin/readme.txt",
            "/wp-admin/css/missing.css",
            "/wp-login.php",
        ] {
            let req = Request::get(path)
                .header("host", "site.test")
                .body(Body::empty())
                .unwrap();
            assert_eq!(handle(&c, req).await.status(), 404);
        }
    }

    #[tokio::test]
    async fn static_release_rules_and_ranges() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("events")).unwrap();
        std::fs::write(root.path().join("events/index.html"), "events here").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.path().join("events/link")).unwrap();
        let c: Config = serde_json::from_value(serde_json::json!({
            "mode":"infinity","root":root.path(),"hosts":["site.test"],"port":19912,
            "rules":[{"params":{"p":"42"},"target":"/events/"}]
        }))
        .unwrap();
        validate(&c).unwrap();
        let request = |path: &str| {
            Request::get(path)
                .header("host", "site.test")
                .body(Body::empty())
                .unwrap()
        };
        assert_eq!(
            handle(&c, request("/?p=42")).await.headers()["location"],
            "/events/"
        );
        for path in ["/events", "/events/"] {
            let mut req = request(path);
            req.headers_mut()
                .insert(header::RANGE, "bytes=0-2".parse().unwrap());
            let response = handle(&c, req).await;
            assert_eq!(response.status(), 206);
            assert_eq!(response.headers()["content-range"], "bytes 0-2/11");
        }
        assert!(
            files::open_beneath(&File::open(root.path()).unwrap(), Path::new("events/link"))
                .is_err()
        );
        let other = Request::get("/events/")
            .header("host", "other.test")
            .body(Body::empty())
            .unwrap();
        assert_eq!(handle(&c, other).await.status(), 421);
    }
}
