//! Interactive entry points. Service units and existing Laravel commands keep
//! their original arguments, environment, exit codes and output formats.
use laravel::console::clap::{self, CommandFactory, Parser};
use std::env;
use std::error::Error;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use crate::{DatabasePing, VhostAdd, VhostBind, Vhosts, balancer};

#[derive(Parser)]
#[command(
    name = "aperture",
    version,
    about = "Serve a site and manage an Aperture web server.",
    after_help = "Try it:\n  aperture serve               Detect this project\n  aperture serve public        Preview a static site\n  aperture link shop           Preview https://shop.localhost\n  aperture status              Check the running server\n\nGuides: https://aperture.parallax.link/docs/cli"
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Start a local server. Press Ctrl+C to stop.
    Serve(Serve),
    /// Preview this project at a local HTTPS address.
    Link(crate::link::Link),
    /// Show uptime, requests and workers on the local gateway.
    Status {
        /// Port printed next to the status URL.
        #[arg(long)]
        admin_port: Option<u16>,
    },
    /// Register a hostname or connect a parked hostname to a site.
    Vhost {
        #[command(subcommand)]
        command: Host,
        /// Registry directory shared with 'serve --registry'.
        #[arg(long, global = true)]
        registry: Option<PathBuf>,
    },
    /// Show the state of a worker or drain and resume traffic.
    Worker(balancer::worker::WorkerCommand),
    /// Check a named database connection or the configured default.
    #[command(name = "db:ping")]
    Ping(DatabasePing),
    /// Run a site origin inside an existing account sandbox.
    Origin { config: PathBuf },
}

#[derive(clap::Subcommand)]
enum Host {
    /// Park a hostname, or register it for a site declared in the pool.
    Add {
        #[command(flatten)]
        host: VhostAdd,
        /// Routing file declaring the site.
        #[arg(long, requires = "site")]
        config: Option<PathBuf>,
    },
    /// Activate a parked hostname once the gateway has a ready worker.
    Bind {
        #[command(flatten)]
        host: VhostBind,
        /// Port of the running gateway's administration listener.
        #[arg(long)]
        admin_port: Option<u16>,
    },
}

#[derive(Default, clap::Args)]
#[command(
    after_help = "Examples:\n  aperture serve\n  aperture serve dist --port 9000\n  aperture serve --laravel .\n  aperture serve --wordpress .\n  aperture serve --config site.conf\n  aperture serve --config pool.json --registry hosts\n\nDetects Laravel, WordPress and static sites here. Only run PHP projects you trust.\nUse --welcome to skip detection. Local previews use loopback only."
)]
pub struct Serve {
    /// Public static directory containing index.html.
    #[arg(conflicts_with_all = ["laravel", "config", "registry"])]
    pub directory: Option<PathBuf>,
    /// Run a trusted Laravel app with PHP's local development server.
    #[arg(long, value_name = "PROJECT", conflicts_with_all = ["config", "registry", "cert"])]
    pub laravel: Option<PathBuf>,
    /// Run a trusted WordPress installation with PHP.
    #[arg(long, value_name = "PROJECT", conflicts_with_all = ["directory", "laravel", "config", "registry", "cert"])]
    pub wordpress: Option<PathBuf>,
    /// Show the welcome page without running this project.
    #[arg(long, conflicts_with_all = ["directory", "laravel", "wordpress", "config", "registry"])]
    pub welcome: bool,
    #[arg(skip)]
    pub linked_host: Option<String>,
    /// Aperture pool JSON or a supported Nginx or Apache static site file.
    #[arg(long, short)]
    pub config: Option<PathBuf>,
    /// Directory containing registered hostnames.
    #[arg(long)]
    pub registry: Option<PathBuf>,
    /// Site port. Tries 8080 first, then a free port.
    #[arg(short, long)]
    pub port: Option<u16>,
    /// Status port. Tries 8081 first, then a free port.
    #[arg(long)]
    pub admin_port: Option<u16>,
    /// PEM certificate chain for HTTPS.
    #[arg(long, requires = "key")]
    pub cert: Option<PathBuf>,
    /// Private key matching the certificate.
    #[arg(long, requires = "cert")]
    pub key: Option<PathBuf>,
}

