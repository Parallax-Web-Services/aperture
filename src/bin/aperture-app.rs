//! Run an operator-prepared HTTP application release with a socket-activated listener.
use std::ffi::OsString;
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use aperture::site_sandbox::{bubblewrap, cap_resource, mount_read_only};
use laravel::console::clap::{self, Parser};
use rustix::fs::{Mode, OFlags, fstat, open, stat};
use rustix::process::Resource;

/// Serve a read-only Linux release in its own filesystem, process and network namespaces.
#[derive(Parser)]
struct Options {
    /// Prepared root filesystem containing /bin/sh, /app and the site's runtime.
    rootfs: PathBuf,
    /// Mount this prepared application directory read-only at /app inside the runtime.
    #[arg(long)]
    app_dir: Option<PathBuf>,
    /// Size of the site's private /tmp, in MiB. Build-on-start sites may need more space.
    #[arg(long, default_value_t = 32, value_parser = clap::value_parser!(u64).range(1..=1024))]
    scratch_mib: u64,
    /// Host loopback port passed to the application. Zero chooses a free port.
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Trusted Bubblewrap executable with size-limited tmpfs support.
    #[arg(long, default_value = "/usr/bin/bwrap")]
    bwrap: PathBuf,
    /// Site entry point and literal arguments inside the sandbox. Defaults to /app/start.
    #[arg(last = true)]
    command: Vec<OsString>,
}

fn site_directory(path: &Path) -> io::Result<OwnedFd> {
    let fd = open(
        path,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let info = fstat(&fd)?;
    let host = stat("/")?;
    if (info.st_dev, info.st_ino) == (host.st_dev, host.st_ino) {
        return Err(io::Error::other(
            "supply a dedicated site directory for the application or runtime",
        ));
    }
    Ok(fd)
}

fn main() -> io::Result<()> {
    let mut options = Options::parse();
    let root = site_directory(&options.rootfs.canonicalize()?)?;
    if options.command.is_empty() {
        options.command.push("/app/start".into());
    }
    if !Path::new(&options.command[0]).is_absolute() {
        return Err(io::Error::other(
            "the application entry point must be an absolute path inside the sandbox",
        ));
    }
    let mut sandbox = bubblewrap(&options.bwrap.canonicalize()?);
    mount_read_only(&mut sandbox, &root, "/")?;
    let app = options.app_dir.as_deref().map(site_directory).transpose()?;
    if let Some(fd) = &app {
        mount_read_only(&mut sandbox, fd, "/app")?;
    }
    let scratch = options.scratch_mib << 20;
    sandbox
        .args([
            "--disable-userns",
            "--proc",
            "/proc",
            "--remount-ro",
            "/proc",
            "--dev",
            "/dev",
            "--size",
            "8388608",
            "--tmpfs",
            "/dev/shm",
            "--remount-ro",
            "/dev",
            "--size",
            &scratch.to_string(),
            "--tmpfs",
            "/tmp",
            "--chdir",
            "/app",
            "--setenv",
            "PATH",
            "/usr/local/bin:/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--",
            "/bin/sh",
            "-c",
            // Bubblewrap preserves standard input. Convert it to the systemd activation ABI
            // after namespace setup. Argument values are never evaluated as shell expressions.
            "exec 3<&0 0</dev/null; export LISTEN_FDS=1 LISTEN_PID=$$; exec \"$@\"",
            "aperture-app",
        ])
        .args(options.command);
    for (resource, limit) in [
        (Resource::Nofile, 256),
        (Resource::Core, 0),
        (Resource::Fsize, scratch),
        (Resource::As, 32 << 30),
    ] {
        cap_resource(resource, limit)?;
    }
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))?;
    println!("app http://{}", socket.local_addr()?);
    Err(sandbox.stdin(Stdio::from(OwnedFd::from(socket))).exec())
}
