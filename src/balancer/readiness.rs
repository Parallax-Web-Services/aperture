use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use std::{env, io};

use laravel::axum::Router;
use laravel::axum::body::Body;
use laravel::axum::extract::{Path, State};
use laravel::axum::http::{Request, StatusCode, header};
use laravel::axum::response::{IntoResponse, Response};
use laravel::axum::routing::head;

use super::upstream::{BackendTls, Target};
use super::{Balancer, Failure};
use crate::vhost::Vhosts;

const REGISTRY_HEADER: &str = "aperture-vhost-registry";
const PREFIX: &str = "/_aperture/sites";

pub fn route(pool: Arc<Balancer>, registry: &Vhosts) -> io::Result<Router> {
    let state = (pool, registry.identity()?);
    Ok(Router::new()
        .route(&format!("{PREFIX}/{{site}}/ready"), head(ready))
        .with_state(state))
}

async fn ready(
    State((pool, registry)): State<(Arc<Balancer>, String)>,
    Path(site): Path<String>,
    request: Request<Body>,
) -> Response {
    if !super::status::loopback_authority(&request) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let state = pool.lock();
    let now = Instant::now();
    let mut status = StatusCode::NOT_FOUND;
    for (i, backend) in state.routes.backends.iter().enumerate() {
        if backend.site.as_ref() != Some(&site) {
            continue;
        }
        if state.routes.routing(&state, i, now) == "available" {
            status = StatusCode::NO_CONTENT;
            break;
        }
        status = StatusCode::SERVICE_UNAVAILABLE;
    }
    (
        status,
        [
            (REGISTRY_HEADER, registry),
            (header::CACHE_CONTROL.as_str(), "no-store".to_owned()),
        ],
    )
        .into_response()
}

fn admin(port: u16) -> Result<Target, Failure> {
    if port == 0 {
        return Err("set APERTURE_ADMIN_PORT to the running gateway's administration port".into());
    }
    let tls = match env::var_os("APERTURE_ADMIN_CA_FILE") {
        Some(ca) => Some(BackendTls {
            ca_file: PathBuf::from(ca),
            server_name: match env::var("APERTURE_ADMIN_TLS_NAME") {
                Ok(name) => name,
                Err(env::VarError::NotPresent) => "localhost".to_owned(),
                Err(e) => return Err(e.into()),
            },
        }),
        None if env::var_os("APERTURE_TLS_CERT").is_some()
            || env::var_os("APERTURE_ADMIN_TLS_NAME").is_some() =>
        {
            return Err(
                "set APERTURE_ADMIN_CA_FILE to verify the gateway's administration certificate"
                    .into(),
            );
        }
        None => None,
    };
    Target::loopback_admin(port, tls)
}

pub async fn status(port: u16) -> Result<String, Failure> {
    use http_body_util::{BodyExt, Limited};
    let request = Request::get("/server-status?auto").body(Body::empty())?;
    let response = admin(port)?.send(request).await?;
    if response.status() != StatusCode::OK {
        return Err(format!("Status request returned {}", response.status()).into());
    }
    let report = tokio::time::timeout(
        super::upstream::IO_TIMEOUT,
        Limited::new(response.into_body(), 65536).collect(),
    )
    .await??
    .to_bytes();
    let text = String::from_utf8(report.to_vec())?;
    if !text.starts_with("Uptime: ") || text.chars().any(|c| c.is_control() && c != '\n') {
        return Err("Unexpected status response".into());
    }
    Ok(text)
}

/// Consult the same live observations that admit requests, on the gateway's loopback admin listener.
pub async fn check(registry: &Vhosts, site: &str, port: u16) -> Result<(), Failure> {
    let target = admin(port)?;
    let request = Request::head(format!("{PREFIX}/{site}/ready")).body(Body::empty())?;
    let response = target
        .send(request)
        .await
        .map_err(|e| format!("could not check site readiness on {}: {e}", target.address))?;
    // A port belonging to another Aperture instance must not authorize this registry's change.
    if response
        .headers()
        .get(REGISTRY_HEADER)
        .and_then(|v| v.to_str().ok())
        != Some(registry.identity()?.as_str())
    {
        return Err("the administration listener did not identify this vhost registry".into());
    }
    match response.status() {
        StatusCode::NO_CONTENT => Ok(()),
        StatusCode::NOT_FOUND => Err("site is not declared on the running gateway".into()),
        StatusCode::SERVICE_UNAVAILABLE => {
            Err("site has no eligible backend on the running gateway".into())
        }
        status => Err(format!("site readiness check returned {status}").into()),
    }
}
