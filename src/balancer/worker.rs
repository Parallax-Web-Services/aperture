//! Local operator control. One gateway owns the directory and serializes admission changes.
mod cli;
pub use cli::WorkerCommand;

use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags, open, openat};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixSocket, UnixStream};
use tokio::sync::watch;
use tokio::time::timeout;

use super::{Balancer, Traffic};

const DIRECTORY_ENV: &str = "APERTURE_WORKER_CONTROL_DIR";
const SOCKET: &str = "control.sock";
const MESSAGE_LIMIT: usize = 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Status,
    Drain { revision: u64 },
    Prepare { revision: u64 },
    Resume { revision: u64 },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    worker: String,
    operation: Operation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_address: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Status {
    worker: String,
    site: Option<String>,
    #[serde(default)]
    address: String,
    revision: u64,
    routing: String,
    active: usize,
}

type Reply = Result<Status, String>;

fn directory(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(io::Error::other(
            "worker control directory must be absolute",
        ));
    }
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let meta = file.metadata()?;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "use a private worker control directory owned by the gateway user (mode 0700)",
        ));
    }
    Ok(file)
}

// Linux resolves these paths relative to the exact directory we checked and locked.
fn pinned_path(directory: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()))
}

pub(super) struct Store {
    path: PathBuf,
    directory: File,
}

impl Store {
    pub(super) fn check_site_watcher(&self, name: &str) -> io::Result<()> {
        let flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match openat(
            &self.directory,
            format!(".watch-{name}.lock"),
            flags,
            Mode::empty(),
        ) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("expected a regular watcher lock file"));
        }
        file.try_lock().map_err(|e| {
            io::Error::other(format!(
                "cannot reassign worker {name} while its site watcher owns the slot: {e}"
            ))
        })
    }

    pub(super) fn revision(&self, name: &str) -> io::Result<u64> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match openat(
            &self.directory,
            format!("{name}.revision"),
            flags,
            Mode::empty(),
        ) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(0),
            Err(e) => return Err(e.into()),
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("expected a regular worker revision file"));
        }
        let mut bytes = Vec::new();
        Read::take(file, 33).read_to_end(&mut bytes)?;
        if bytes.len() > 32 {
            return Err(io::Error::other("worker revision exceeds 32 bytes"));
        }
        serde_json::from_slice(&bytes).map_err(io::Error::from)
    }

    fn change(&self, pool: &Balancer, index: usize, operation: Operation) -> io::Result<()> {
        let (expected, drain, allow_excluded) = match operation {
            Operation::Drain { revision } => (revision, true, false),
            Operation::Prepare { revision } => (revision, true, true),
            Operation::Resume { revision } if revision % 2 == 1 => (revision, false, false),
            Operation::Resume { .. } => {
                return Err(io::Error::other(
                    "resume requires the revision returned by drain",
                ));
            }
            Operation::Status => return Ok(()),
        };
        let routes = pool.lock().routes.clone();
        let backend = &routes.backends[index];
        let next = {
            let state = pool.lock();
            let server = &state.servers[&backend.name];
            let current = server.admission_revision;
            let held = current % 2 == 1;
            if current != expected && !(held == drain && expected.checked_add(1) == Some(current)) {
                return Err(io::Error::other(format!(
                    "stale worker revision {expected}; current revision is {current}"
                )));
            }
            if held == drain {
                None
            } else {
                if drain {
                    let now = Instant::now();
                    let peer = routes.backends.iter().enumerate().any(|(i, b)| {
                        i != index
                            && b.site == backend.site
                            && routes.routing(&state, i, now) == "available"
                    });
                    let idle_slot = allow_excluded
                        && routes.load(&state, index) == 0
                        && routes.routing(&state, index, now) == "excluded";
                    if !peer && !idle_slot {
                        return Err(io::Error::other("no other eligible backend for this site"));
                    }
                } else if routes.load(&state, index) != 0 {
                    return Err(io::Error::other("worker still has active requests"));
                }
                Some(
                    current
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("worker revision exhausted"))?,
                )
            }
        };
        if let Some(next) = next {
            let mut staged = tempfile::NamedTempFile::new_in(&self.path)?;
            serde_json::to_writer(staged.as_file_mut(), &next)?;
            staged.as_file().sync_all()?;
            staged.persist(self.path.join(format!("{}.revision", backend.name)))?;
            // Disk I/O stays outside the request lock. Requests admitted before this
            // point are included in active, even if publication took time.
            let mut state = pool.lock();
            let server = state
                .servers
                .get_mut(&backend.name)
                .expect("configured worker");
            server.admission_revision = next;
            if !drain {
                server.checked = None;
            }
        }
        // Also retry the directory sync if the previous acknowledgement was lost.
        self.directory.sync_all()
    }
}

