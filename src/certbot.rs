use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use laravel::axum::{Router, extract::State, http::header, response::{IntoResponse, Response}, routing::get};

use rustls::server::{ClientHello, ResolvesServerCert, ResolvesServerCertUsingSni};
use rustls::sign::CertifiedKey;
use serde::Deserialize;

use crate::transport::load_key;
use crate::vhost::{Vhosts, hostname};

#[derive(Debug)]
pub struct Certbot {
    registry: Vhosts,
    live: PathBuf,
    alias_file: Option<PathBuf>,
    current: RwLock<Snapshot>,
    fallback: Option<Arc<CertifiedKey>>,
}

#[derive(Debug)]
struct Snapshot {
    resolver: ResolvesServerCertUsingSni,
    names: BTreeSet<String>,
    lineages: BTreeMap<String, String>,
    loaded_at: u64,
    last_attempt_at: u64,
    last_reload_ok: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CertificateAlias {
    hostname: String,
    lineage: String,
}

fn direct_child(name: &str, lineage: &str) -> bool {
    name.strip_suffix(lineage)
        .and_then(|prefix| prefix.strip_suffix('.'))
        .is_some_and(|label| !label.is_empty() && !label.contains('.'))
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

impl Snapshot {
    fn empty() -> Self {
        Self {
            resolver: ResolvesServerCertUsingSni::new(),
            names: BTreeSet::new(),
            lineages: BTreeMap::new(),
            loaded_at: 0,
            last_attempt_at: 0,
            last_reload_ok: false,
        }
    }
}

impl Certbot {
    pub fn from_env(
        registry: Option<&Vhosts>,
        fallback: Option<Arc<CertifiedKey>>,
    ) -> io::Result<Option<Arc<Self>>> {
        let Some(live) = std::env::var_os("APERTURE_CERTBOT_LIVE_DIR").map(PathBuf::from) else {
            return Ok(None);
        };
        let registry = registry.ok_or_else(|| {
            io::Error::other("APERTURE_CERTBOT_LIVE_DIR requires APERTURE_VHOST_DIR")
        })?;
        if !live.is_absolute() || !live.is_dir() {
            return Err(io::Error::other(
                "APERTURE_CERTBOT_LIVE_DIR must be an existing absolute directory",
            ));
        }
        let alias_file = std::env::var_os("APERTURE_CERTBOT_ALIAS_FILE").map(PathBuf::from);
        if alias_file.as_ref().is_some_and(|p| !p.is_absolute()) {
            return Err(io::Error::other("APERTURE_CERTBOT_ALIAS_FILE must be an absolute path"));
        }
        let certbot = Self {
            registry: registry.clone(),
            live,
            alias_file,
            fallback,
            current: RwLock::new(Snapshot::empty()),
        };
        certbot.reload()?;
        Ok(Some(Arc::new(certbot)))
    }

    pub fn reload(&self) -> io::Result<()> {
        let attempted_at = now_unix();
        match self.build_snapshot() {
            Ok(mut next) => {
                next.loaded_at = now_unix();
                next.last_attempt_at = attempted_at;
                next.last_reload_ok = true;
                *self.current.write().expect("certificate snapshot lock") = next;
                Ok(())
            }
            Err(error) => {
                let mut current = self.current.write().expect("certificate snapshot lock");
                current.last_attempt_at = attempted_at;
                current.last_reload_ok = false;
                // Preserve the complete previously serving certificate set.
                Err(error)
            }
        }
    }

    fn build_snapshot(&self) -> io::Result<Snapshot> {
        let mut next = Snapshot::empty();
        let mut lineages = BTreeMap::new();
        for entry in fs::read_dir(&self.live)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if hostname(&name).as_ref() != Some(&name) {
                continue;
            }
            match self.registry.open_host(&name) {
                Ok(_) => {}
                Err(rustix::io::Errno::NOENT) => continue,
                Err(error) => return Err(error.into()),
            }
            let lineage = entry.path();
            let key = load_key(&lineage.join("fullchain.pem"), &lineage.join("privkey.pem"))?;
            next.resolver.add(&name, key.clone())
                .map_err(|e| io::Error::other(format!("Certbot lineage {name}: {e}")))?;
            next.names.insert(name.clone());
            next.lineages.insert(name.clone(), name.clone());
            lineages.insert(name, key);
        }

        if let Some(path) = &self.alias_file {
            let mut bytes = Vec::new();
            fs::File::open(path)?.take(65537).read_to_end(&mut bytes)?;
            if bytes.len() > 65536 {
                return Err(io::Error::other("certificate aliases exceed 64 KiB"));
            }
            let aliases: Vec<CertificateAlias> = serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::other(format!("invalid certificate alias file: {e}")))?;
            if aliases.len() > 1024 {
                return Err(io::Error::other("at most 1024 certificate aliases are supported"));
            }
            let mut seen = BTreeSet::new();
            for alias in aliases {
                let CertificateAlias { hostname: name, lineage } = alias;
                if hostname(&name).as_ref() != Some(&name)
                    || hostname(&lineage).as_ref() != Some(&lineage)
                    || !direct_child(&name, &lineage)
                    || !seen.insert(name.clone())
                {
                    return Err(io::Error::other("certificate alias must be a unique canonical direct child of its lineage"));
                }
                // Explicit registration is required; a wildcard is not a vhost authorization.
                match self.registry.open_host(&name) {
                    Ok(_) => {}
                    // A declared alias may be staged before the corresponding host is registered.
                    Err(rustix::io::Errno::NOENT) => continue,
                    Err(e) => return Err(e.into()),
                }
                // An exact managed certificate always has precedence over an alias.
                if next.names.contains(&name) {
                    continue;
                }
                let Some(key) = lineages.get(&lineage) else {
                    // A new wildcard lineage may still be awaiting issuance.
                    continue;
                };
                // rustls validates that the exact SNI is covered by this certificate.
                // Reuse the already-loaded key and chain from this snapshot.
                next.resolver.add(&name, key.clone()).map_err(|e|
                    io::Error::other(format!("certificate alias {name} -> {lineage}: {e}")))?;
                next.names.insert(name.clone());
                next.lineages.insert(name, lineage);
            }
        }
        Ok(next)
    }

    pub fn routes(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/certificates", get(certificate_status))
            .with_state(self.clone())
    }

    // The names and serving resolver are published under the same snapshot lock.
    pub fn has_managed_certificate(&self, name: &str) -> bool {
        self.current.read().expect("certificate snapshot lock").names.contains(name)
    }
}

async fn certificate_status(State(certs): State<Arc<Certbot>>) -> Response {
    let current = certs.current.read().expect("certificate snapshot lock");
    let report = serde_json::json!({
        "loaded_at_unix": current.loaded_at,
        "last_reload_attempt_unix": current.last_attempt_at,
        "last_reload_ok": current.last_reload_ok,
        "loaded_hostnames": &current.lineages,
        "fallback_configured": certs.fallback.is_some(),
    });
    (
        [(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-store")],
        report.to_string(),
    ).into_response()
}

impl ResolvesServerCert for Certbot {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.current
            .read()
            .expect("certificate snapshot lock")
            .resolver
            .resolve(hello)
            .or_else(|| self.fallback.clone())
    }
}
