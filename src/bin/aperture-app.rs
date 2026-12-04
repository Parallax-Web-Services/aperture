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
use rustix::fs::{Mode, OFlags, open};
use rustix::process::Resource;

/// Serve a read-only Linux release in its own filesystem, process and network namespaces.
#[derive(Parser)]
struct Options {
    /// Prepared root filesystem containing /bin/sh, /app and the site's runtime.
    rootfs: PathBuf,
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

fn main() -> io::Result<()> {
    let mut options = Options::parse();
    let root = options.rootfs.canonicalize()?;
    if root == Path::new("/") {
        return Err(io::Error::other(
            "supply a prepared application root filesystem",
        ));
    }
    if options.command.is_empty() {
        options.command.push("/app/start".into());
    }
    if !Path::new(&options.command[0]).is_absolute() {
        return Err(io::Error::other(
            "the application entry point must be an absolute path inside the sandbox",
        ));
    }
    let root = open(
        root,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut sandbox = bubblewrap(&options.bwrap.canonicalize()?);
    mount_read_only(&mut sandbox, &root, "/")?;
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
            "33554432",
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
        (Resource::Fsize, 32 << 20),
        (Resource::As, 32 << 30),
    ] {
        cap_resource(resource, limit)?;
    }
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))?;
    println!("app http://{}", socket.local_addr()?);
    Err(sandbox.stdin(Stdio::from(OwnedFd::from(socket))).exec())
}
