//! Local HTTPS previews. Never edit trust stores, system DNS or project files.
use crate::{cli::Serve, transport::TlsServerName};
use laravel::axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
};
use laravel::console::clap::{self, Args};
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::{Duration, SystemTime};
use tokio::process::Command;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Args)]
#[command(
    after_help = "Examples:\n  aperture link\n  aperture link shop\n  aperture link shop.test --port 9443\n\nOpen the printed URL. For browser trust, set up mkcert first. Press Ctrl+C to stop."
)]
pub struct Link {
    /// Local name, e.g. shop or shop.test. Defaults to <folder>.localhost.
    name: Option<String>,
    /// HTTPS port. Tries 8443 first, then a free port.
    #[arg(short, long)]
    port: Option<u16>,
    /// Loopback status port. Tries 8081 first, then a free port.
    #[arg(long)]
    admin_port: Option<u16>,
}

impl Link {
    pub fn prepare(self) -> Result<Serve> {
        let project = env::current_dir()?;
        let host = hostname(self.name.as_deref(), &project)?;
        if let Some(name) = crate::preview::gateway_env().or_else(|| {
            ["APERTURE_TLS_CERT", "APERTURE_TLS_KEY"]
                .into_iter()
                .find(|name| env::var_os(name).is_some())
        }) {
            return Err(format!("Unset {name} before starting a local HTTPS preview.").into());
        }
        Ok(Serve {
            linked_host: Some(host),
            port: self.port,
            admin_port: self.admin_port,
            ..Serve::default()
        })
    }
}

fn hostname(name: Option<&str>, project: &Path) -> Result<String> {
    let bad_name = "Choose a local name like 'shop', 'shop.localhost' or 'shop.test'.";
    let host = match name {
        Some(name) if name.contains('.') => name.to_owned(),
        Some(name) => format!("{name}.localhost"),
        None => {
            let folder = project
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(bad_name)?;
            let slug = folder
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("-");
            format!("{slug}.localhost")
        }
    };
    let host = crate::vhost::hostname(&host).ok_or(bad_name)?;
    if !host.ends_with(".localhost") && !host.ends_with(".test") {
        return Err(bad_name.into());
    }
    Ok(host)
}

async fn run(command: &mut Command) -> io::Result<Output> {
    command.kill_on_drop(true).stdin(Stdio::null());
    tokio::time::timeout(Duration::from_secs(20), command.output()).await?
}

