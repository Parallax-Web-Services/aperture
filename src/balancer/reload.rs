use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::watch;
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::MissedTickBehavior;

use super::{Balancer, Counters, Failure, READY_TTL, Routing, fabric, worker};

const MAX_BYTES: u64 = 64 * 1024;

pub(super) fn read_file(path: &Path) -> io::Result<Arc<[u8]>> {
    super::read_settings_file(path, MAX_BYTES, "balancer configuration").map(Arc::from)
}

pub(crate) struct Watch {
    path: PathBuf,
    control: Option<Arc<worker::Store>>,
    reload: Signal,
    rollback: Signal,
}

impl Watch {
    pub(crate) fn open(
        pool: &Balancer,
        control: Option<&worker::Control>,
    ) -> io::Result<Option<Self>> {
        let Some(path) = &pool.config_path else {
            return Ok(None);
        };
        Ok(Some(Self {
            path: path.clone(),
            control: control.map(|c| c.store.clone()),
            reload: signal(SignalKind::hangup())?,
            rollback: signal(SignalKind::user_defined1())?,
        }))
    }
}

async fn read(path: &Path) -> Result<Arc<[u8]>, Failure> {
    let path = path.to_owned();
    Ok(spawn_blocking(move || read_file(&path)).await??)
}

#[derive(Clone, Copy, PartialEq)]
enum Trigger {
    Save,
    Reload,
    Rollback,
}

pub(crate) async fn serve(
    watch: Option<Watch>,
    pool: Arc<Balancer>,
    mut shutdown: watch::Receiver<()>,
) -> io::Result<()> {
    let Some(mut watch) = watch else {
        return Ok(());
    };
    let mut seen = pool.lock().routes.bytes.clone();
    let mut retry_at = None;
    let mut stalled_read = false;
    let mut rolled_back_file = None;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let trigger = tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            _ = watch.reload.recv() => Trigger::Reload,
            _ = watch.rollback.recv() => Trigger::Rollback,
            _ = tick.tick() => Trigger::Save,
        };
        let attempt = async {
            let bytes = if trigger == Trigger::Rollback {
                retry_at = None;
                pool.lock()
                    .previous
                    .as_ref()
                    .map(|(_, bytes)| bytes.clone())
                    .ok_or("no previous routing generation to roll back to")?
            } else {
                let disk = match read(&watch.path).await {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        stalled_read = true;
                        return Err(error);
                    }
                };
                if trigger == Trigger::Save && rolled_back_file.as_ref() == Some(&disk) {
                    if stalled_read {
                        pool.lock().reload_error = None;
                    }
                    stalled_read = false;
                    return Ok(());
                }
                if trigger == Trigger::Save
                    && !stalled_read
                    && seen == disk
                    && retry_at.is_none_or(|when| Instant::now() < when)
                {
                    return Ok(());
                }
                stalled_read = false;
                rolled_back_file = None;
                seen = disk.clone();
                retry_at = None;
                if trigger == Trigger::Save && pool.lock().routes.bytes == disk {
                    pool.lock().reload_error = None;
                    return Ok(());
                }
                disk
            };
            let result = activate(&pool, watch.control.clone(), bytes, trigger).await;
            if result.is_ok() && trigger == Trigger::Rollback {
                rolled_back_file = Some(seen.clone());
            }
            if result.is_err() && trigger != Trigger::Rollback {
                retry_at = Some(Instant::now() + Duration::from_secs(5));
            }
            result
        };
        let result = tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            result = attempt => result,
        };
        if let Err(error) = result {
            let message: String = error
                .to_string()
                .chars()
                .filter(|c| !c.is_control())
                .take(320)
                .collect();
            let mut state = pool.lock();
            if state.reload_error.as_ref() != Some(&message) {
                eprintln!(
                    "Routing reload rejected at generation {}: {message}",
                    state.generation
                );
                state.reload_error = Some(message);
            }
        }
    }
}

