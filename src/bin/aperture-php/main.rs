use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::io::{self, Seek, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aperture::site_sandbox::{bubblewrap, cap_resource, mount_read_only, runtime_libraries};
use laravel::console::clap::{self, Parser};
use rustix::fs::{Mode, OFlags, StatVfsMountFlags, fstatvfs, open};
use rustix::io::{FdFlags, dup, fcntl_setfd};
use rustix::process::{Resource, getegid, geteuid};
use tokio::signal::unix::{SignalKind, signal};

const FPM: &str = "/usr/sbin/php-fpm8.5";
const EXT_DIR: &str = "/usr/lib/php/20250925";
const MODULES: [&str; 6] = ["ctype", "dom", "fileinfo", "iconv", "mbstring", "tokenizer"];
const INNER: &str = "--start-in-site-sandbox";
const SCRATCH: [(&str, u64); 3] = [
    ("/tmp", 8 << 20),
    ("/app/storage", 8 << 20),
    ("/app/bootstrap/cache", 2 << 20),
];

/// Start a PHP 8.5 FPM site with a private Unix socket and a read-only Laravel release.
#[derive(Parser)]
struct Options {
    release: PathBuf,
    /// New socket path in an existing private directory owned by the operator.
    #[arg(long)]
    socket: PathBuf,
    /// Operator-supplied Bubblewrap executable with size-limited tmpfs support.
    #[arg(long, default_value = "/usr/bin/bwrap")]
    bwrap: PathBuf,
}

fn main() -> io::Result<()> {
    if env::args_os().skip(1).eq([INNER]) {
        return start_fpm();
    }
    let options = Options::parse();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(launch(options))
}

// Remove only the endpoint created by this invocation, including on startup failure.
struct SocketPath(PathBuf, u64, u64);
impl Drop for SocketPath {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.0).is_ok_and(|m| m.dev() == self.1 && m.ino() == self.2) {
            let _ = fs::remove_file(&self.0);
        }
    }
}

async fn launch(options: Options) -> io::Result<()> {
    let parent = options
        .socket
        .parent()
        .ok_or_else(|| io::Error::other("missing socket directory"))?;
    let dir = fs::symlink_metadata(parent)?;
    if !options.socket.is_absolute()
        || !dir.is_dir()
        || dir.uid() != geteuid().as_raw()
        || dir.mode() & 0o077 != 0
    {
        return Err(io::Error::other(
            "use an absolute socket path in an operator-owned private directory",
        ));
    }
    let executable = env::current_exe()?;
    let mut libraries = BTreeSet::new();
    let mut sandbox = bubblewrap(&options.bwrap.canonicalize()?);
    for path in std::iter::once(executable.as_path()).chain([Path::new(FPM)]) {
        libraries.extend(runtime_libraries(path)?);
    }
    sandbox.arg("--ro-bind").arg(FPM).arg("/fpm");
    for name in MODULES {
        let path = Path::new(EXT_DIR).join(format!("{name}.so"));
        libraries.extend(runtime_libraries(&path)?);
        sandbox
            .arg("--ro-bind")
            .arg(path)
            .arg(format!("/modules/{name}.so"));
    }
    for path in libraries {
        sandbox.arg("--ro-bind").arg(&path).arg(&path);
    }
    let init = open(&executable, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    let release = open(
        &options.release,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    mount_read_only(&mut sandbox, &init, "/init")?;
    mount_read_only(&mut sandbox, &release, "/app")?;
    let mut config = tempfile::tempfile()?;
    config.write_all(include_bytes!("fpm.conf"))?;
    config.rewind()?;
    fcntl_setfd(&config, FdFlags::empty())?;
    sandbox
        .arg("--ro-bind-data")
        .arg(config.as_raw_fd().to_string())
        .arg("/fpm.conf");
    sandbox.args([
        "--dev-bind",
        "/dev/null",
        "/dev/null",
        "--ro-bind",
        "/usr/share/zoneinfo",
        "/usr/share/zoneinfo",
        "--dir",
        "/run",
    ]);
    for (path, bytes) in SCRATCH {
        sandbox
            .arg("--size")
            .arg(bytes.to_string())
            .args(["--tmpfs", path]);
    }
    sandbox.args([
        "--dir",
        "/app/storage/logs",
        "--remount-ro",
        "/",
        "--chdir",
        "/app",
        "--",
        "/init",
        INNER,
    ]);
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let listener = UnixListener::bind(&options.socket)?;
    let metadata = fs::symlink_metadata(&options.socket)?;
    let _guard = SocketPath(options.socket.clone(), metadata.dev(), metadata.ino());
    fs::set_permissions(&options.socket, fs::Permissions::from_mode(0o600))?;
    sandbox.stdin(Stdio::from(OwnedFd::from(listener)));
    let mut child = tokio::process::Command::from(sandbox)
        .kill_on_drop(true)
        .spawn()?;
    let status = tokio::select! {
        status = child.wait() => Some(status?),
        _ = terminate.recv() => None,
        _ = interrupt.recv() => None,
    };
    match status {
        None => child.kill().await,
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(io::Error::other(format!(
            "PHP-FPM sandbox exited with {status}"
        ))),
    }
}

fn start_fpm() -> io::Result<()> {
    let app = File::open("/app")?;
    if geteuid().as_raw() != 65534
        || getegid().as_raw() != 65534
        || !fstatvfs(&app)?.f_flag.contains(StatVfsMountFlags::RDONLY)
        || !Path::new("/app/public/index.php").is_file()
        || !Path::new("/app/vendor/autoload.php").is_file()
    {
        return Err(io::Error::other(
            "expected a read-only Laravel release and its installed dependencies",
        ));
    }
    for (path, ceiling) in SCRATCH {
        let stat = fstatvfs(File::open(path)?)?;
        let bytes = stat.f_blocks.saturating_mul(stat.f_frsize);
        if stat.f_flag.contains(StatVfsMountFlags::RDONLY) || bytes == 0 || bytes > ceiling {
            return Err(io::Error::other(format!(
                "invalid site scratch mount at {path}"
            )));
        }
    }
    for (res, cap) in [
        (Resource::Nofile, 96),
        (Resource::As, 384 << 20),
        (Resource::Core, 0),
        (Resource::Fsize, 8 << 20),
    ] {
        cap_resource(res, cap)?;
    }
    // FPM replaces standard input during initialization. Use its socket inheritance
    // mechanism with a separate descriptor; the site has no writable host mounts.
    let fd = dup(io::stdin())?;
    if !File::from(dup(&fd)?).metadata()?.file_type().is_socket() {
        return Err(io::Error::other("expected the inherited FastCGI listener"));
    }
    fcntl_setfd(&fd, FdFlags::empty())?;
    let mut fpm = Command::new("/fpm");
    fpm.env_clear().env(
        "FPM_SOCKETS",
        format!("/run/aperture-fpm.sock={}", fd.as_raw_fd()),
    );
    fpm.args([
        "-F",
        "-O",
        "-n",
        "-y",
        "/fpm.conf",
        "-d",
        "extension_dir=/modules",
        "-d",
        "cgi.fix_pathinfo=0",
        "-d",
        "date.timezone=UTC",
        "-d",
        "expose_php=0",
        "-d",
        "enable_dl=0",
    ]);
    for module in MODULES {
        fpm.arg("-d").arg(format!("extension={module}.so"));
    }
    Err(fpm.exec())
}
