use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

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
            current: RwLock::new(Snapshot {
                resolver: ResolvesServerCertUsingSni::new(),
                names: BTreeSet::new(),
            }),
        };
        certbot.reload()?;
        Ok(Some(Arc::new(certbot)))
    }

    pub fn reload(&self) -> io::Result<()> {
        let mut next = Snapshot {
            resolver: ResolvesServerCertUsingSni::new(),
            names: BTreeSet::new(),
        };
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
                next.names.insert(name);
            }
        }
        *self.current.write().expect("certificate snapshot lock") = next;
        Ok(())
    }

    // The names and serving resolver are published under the same snapshot lock.
    pub fn has_managed_certificate(&self, name: &str) -> bool {
        self.current.read().expect("certificate snapshot lock").names.contains(name)
    }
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
