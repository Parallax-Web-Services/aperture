//! Own one local development process for the lifetime of a foreground preview.
//! The child binds port zero and announces its actual address. Never reserve
//! and release a guessed port or route to a different listener after it exits.
use crate::balancer::Balancer;
use std::env;
use std::error::Error;
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Static,
    Laravel,
    WordPress,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Laravel => "laravel",
            Self::WordPress => "wordpress",
        }
    }

    pub fn php(self) -> bool {
        self != Self::Static
    }
}

pub struct Site {
    kind: Kind,
    root: PathBuf,
}

pub fn gateway_env() -> Option<&'static str> {
    [
        "APERTURE_BALANCER_CONFIG",
        "APERTURE_VHOST_DIR",
        "APERTURE_TRUSTED_PROXY",
        "APERTURE_WORKER_CONTROL_DIR",
        "APERTURE_STREAM_BIND",
        "APERTURE_CERTBOT_LIVE_DIR",
    ]
    .into_iter()
    .find(|name| env::var_os(name).is_some())
}

impl Site {
    pub fn resolve(options: &mut crate::cli::Serve) -> Result<Option<Self>> {
        let gateway_env = gateway_env();
        let site = if let Some(path) = &options.config {
            let Some(config) = crate::site_config::read(path)? else {
                return Ok(None);
            };
            if options.registry.is_some()
                || options.cert.is_some()
                || env::var_os("APERTURE_TLS_CERT").is_some()
            {
                return Err(
                    "Use a single HTTP listener for an Apache or Nginx static site preview.".into(),
                );
            }
            options.port = options.port.or(config.port);
            eprintln!(
                "Using {} {}:{} (local static preview)",
                config.dialect,
                path.display(),
                config.line
            );
            Self::new(Kind::Static, config.root)
        } else if let Some(path) = &options.directory {
            Self::new(Kind::Static, path.clone())
        } else if let Some(path) = &options.laravel {
            Self::new(Kind::Laravel, path.clone())
        } else if let Some(path) = &options.wordpress {
            Self::new(Kind::WordPress, path.clone())
        } else if options.welcome
            || options.registry.is_some()
            || gateway_env.is_some()
            || (options.linked_host.is_none()
                && (options.cert.is_some() || env::var_os("APERTURE_TLS_CERT").is_some()))
        {
            return Ok(None);
        } else if let Some(site) = Self::detect(&env::current_dir()?)? {
            site
        } else if options.linked_host.is_some() {
            return Err(
                "Run 'aperture link' from a Laravel, WordPress or static site directory.".into(),
            );
        } else {
            return Ok(None);
        };
        if let Some(name) = gateway_env {
            return Err(format!("Unset {name} before starting a local preview.").into());
        }
        if site.kind.php() && env::var_os("APERTURE_TLS_CERT").is_some() {
            return Err(
                "Unset APERTURE_TLS_CERT and APERTURE_TLS_KEY for a local PHP preview.".into(),
            );
        }
        Ok(Some(site))
    }

    fn new(kind: Kind, root: PathBuf) -> Self {
        Self { kind, root }
    }

    // Do not walk up to a parent project, scan arbitrary children or follow a
    // symlink to a different document root when no path was given.
    fn detect(root: &Path) -> Result<Option<Self>> {
        let laravel = root.join("artisan").is_file();
        let wp = root.join("wp-load.php").is_file() || root.join("wp-config.php").is_file();
        if laravel && wp {
            return Err("Found Laravel and WordPress. Choose 'aperture serve --laravel .' or 'aperture serve --wordpress .'.".into());
        }
        if laravel || wp {
            let kind = if laravel {
                Kind::Laravel
            } else {
                Kind::WordPress
            };
            if laravel && root.join("public").is_symlink() {
                return Err("The public directory is a symlink. Check its target before running 'aperture serve --laravel .'.".into());
            }
            return Ok(Some(Self::new(kind, root.into())));
        }
        if root.join("index.php").exists() || root.join("public/index.php").exists() {
            return Err("Unrecognized PHP site. Run 'aperture serve' from a Laravel or WordPress root, or specify a static folder.".into());
        }
        let mut folders = ["dist", "build", "public"].into_iter().filter(|name| {
            let dir = root.join(name);
            !dir.is_symlink() && dir.join("index.html").is_file()
        });
        let docroot = if let Some(folder) = folders.next() {
            if let Some(other) = folders.next() {
                return Err(format!("Multiple static sites. Choose 'aperture serve {folder}' or 'aperture serve {other}'.").into());
            }
            root.join(folder)
        } else if root.join("index.html").is_file() {
            if [
                "package.json",
                "composer.json",
                "node_modules",
                "vendor",
                "Cargo.toml",
            ]
            .iter()
            .any(|file| root.join(file).exists())
            {
                return Err("This looks like a source tree. Choose the public build directory with 'aperture serve dist'.".into());
            }
            root.to_owned()
        } else {
            return Ok(None);
        };
        Ok(Some(Self::new(Kind::Static, docroot)))
    }
}

pub struct Preview {
    _router: Option<tempfile::NamedTempFile>,
    child: Child,
    pub pool: Arc<Balancer>,
}

