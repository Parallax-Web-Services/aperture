use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use rustls::server::{ClientHello, ResolvesServerCert, ResolvesServerCertUsingSni};
use rustls::sign::CertifiedKey;

use crate::transport::load_key;
use crate::vhost::{Vhosts, hostname};

#[derive(Debug)]
pub struct Certbot {
    registry: Vhosts,
    live: PathBuf,
    current: RwLock<ResolvesServerCertUsingSni>,
    fallback: Option<Arc<CertifiedKey>>,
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
        let certbot = Self {
            registry: registry.clone(),
            live,
            fallback,
            current: RwLock::new(ResolvesServerCertUsingSni::new()),
        };
        certbot.reload()?;
        Ok(Some(Arc::new(certbot)))
    }

    pub fn reload(&self) -> io::Result<()> {
        let mut next = ResolvesServerCertUsingSni::new();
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
            next.add(&name, key)
                .map_err(|e| io::Error::other(format!("Certbot lineage {name}: {e}")))?;
        }
        *self.current.write().expect("certificate snapshot lock") = next;
        Ok(())
    }
}

impl ResolvesServerCert for Certbot {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.current
            .read()
            .expect("certificate snapshot lock")
            .resolve(hello)
            .or_else(|| self.fallback.clone())
    }
}