pub fn port(value: Option<u16>, name: &str, default: u16) -> io::Result<u16> {
    match value {
        Some(p) => Ok(p),
        None if env::var_os(name).is_some() => crate::port(name),
        None => Ok(default),
    }
}

pub fn registry(path: Option<&Path>) -> io::Result<Option<Vhosts>> {
    match path {
        Some(dir) => Vhosts::open(std::path::absolute(dir)?).map(Some),
        None => Vhosts::from_env(),
    }
}

pub enum Start {
    Done(ExitCode),
    Console,
    Server(Option<Serve>),
}

pub fn parse() -> Result<Start, Box<dyn Error>> {
    let arg = env::args_os().nth(1);
    // Services pipe stdout and expect two machine-readable listener lines.
    if arg.is_none() && !io::stdout().is_terminal() {
        return Ok(Start::Server(None));
    }
    if arg.is_none() || (arg.as_deref() == Some("list".as_ref()) && env::args_os().len() == 2) {
        Cli::command().print_help()?;
        return Ok(Start::Done(ExitCode::SUCCESS));
    }
    if matches!(
        arg.as_deref().and_then(|a| a.to_str()),
        Some("worker" | "db:ping" | "vhost:add" | "vhost:bind")
    ) {
        return Ok(Start::Console);
    }
    let action = Cli::parse().action;
    match action {
        Action::Link(link) => return Ok(Start::Server(Some(link.prepare()?))),
        Action::Serve(options) => return Ok(Start::Server(Some(options))),
        Action::Origin { config } => {
            crate::limits::configure()?;
            tokio::runtime::Runtime::new()?
                .block_on(balancer::origin::run(config.into_os_string()))?;
        }
        Action::Status { admin_port } => {
            crate::limits::configure()?;
            let port = port(admin_port, "APERTURE_ADMIN_PORT", 8081)?;
            let report = tokio::runtime::Runtime::new()?.block_on(balancer::readiness::status(port))
                .map_err(|e| format!("Cannot read Aperture status on port {port}. {e}\nCheck the port with 'aperture status --help'."))?;
            print!("{report}");
        }
        Action::Vhost {
            command,
            registry: dir,
        } => {
            crate::limits::configure()?;
            if let (Host::Add { .. }, Some(dir)) = (&command, &dir) {
                use std::os::unix::fs::DirBuilderExt;
                if !dir.exists() {
                    std::fs::DirBuilder::new().mode(0o700).create(dir)?;
                }
            }
            let registry = registry(dir.as_deref())?.ok_or("Choose a registry, for example --registry hosts. Use the same directory with 'aperture serve'.")?;
            let result = match command {
                Host::Add { host, config } => host.register(&registry, config)?,
                Host::Bind { host, admin_port } => {
                    let port = port(admin_port, "APERTURE_ADMIN_PORT", 8081)?;
                    tokio::runtime::Runtime::new()?.block_on(registry.bind(
                        &host.hostname,
                        &host.site,
                        port,
                    ))?
                }
            };
            println!("{result}");
        }
        // These are parsed by Laravel. They also appear in 'aperture help'.
        Action::Worker(_) | Action::Ping(_) => return Ok(Start::Console),
    }
    Ok(Start::Done(ExitCode::SUCCESS))
}

pub async fn welcome() -> laravel::axum::response::Html<String> {
    let mut html = aperture::pages::document("Welcome", "", "");
    html.push_str(r#"<main class="wrap notice"><article><p class="state">LOCAL SERVER</p>
<h1><span>Aperture is running.</span></h1>
<p>Press Ctrl+C in your terminal to stop this server.</p>
<p>Run <code>aperture serve</code> in a trusted Laravel, WordPress or static site directory. You can also choose a folder with <code>aperture serve public</code>.</p>
<p><a href="https://aperture.parallax.link/docs/cli">Read the CLI guide</a></p>
</article></main>"#);
    laravel::axum::response::Html(html)
}

pub fn key(options: &Serve) -> Result<Option<Arc<rustls::sign::CertifiedKey>>, Box<dyn Error>> {
    match (&options.cert, &options.key) {
        (Some(cert), Some(key)) => Ok(Some(Arc::new(crate::transport::load_key(cert, key)?))),
        _ => crate::transport::configured_key(),
    }
}