impl Preview {
    pub async fn start(site: Site, https: bool) -> Result<Self> {
        let Site { kind, root: path } = site;
        let root = path
            .canonicalize()
            .map_err(|e| format!("Cannot open {}. {e}", path.display()))?;
        if !root.is_dir() || root.parent().is_none() {
            return Err("Choose a dedicated site directory.".into());
        }
        eprintln!("Previewing {} at {}", kind.name(), root.display());
        let (mut child, address, router) = if kind.php() {
            let (child, address, router) = php(&root, kind, https).await?;
            (child, address, Some(router))
        } else {
            let (child, address) = static_worker(&root).await?;
            (child, address, None)
        };
        let address = address.parse::<SocketAddrV4>()?;
        if *address.ip() != Ipv4Addr::LOCALHOST || address.port() == 0 {
            return Err("Invalid preview listener.".into());
        }
        let pool = tokio::select! {
            result = Balancer::preview(address, kind) => result.map_err(|e| e.to_string())?,
            status = child.wait() => return Err(format!("Site process stopped ({})", status?).into()),
        };
        Ok(Self {
            child,
            pool,
            _router: router,
        })
    }

    pub async fn supervise(&mut self, gateway: impl Future<Output = Result<()>>) -> Result<()> {
        tokio::select! {
            status = self.child.wait() => Err(format!("Site process stopped ({}).", status?).into()),
            result = gateway => {
                let _ = self.child.kill().await;
                result
            }
        }
    }
}

async fn static_worker(root: &Path) -> Result<(Child, String)> {
    if root.join("index.php").exists()
        || root.join("artisan").exists()
        || root.join("wp-config.php").exists()
        || root.join("wp-load.php").exists()
    {
        return Err(
            "This looks like PHP. Use 'aperture serve --laravel .' or 'aperture serve --wordpress .' at the project root."
                .into(),
        );
    }
    if !root.join("index.html").is_file() {
        return Err(format!(
            "No index.html in {}. Point 'aperture serve' at your public build directory.",
            root.display()
        )
        .into());
    }
    let worker = env::current_exe()?.with_file_name("aperture-static");
    let mut child = Command::new(worker)
        .arg(root)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!("Cannot start aperture-static. Install all Aperture binaries together. {e}")
        })?;
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let line = timeout(Duration::from_secs(8), output.next_line()).await??
        .ok_or("Static sandbox failed. Install Bubblewrap (bwrap) and enable unprivileged user namespaces.")?;
    let address = line
        .strip_prefix("static http://")
        .ok_or("Unexpected static worker response.")?;
    Ok((child, address.to_owned()))
}

// Trusted local projects run as the developer. Keep the router outside the
// public tree and alive until PHP stops. Never create files in the project.
async fn php(
    root: &Path,
    kind: Kind,
    https: bool,
) -> Result<(Child, String, tempfile::NamedTempFile)> {
    let public = match kind {
        Kind::Laravel => {
            if !root.join("artisan").is_file()
                || !root.join("public/index.php").is_file()
                || !root.join("bootstrap/app.php").is_file()
            {
                return Err("Choose a Laravel project containing artisan, bootstrap/app.php and public/index.php.".into());
            }
            if !root.join("vendor/autoload.php").is_file() {
                return Err("Laravel dependencies are missing. Run 'composer install' in the project first.".into());
            }
            root.join("public")
        }
        Kind::WordPress => {
            if !["index.php", "wp-load.php", "wp-blog-header.php"]
                .iter()
                .all(|name| root.join(name).is_file())
                || !root.join("wp-includes").is_dir()
                || !root.join("wp-admin").is_dir()
            {
                return Err("Choose a WordPress root with index.php, wp-load.php, wp-blog-header.php, wp-admin and wp-includes.".into());
            }
            if !root.join("wp-config.php").is_file()
                && !root.parent().is_some_and(|dir| {
                    dir.join("wp-config.php").is_file() && !dir.join("wp-settings.php").exists()
                })
            {
                return Err("Set up wp-config.php with a local development database before serving WordPress.".into());
            }
            root.to_owned()
        }
        Kind::Static => unreachable!(),
    };
    let mut router = tempfile::Builder::new()
        .prefix("aperture-")
        .suffix(".php")
        .tempfile()?;
    router.write_all(include_bytes!("preview.php"))?;
    let mut child = Command::new(env::var_os("APERTURE_PHP").unwrap_or_else(|| "php".into()))
        .args(["-S", "127.0.0.1:0"])
        .arg(router.path())
        .current_dir(public)
        .env("APERTURE_PREVIEW_KIND", kind.name())
        .env("APERTURE_PREVIEW_HTTPS", if https { "on" } else { "off" })
        .env_remove("PHP_CLI_SERVER_WORKERS")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot start PHP. Check 'php --version'. {e}"))?;
    let mut output = BufReader::new(child.stderr.take().unwrap()).lines();
    let line = timeout(Duration::from_secs(8), output.next_line())
        .await??
        .ok_or("PHP stopped before opening a development port.")?;
    let address = line
        .split_once("Development Server (http://")
        .and_then(|(_, s)| s.strip_suffix(") started"))
        .ok_or_else(|| format!("PHP could not start. {line}"))?;
    tokio::spawn(async move {
        while let Ok(Some(line)) = output.next_line().await {
            if !(line.ends_with(" Accepted") || line.ends_with(" Closing")) {
                eprintln!("{line}");
            }
        }
    });
    Ok((child, address.to_owned(), router))
}