async fn activate(
    pool: &Arc<Balancer>,
    control: Option<Arc<worker::Store>>,
    bytes: Arc<[u8]>,
    trigger: Trigger,
) -> Result<(), Failure> {
    let old = pool.lock().routes.clone();
    let revision_store = control.clone();
    let (routes, revisions) = spawn_blocking(move || -> Result<_, Failure> {
        let routes = Arc::new(Routing::parse(Some(bytes))?);
        let revisions = routes
            .backends
            .iter()
            .map(|b| match &revision_store {
                Some(store) => store.revision(&b.name),
                None => Ok(0),
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok((routes, revisions))
    })
    .await??;

    let same_authority = old.same_authority(&routes);
    if trigger == Trigger::Reload
        && routes.bytes == old.bytes
        && same_authority
        && routes
            .backends
            .iter()
            .zip(&old.backends)
            .all(|(a, b)| a.same_assignment(b))
    {
        pool.lock().reload_error = None;
        return Ok(());
    }
    let refreshed = match (&routes.source, same_authority) {
        (Some(source), false) => {
            match tokio::time::timeout(super::upstream::IO_TIMEOUT, source.observe()).await? {
                fabric::Observation::Valid(snapshot) => Some(snapshot),
                _ => return Err("new Nucleus authority has no valid membership view".into()),
            }
        }
        _ => None,
    };
    let mut changed = vec![false; routes.backends.len()];
    let mut observations = vec![None; routes.backends.len()];
    let mut probes = JoinSet::new();
    for (i, backend) in routes.backends.iter().enumerate() {
        if same_authority
            && old
                .backends
                .iter()
                .any(|b| b.same_assignment(backend) && b.probe == backend.probe)
        {
            continue;
        }
        changed[i] = true;
        if revisions[i] % 2 == 1 {
            continue;
        }
        if let Some(node) = &backend.node {
            let current = pool.lock();
            let view = if same_authority {
                current.fabric.as_ref()
            } else {
                refreshed.as_ref()
            };
            if !view.is_some_and(|v| v.membership(node, Instant::now()) == "online") {
                return Err(
                    format!("worker {} has no live Nucleus membership", backend.name).into(),
                );
            }
        }
        let candidate = routes.clone();
        probes.spawn(async move {
            let b = &candidate.backends[i];
            let healthy = b.target.ready(&b.probe, b.application_host.clone()).await;
            (i, Instant::now(), healthy)
        });
    }
    while let Some(result) = probes.join_next().await {
        let (i, at, healthy) = result?;
        if !healthy {
            return Err(format!(
                "worker {} failed its readiness probe",
                routes.backends[i].name
            )
            .into());
        }
        observations[i] = Some((at, true));
    }

    // Serialize publication with persistent worker drain/resume, without holding the traffic
    // lock for any file, probe, or control-plane operation.
    let _edit = pool.management.lock().await;
    if let Some(store) = control {
        let assignments: Vec<_> = old
            .backends
            .iter()
            .filter(|old| !routes.backends.iter().any(|b| b.same_assignment(old)))
            .map(|b| b.name.clone())
            .collect();
        if !assignments.is_empty() {
            // The watcher holds both file locks before its first scoped status call. That
            // call uses this same management mutex, so it sees either assignment in full.
            spawn_blocking(move || {
                assignments
                    .iter()
                    .try_for_each(|name| store.check_site_watcher(name))
            })
            .await??;
        }
    }
    if trigger != Trigger::Rollback
        && read(
            pool.config_path
                .as_deref()
                .expect("configured routing file"),
        )
        .await?
            != routes.bytes
    {
        return Err("routing file changed during preparation".into());
    }
    let mut state = pool.lock();
    let next = state
        .generation
        .checked_add(1)
        .ok_or("routing generation exhausted")?;
    let now = Instant::now();
    if refreshed
        .as_ref()
        .is_some_and(|s| s.collected <= state.fabric_high_water)
    {
        return Err("new membership view must be newer than the last accepted view".into());
    }
    let view = if same_authority {
        state.fabric.as_ref()
    } else {
        refreshed.as_ref()
    };
    let mut ready_sites = HashSet::new();
    let declared_sites: HashSet<_> = routes.backends.iter().map(|b| b.site.as_deref()).collect();
    for (i, b) in routes.backends.iter().enumerate() {
        let previous = state.servers.get(&b.name);
        let revision = previous.map_or(revisions[i], |s| s.admission_revision);
        let checked = if changed[i] {
            observations[i]
        } else {
            previous.and_then(|s| s.checked)
        };
        if revision % 2 == 0
            && checked.is_some_and(|(at, healthy)| healthy && now.duration_since(at) < READY_TTL)
            && b.node
                .as_ref()
                .is_none_or(|id| view.is_some_and(|v| v.membership(id, now) == "online"))
        {
            ready_sites.insert(b.site.as_deref());
        }
    }
    for (i, b) in old.backends.iter().enumerate() {
        let site = b.site.as_deref();
        if declared_sites.contains(&site)
            && !ready_sites.contains(&site)
            && matches!(old.routing(&state, i, now), "available" | "saturated")
        {
            return Err(format!(
                "site {} would lose its last eligible worker",
                site.unwrap_or("(default)")
            )
            .into());
        }
        if state.servers[&b.name].admission_revision % 2 == 1
            && routes
                .backends
                .iter()
                .any(|new| new.address == b.address && new.name != b.name)
        {
            return Err(format!(
                "worker {} must be resumed before renaming its held endpoint",
                b.name
            )
            .into());
        }
    }
    for (i, b) in routes
        .backends
        .iter()
        .enumerate()
        .filter(|(i, _)| changed[*i])
    {
        if state
            .endpoint_active
            .get(&b.address)
            .is_some_and(|usage| usage.site != b.site)
        {
            return Err(format!("worker {} endpoint is still serving another site", b.name).into());
        }
        if state
            .servers
            .get(&b.name)
            .is_some_and(|s| s.admission_revision != revisions[i])
        {
            return Err(format!("worker {} admission changed during preparation", b.name).into());
        }
        if revisions[i] % 2 == 1 {
            continue;
        }
        if b.node
            .as_ref()
            .is_some_and(|id| !view.is_some_and(|v| v.membership(id, now) == "online"))
            || !observations[i].is_some_and(|(at, _)| now.duration_since(at) < READY_TTL)
        {
            return Err(format!("worker {} lost eligibility during preparation", b.name).into());
        }
    }

    state.servers.retain(|name, counts| {
        counts.active > 0 || routes.backends.iter().any(|b| &b.name == name)
    });
    for (i, b) in routes.backends.iter().enumerate() {
        let counts = state
            .servers
            .entry(b.name.clone())
            .or_insert_with(|| Counters {
                admission_revision: revisions[i],
                ..Counters::default()
            });
        if changed[i] {
            counts.checked = observations[i];
        }
    }
    if !same_authority {
        if let Some(view) = &refreshed {
            state.fabric_high_water = view.collected;
        }
        state.update_fabric(refreshed, true);
        state.authority_epoch = next;
    }
    state.previous = (trigger != Trigger::Rollback).then(|| (state.generation, old.bytes.clone()));
    state.generation = next;
    state.next = 0;
    state.routes = routes;
    state.reload_error = None;
    drop(state);
    eprintln!("Activated routing generation {next}");
    Ok(())
}
