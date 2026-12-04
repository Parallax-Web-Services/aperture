//! Linux isolation primitives for Aperture's fixed site launchers.
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// Only pass platform executables and libraries selected by the launcher.
pub fn runtime_libraries(executable: &Path) -> io::Result<Vec<PathBuf>> {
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
                "site runtime library lookup timed out",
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
            "could not resolve libraries for the site runtime",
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
            return Err(io::Error::other("unresolved site runtime library"));
        }
        paths.push(path.to_owned());
    }
    Ok(paths)
}

pub fn bubblewrap(binary: &Path) -> Command {
    let mut sandbox = Command::new(binary);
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
    sandbox
}

/// The caller retains the descriptor until Bubblewrap is executed.
pub fn mount_read_only(command: &mut Command, fd: &OwnedFd, destination: &str) -> io::Result<()> {
    fcntl_setfd(fd, FdFlags::empty())?;
    command
        .arg("--ro-bind-fd")
        .arg(fd.as_raw_fd().to_string())
        .arg(destination);
    Ok(())
}

pub fn cap_resource(resource: Resource, ceiling: u64) -> io::Result<()> {
    let limit = getrlimit(resource).current.unwrap_or(ceiling).min(ceiling);
    setrlimit(
        resource,
        Rlimit {
            current: Some(limit),
            maximum: Some(limit),
        },
    )?;
    Ok(())
}