// Check the nearest existing ancestor before creating the cache or asking mkcert
// to create a local CA. A symlinked data directory must stay outside the site too.
fn external(path: &Path, project: &Path) -> Result<()> {
    if path.is_absolute()
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        for parent in path.ancestors() {
            match parent.canonicalize() {
                Ok(location) if !location.starts_with(project) => return Ok(()),
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
    Err(format!(
        "Choose a certificate directory outside the project. Check {}.",
        path.display()
    )
    .into())
}

fn cache(host: &str, project: &Path) -> Result<(PathBuf, File)> {
    let data = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .filter(|p| p.is_absolute())
        .ok_or("Set HOME or XDG_DATA_HOME to an absolute directory outside this project.")?;
    let dir = data.join("parallax/aperture/https").join(host);
    external(&dir, project)?;
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)?;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
        || dir.canonicalize()?.starts_with(project)
    {
        return Err(format!(
            "Use a private certificate directory (0700) outside this project: {}",
            dir.display()
        )
        .into());
    }
    let lock = File::open(&dir)?;
    lock.try_lock()
        .map_err(|_| format!("Another link is preparing {host}. Try again."))?;
    Ok((dir, lock))
}

pub async fn certificate(host: &str) -> Result<(PathBuf, PathBuf)> {
    let project = &env::current_dir()?;
    let (dir, _lock) = cache(host, project)?;
    let ca = match run(Command::new("mkcert").arg("-CAROOT")).await {
        Ok(out) if out.status.success() => {
            let root = PathBuf::from(String::from_utf8(out.stdout)?.trim());
            external(&root, project)?;
            Some(root.join("rootCA.pem"))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        _ => return Err("Could not find the local CA. Check 'mkcert -CAROOT'.".into()),
    };
    let kind = if ca.is_some() { "mkcert" } else { "self" };
    let cert = dir.join(format!("{kind}.pem"));
    let key = dir.join(format!("{kind}-key.pem"));

    // Renew a day early. Switching to mkcert, or rotating its CA, also issues a fresh pair.
    let tomorrow = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs()
        + 86400;
    let valid = key
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.mode() & 0o077 == 0)
        && cert.symlink_metadata().is_ok_and(|m| m.is_file())
        && crate::transport::load_key(&cert, &key).is_ok()
        && run(Command::new("openssl")
            .args(["verify", "-partial_chain", "-trusted"])
            .arg(ca.as_ref().unwrap_or(&cert))
            .args(["-attime", &tomorrow.to_string(), "-verify_hostname", host])
            .arg(&cert))
        .await
        .is_ok_and(|out| out.status.success());
    if !valid {
        let stage = tempfile::tempdir_in(&dir)?;
        let mut issue = if ca.is_some() {
            let mut cmd = Command::new("mkcert");
            cmd.args([
                "-ecdsa",
                "-cert-file",
                "cert.pem",
                "-key-file",
                "key.pem",
                host,
            ]);
            cmd
        } else {
            let mut cmd = Command::new("openssl");
            cmd.env("OPENSSL_CONF", "/dev/null").args([
                "req",
                "-new",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:P-256",
                "-nodes",
                "-days",
                "30",
                "-subj",
                "/CN=Aperture local preview",
                "-addext",
                "basicConstraints=critical,CA:FALSE",
                "-addext",
                "extendedKeyUsage=serverAuth",
                "-addext",
                &format!("subjectAltName=DNS:{host}"),
                "-keyout",
                "key.pem",
                "-out",
                "cert.pem",
            ]);
            cmd
        };
        let result = run(issue.current_dir(stage.path()))
            .await
            .map_err(|e| format!("Install mkcert or OpenSSL to create a local certificate. {e}"))?;
        if !result.status.success() {
            return Err(format!(
                "Cannot issue a local certificate for {host}. {}",
                String::from_utf8_lossy(&result.stderr)
            )
            .into());
        }
        let source_key = stage.path().join("key.pem");
        let source_cert = stage.path().join("cert.pem");
        fs::set_permissions(&source_key, fs::Permissions::from_mode(0o600))?;
        crate::transport::load_key(&source_cert, &source_key)?;
        fs::rename(source_key, &key)?;
        fs::rename(source_cert, &cert)?;
    }
    if ca.is_some() {
        eprintln!(
            "Using mkcert. If your browser warns, review 'mkcert -install' on your development machine."
        );
    } else {
        eprintln!(
            "Self-signed certificate. For browser trust, install mkcert, run 'mkcert -install' and restart this preview."
        );
    }
    if host.ends_with(".test") {
        eprintln!("For this name, map {host} to 127.0.0.1 in your hosts file or local DNS.");
    }
    eprintln!("Certificate  {}", cert.display());
    Ok((cert, key))
}

// Only the linked site listener can mark a request. The admin listener still
// accepts loopback authorities alone, and the PHP worker receives the real port.
#[derive(Clone)]
pub struct Verified(());

pub fn guard(stream: Router, host: &str, port: u16) -> Router {
    stream.layer(middleware::from_fn_with_state(
        (host.to_owned(), format!("{host}:{port}"), port == 443),
        check,
    ))
}

async fn check(
    State((host, authority, default_port)): State<(String, String, bool)>,
    mut request: Request,
    next: middleware::Next,
) -> Response {
    let matches = |value: &str| {
        value.eq_ignore_ascii_case(&authority)
            || (default_port && value.eq_ignore_ascii_case(&host))
    };
    let sni = request
        .extensions()
        .get::<TlsServerName>()
        .and_then(|s| s.0.as_deref());
    let target = request.uri().authority();
    let mut headers = request.headers().get_all(header::HOST).iter();
    let header = headers.next();
    if !sni.is_some_and(|s| s.eq_ignore_ascii_case(&host))
        || (target.is_none() && header.is_none())
        || target.is_some_and(|a| !matches(a.as_str()))
        || header.is_some_and(|h| !h.to_str().is_ok_and(matches))
        || headers.next().is_some()
    {
        return StatusCode::MISDIRECTED_REQUEST.into_response();
    }
    request.extensions_mut().insert(Verified(()));
    next.run(request).await
}
