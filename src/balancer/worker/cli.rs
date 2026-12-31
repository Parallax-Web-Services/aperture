use std::io::IsTerminal;
use std::{env, io, path::PathBuf, time::Duration};

use laravel::console::{Console, clap};
use tokio::net::UnixStream;
use tokio::time::{Instant, sleep, timeout_at};

use super::{
    DIRECTORY_ENV, Operation, Reply, Request, SOCKET, Status, directory, pinned_path, read_message,
    send_message,
};

/// Manage a configured worker on the local gateway.
#[derive(clap::Parser)]
#[command(name = "worker")]
pub struct WorkerCommand {
    #[command(subcommand)]
    action: Action,
    /// Maximum time to wait for drain or readmission, in seconds.
    #[arg(long, global = true, default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=120))]
    timeout: u64,
    /// Require the running gateway to identify this site on every control operation.
    #[arg(long, global = true)]
    expect_site: Option<String>,
    /// Require this exact configured endpoint on every control operation.
    #[arg(long, global = true)]
    expect_address: Option<String>,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Show the current routing state, admission revision and in-flight count.
    Status { worker: String },
    /// Close admission and wait for already assigned requests to finish.
    Drain {
        worker: String,
        /// Require this admission revision. Defaults to the observed revision.
        #[arg(long)]
        revision: Option<u64>,
        /// Also allow preparing an excluded, idle slot before its first ready peer exists.
        #[arg(long)]
        allow_excluded: bool,
    },
    /// Reopen a drained slot and wait for a new readiness observation.
    Resume {
        worker: String,
        /// Revision returned by the drain operation.
        #[arg(long)]
        revision: u64,
    },
}

#[laravel::console::command]
impl WorkerCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let path = env::var_os(DIRECTORY_ENV).map(PathBuf::from).ok_or_else(|| io::Error::other(
            "set APERTURE_WORKER_CONTROL_DIR to the running gateway's private control directory"
        ))?;
        let directory = directory(&path)?;
        let socket = pinned_path(&directory).join(SOCKET);
        let (worker, drain, expected, allow_excluded) = match self.action {
            Action::Status { worker } => (worker, None, None, false),
            Action::Drain {
                worker,
                revision,
                allow_excluded,
            } => (worker, Some(true), revision, allow_excluded),
            Action::Resume { worker, revision } => (worker, Some(false), Some(revision), false),
        };
        let deadline = Instant::now() + Duration::from_secs(self.timeout);
        let call = async |operation| -> io::Result<Status> {
            timeout_at(deadline, async {
                let mut stream = UnixStream::connect(&socket).await?;
                send_message(
                    &mut stream,
                    &Request {
                        worker: worker.clone(),
                        operation,
                        expected_site: self.expect_site.clone(),
                        expected_address: self.expect_address.clone(),
                    },
                )
                .await?;
                let reply: Reply = read_message(&mut stream).await?;
                reply.map_err(io::Error::other)
            })
            .await
            .map_err(|_| {
                io::Error::other(
                    "worker control deadline reached; check worker status for the outcome",
                )
            })?
        };
        let mut status = call(Operation::Status).await?;
        if let Some(drain) = drain {
            let revision = expected.unwrap_or(status.revision);
            let operation = if allow_excluded {
                Operation::Prepare { revision }
            } else if drain {
                Operation::Drain { revision }
            } else {
                Operation::Resume { revision }
            };
            status = call(operation).await?;
            let revision = status.revision;
            loop {
                if status.revision != revision {
                    return Err(io::Error::other("worker admission changed while waiting").into());
                }
                if (drain && status.routing == "drained")
                    || (!drain && matches!(status.routing.as_str(), "available" | "saturated"))
                {
                    break;
                }
                if Instant::now() + Duration::from_millis(100) >= deadline {
                    return Err(io::Error::other(format!(
                        "deadline reached for {worker} at revision {revision} (routing {}, {} active); check worker status",
                        status.routing, status.active
                    )).into());
                }
                sleep(Duration::from_millis(100)).await;
                status = call(Operation::Status).await?;
            }
        }
        if io::stdout().is_terminal() {
            console.line(format!(
                "{} is {} · {} active · revision {}",
                status.worker, status.routing, status.active, status.revision
            ));
        } else {
            console.line(serde_json::to_string(&status)?);
        }
        Ok(())
    }
}