pub struct Control {
    pub(super) store: Arc<Store>,
    listener: UnixListener,
}

impl Control {
    pub fn open(pool: &Balancer) -> io::Result<Option<Self>> {
        let Some(path) = env::var_os(DIRECTORY_ENV).map(PathBuf::from) else {
            return Ok(None);
        };
        let directory = directory(&path)?;
        directory.try_lock().map_err(|e| {
            io::Error::other(format!("could not lock worker control directory: {e}"))
        })?;
        let store = Arc::new(Store {
            path: pinned_path(&directory),
            directory,
        });
        let routes = pool.lock().routes.clone();
        for backend in &routes.backends {
            let rev = store
                .revision(&backend.name)
                .map_err(|e| io::Error::other(format!("worker {}: {e}", backend.name)))?;
            pool.lock()
                .servers
                .get_mut(&backend.name)
                .expect("configured worker")
                .admission_revision = rev;
        }
        let path = store.path.join(SOCKET);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_socket() => fs::remove_file(&path)?,
            Ok(_) => return Err(io::Error::other("worker control socket path is occupied")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let socket = UnixSocket::new_stream()?;
        socket.bind(path)?;
        Ok(Some(Self {
            store,
            listener: socket.listen(8)?,
        }))
    }

    async fn execute(&self, pool: &Arc<Balancer>, request: Request) -> Reply {
        let _edit = pool.management.lock().await;
        let routes = pool.lock().routes.clone();
        let index = routes
            .backends
            .iter()
            .position(|b| b.name == request.worker)
            .ok_or("unknown worker")?;
        let backend = &routes.backends[index];
        if request
            .expected_site
            .as_ref()
            .is_some_and(|site| backend.site.as_ref() != Some(site))
            || request
                .expected_address
                .as_ref()
                .is_some_and(|address| &backend.address != address)
        {
            return Err("worker assignment changed".into());
        }
        if !matches!(request.operation, Operation::Status) {
            let (store, pool) = (self.store.clone(), pool.clone());
            tokio::task::spawn_blocking(move || store.change(&pool, index, request.operation))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
        }
        Ok(snapshot(&pool.lock(), index))
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        // The directory lock is still held. Only its owner may replace a stale socket.
        let _ = fs::remove_file(self.store.path.join(SOCKET));
    }
}

fn snapshot(state: &Traffic, i: usize) -> Status {
    let backend = &state.routes.backends[i];
    let server = &state.servers[&backend.name];
    Status {
        worker: backend.name.clone(),
        site: backend.site.clone(),
        address: backend.address.clone(),
        revision: server.admission_revision,
        routing: state.routes.routing(state, i, Instant::now()).to_owned(),
        active: state.routes.load(state, i),
    }
}

async fn read_message<T: DeserializeOwned>(socket: &mut UnixStream) -> io::Result<T> {
    let mut bytes = Vec::new();
    timeout(
        IO_TIMEOUT,
        socket
            .take((MESSAGE_LIMIT + 1) as u64)
            .read_to_end(&mut bytes),
    )
    .await??;
    if bytes.len() > MESSAGE_LIMIT {
        return Err(io::Error::other("worker control message exceeds 1 KiB"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

async fn send_message<T: Serialize>(socket: &mut UnixStream, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > MESSAGE_LIMIT {
        return Err(io::Error::other("worker control message exceeds 1 KiB"));
    }
    timeout(IO_TIMEOUT, async {
        socket.write_all(&bytes).await?;
        socket.shutdown().await
    })
    .await?
}

pub async fn serve(
    control: Option<Control>,
    pool: Arc<Balancer>,
    mut shutdown: watch::Receiver<()>,
) -> io::Result<()> {
    let Some(control) = control else {
        return Ok(());
    };
    loop {
        let (mut socket, _) = tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            connection = control.listener.accept() => connection?,
        };
        // Serialize operators, never data traffic. Finish a mutation even if its client disconnects.
        let reply = match read_message(&mut socket).await {
            Ok(request) => control.execute(&pool, request).await,
            Err(e) => Err(e.to_string()),
        };
        let _ = send_message(&mut socket, &reply).await;
    }
}
