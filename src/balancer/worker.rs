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
    Resume { revision: u64 },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    worker: String,
    operation: Operation,
}

#[derive(Serialize, Deserialize)]
struct Status {
    worker: String,
    site: Option<String>,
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

struct Store {
    path: PathBuf,
    directory: File,
}

impl Store {
    fn revision(&self, name: &str) -> io::Result<u64> {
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

    fn change(&self, pool: &Balancer, index: usize, expected: u64, drain: bool) -> io::Result<()> {
        let backend = &pool.backends[index];
        let next = {
            let state = pool.lock();
            let server = &state.servers[index];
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
                    let peer = pool.backends.iter().enumerate().any(|(i, b)| {
                        i != index
                            && b.site == backend.site
                            && pool.routing(&state, i, now) == "available"
                    });
                    if !peer {
                        return Err(io::Error::other("no other eligible backend for this site"));
                    }
                } else if server.active != 0 {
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
            let server = &mut state.servers[index];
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
    store: Arc<Store>,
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
        for (index, backend) in pool.backends.iter().enumerate() {
            let rev = store
                .revision(&backend.name)
                .map_err(|e| io::Error::other(format!("worker {}: {e}", backend.name)))?;
            pool.lock().servers[index].admission_revision = rev;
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
        let index = pool
            .backends
            .iter()
            .position(|b| b.name == request.worker)
            .ok_or("unknown worker")?;
        let change = match request.operation {
            Operation::Status => None,
            Operation::Drain { revision } => Some((revision, true)),
            Operation::Resume { revision } if revision % 2 == 1 => Some((revision, false)),
            Operation::Resume { .. } => {
                return Err("resume requires the revision returned by drain".into());
            }
        };
        if let Some((revision, drain)) = change {
            let (store, pool) = (self.store.clone(), pool.clone());
            tokio::task::spawn_blocking(move || store.change(&pool, index, revision, drain))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
        }
        Ok(snapshot(pool, &pool.lock(), index))
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        // The directory lock is still held. Only its owner may replace a stale socket.
        let _ = fs::remove_file(self.store.path.join(SOCKET));
    }
}

fn snapshot(pool: &Balancer, state: &Traffic, i: usize) -> Status {
    let server = &state.servers[i];
    Status {
        worker: pool.backends[i].name.clone(),
        site: pool.backends[i].site.clone(),
        revision: server.admission_revision,
        routing: pool.routing(state, i, Instant::now()).to_owned(),
        active: server.active,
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
