//! Own one local development process for the lifetime of a foreground preview.
//! The child binds port zero and announces its actual address. Never reserve
//! and release a guessed port or route to a different listener after it exits.
use crate::balancer::Balancer;
use std::env;
use std::error::Error;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Preview {
    child: Child,
    pub pool: Arc<Balancer>,
}

impl Preview {
    pub async fn start(path: &Path, laravel: bool) -> Result<Self> {
        let root = path
            .canonicalize()
            .map_err(|e| format!("Cannot open {}. {e}", path.display()))?;
        if !root.is_dir() || root.parent().is_none() {
            return Err("Choose a dedicated site directory.".into());
        }
        let (mut child, address) = if laravel {
            php(&root).await?
        } else {
            static_worker(&root).await?
        };
        let address = address.parse::<SocketAddrV4>()?;
        if *address.ip() != Ipv4Addr::LOCALHOST || address.port() == 0 {
            return Err("Invalid preview listener.".into());
        }
        let pool = tokio::select! {
            result = Balancer::preview(address, laravel) => result.map_err(|e| e.to_string())?,
            status = child.wait() => return Err(format!("Site process stopped ({})", status?).into()),
        };
        Ok(Self { child, pool })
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
    if root.join("index.php").exists() || root.join("artisan").exists() {
        return Err(
            "This looks like PHP. Run 'aperture serve --laravel .' from your Laravel project."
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

// This explicitly selected project runs as the developer, like 'artisan serve'.
// It is never enabled by discovering files in the current working directory.
async fn php(root: &Path) -> Result<(Child, String)> {
    let router =
        root.join("vendor/laravel/framework/src/Illuminate/Foundation/resources/server.php");
    if !root.join("artisan").is_file() || !root.join("public/index.php").is_file() {
        return Err("Choose a Laravel project containing artisan and public/index.php.".into());
    }
    if !router.is_file() || !root.join("vendor/autoload.php").is_file() {
        return Err(
            "Laravel dependencies are missing. Run 'composer install' in the project first.".into(),
        );
    }
    let mut child = Command::new(env::var_os("APERTURE_PHP").unwrap_or_else(|| "php".into()))
        .args(["-S", "127.0.0.1:0"])
        .arg(router)
        .current_dir(root.join("public"))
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
    Ok((child, address.to_owned()))
}
