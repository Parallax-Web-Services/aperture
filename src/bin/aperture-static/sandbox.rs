use aperture::site_sandbox::{bubblewrap, cap_resource, mount_read_only, runtime_libraries};
use std::env;
use std::fs::File;
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;

use rustix::fs::{Mode, OFlags, StatVfsMountFlags, fstatvfs, open};
use rustix::io::dup;
use rustix::process::{Resource, getegid, geteuid};

pub const WORKER_ARG: &str = "--serve-in-sandbox";

pub fn launch(public: &Path, port: u16, bwrap: &Path) -> io::Result<()> {
    let executable = env::current_exe()?;
    let libraries = runtime_libraries(&executable)?;
    let binary_fd = open(&executable, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    let root_fd = open(
        public,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let mut sandbox = bubblewrap(bwrap);
    for library in libraries {
        sandbox.arg("--ro-bind").arg(&library).arg(&library);
    }
    // Bubblewrap consumes these specific descriptors. Replacing a release path after
    // admission cannot substitute a different directory for the one we selected.
    for (fd, destination) in [(&binary_fd, "/worker"), (&root_fd, "/public")] {
        mount_read_only(&mut sandbox, fd, destination)?;
    }
    Err(sandbox
        .args(["--remount-ro", "/", "--", "/worker", WORKER_ARG])
        .stdin(Stdio::from(OwnedFd::from(listener)))
        .exec())
}

pub fn admit_worker() -> io::Result<(File, TcpListener)> {
    let root = File::open("/public")?;
    if geteuid().as_raw() != 65534
        || getegid().as_raw() != 65534
        || !fstatvfs(&root)?.f_flag.contains(StatVfsMountFlags::RDONLY)
    {
        return Err(io::Error::other(
            "static worker requires its read-only site sandbox",
        ));
    }
    super::files::open_beneath(&root, Path::new("."))?;
    for (resource, ceiling) in [
        (Resource::Nofile, 128),
        (Resource::As, 512 << 20),
        (Resource::Core, 0),
    ] {
        cap_resource(resource, ceiling)?;
    }
    let listener = TcpListener::from(dup(io::stdin())?);
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(io::Error::other(
            "static worker requires an inherited loopback listener",
        ));
    }
    Ok((root, listener))
}
