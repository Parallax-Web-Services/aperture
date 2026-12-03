use std::env;
use std::fs::File;
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags, StatVfsMountFlags, fstatvfs, open};
use rustix::io::{FdFlags, dup, fcntl_setfd};
use rustix::process::{Resource, Rlimit, getegid, geteuid, getrlimit, setrlimit};

pub const WORKER_ARG: &str = "--serve-in-sandbox";

// ldd only inspects this installed Aperture executable, before any site file is opened.
fn runtime_libraries(executable: &Path) -> io::Result<Vec<PathBuf>> {
    let mut child = Command::new("ldd")
        .env_clear()
        .env("LC_ALL", "C")
        .arg(executable)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    // Oversized output fills a kernel pipe and hits the same deadline.
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "static worker library lookup timed out",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        if String::from_utf8_lossy(&output.stderr).trim() == "not a dynamic executable" {
            return Ok(Vec::new());
        }
        return Err(io::Error::other(
            "could not resolve the static worker's runtime libraries",
        ));
    }
    let mut paths = Vec::new();
    for line in stdout.lines().map(str::trim) {
        if line.is_empty()
            || line.starts_with("linux-vdso.")
            || line.starts_with("linux-gate.")
            || line == "statically linked"
        {
            continue;
        }
        let resolved = line.split_once(" => ").map_or(line, |(_, path)| path);
        let path = Path::new(
            resolved
                .rsplit_once(" (0x")
                .map_or(resolved, |(path, _)| path),
        );
        if !path.is_absolute() || !path.is_file() {
            return Err(io::Error::other("unresolved static worker runtime library"));
        }
        paths.push(path.to_owned());
    }
    Ok(paths)
}

pub fn launch(public: &Path, port: u16) -> io::Result<()> {
    let executable = env::current_exe()?;
    let libraries = runtime_libraries(&executable)?;
    let binary_fd = open(&executable, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    let root_fd = open(
        public,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let mut sandbox = Command::new("bwrap");
    sandbox.env_clear().args([
        "--unshare-user",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--uid",
        "65534",
        "--gid",
        "65534",
        "--cap-drop",
        "ALL",
        "--clearenv",
        "--new-session",
        "--die-with-parent",
    ]);
    for library in libraries {
        sandbox.arg("--ro-bind").arg(&library).arg(&library);
    }
    // Bubblewrap consumes these specific descriptors. Replacing a release path after
    // admission cannot substitute a different directory for the one we selected.
    for (fd, destination) in [(&binary_fd, "/worker"), (&root_fd, "/public")] {
        fcntl_setfd(fd, FdFlags::empty())?;
        sandbox
            .arg("--ro-bind-fd")
            .arg(fd.as_raw_fd().to_string())
            .arg(destination);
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
        let limit = getrlimit(resource).current.unwrap_or(ceiling).min(ceiling);
        setrlimit(
            resource,
            Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        )?;
    }
    let listener = TcpListener::from(dup(io::stdin())?);
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(io::Error::other(
            "static worker requires an inherited loopback listener",
        ));
    }
    Ok((root, listener))
}
