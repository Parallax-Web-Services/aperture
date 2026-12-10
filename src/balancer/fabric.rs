use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use http_body_util::{BodyExt, Limited};
use laravel::axum::body::Body;
use laravel::axum::http::{HeaderValue, Request, StatusCode, header};
use serde::Deserialize;
use tokio::time::timeout;

use super::upstream::{Failure, IO_TIMEOUT, Target};

const VIEW_TTL_MS: u64 = 6_000;
const HEARTBEAT_TTL_MS: u64 = 10_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    map_address: SocketAddr,
    token_env: String,
    pub fabric_id: String,
    viewer_node_id: String,
}

pub(super) struct Source {
    target: Target,
    token: HeaderValue,
    pub fabric_id: String,
    viewer: String,
}

#[derive(Deserialize)]
struct View {
    schema_version: u32,
    collected_at_ms: u64,
    fabric_id: String,
    local_node_id: String,
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    node_id: String,
    kind: String,
    status: String,
    last_seen_ms: Option<u64>,
}

pub(super) struct Snapshot {
    pub collected: u64,
    expires: Instant,
    nodes: HashMap<String, Option<Instant>>,
}

impl Snapshot {
    pub(super) fn valid_until(&self, node: &str) -> Option<Instant> {
        self.nodes
            .get(node)
            .copied()
            .flatten()
            .map(|until| self.expires.min(until))
    }

    pub fn membership(&self, node: &str, now: Instant) -> &'static str {
        if now >= self.expires {
            return "expired";
        }
        match self.nodes.get(node) {
            Some(Some(until)) if now < *until => "online",
            Some(_) => "offline",
            None => "absent",
        }
    }
}

pub(super) fn valid_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) enum Observation {
    Valid(Snapshot),
    Denied,
    Unavailable,
}

impl Source {
    pub(super) fn same_authority(&self, other: &Self) -> bool {
        self.target.address == other.target.address
            && self.token == other.token
            && self.fabric_id == other.fabric_id
            && self.viewer == other.viewer
    }

    pub fn new(config: Config) -> Result<Self, Failure> {
        if !config.map_address.ip().is_loopback()
            || !valid_id(&config.fabric_id)
            || !valid_id(&config.viewer_node_id)
        {
            return Err(
                "Nucleus requires a loopback resource map and pinned fabric and viewer identities"
                    .into(),
            );
        }
        let token =
            std::env::var(&config.token_env).map_err(|_| "missing Nucleus map bearer token")?;
        if !valid_id(&token) {
            return Err("invalid Nucleus map bearer token".into());
        }
        let mut token: HeaderValue = format!("Bearer {token}").parse()?;
        token.set_sensitive(true);
        Ok(Self {
            target: Target::new(config.map_address, None)?,
            token,
            fabric_id: config.fabric_id,
            viewer: config.viewer_node_id,
        })
    }

    pub async fn observe(&self) -> Observation {
        use Observation::*;
        let request = Request::get("/api/v1/fabric")
            .header(header::AUTHORIZATION, self.token.clone())
            .body(Body::empty())
            .unwrap();
        let Ok(response) = self.target.send(request).await else {
            return Unavailable;
        };
        if response.status().is_server_error() {
            return Unavailable;
        }
        if response.status() != StatusCode::OK {
            return Denied;
        }
        let Ok(Ok(body)) = timeout(
            IO_TIMEOUT,
            Limited::new(response.into_body(), 4 << 20).collect(),
        )
        .await
        else {
            return Denied;
        };
        let Ok(view) = serde_json::from_slice::<View>(&body.to_bytes()) else {
            return Denied;
        };
        self.validate(view).map_or(Denied, Valid)
    }

    fn validate(&self, view: View) -> Option<Snapshot> {
        let clock = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis() as u64;
        if view.schema_version != 1
            || view.fabric_id != self.fabric_id
            || view.local_node_id != self.viewer
            || view.nodes.is_empty()
            || view.nodes.len() > 128
            || view.collected_at_ms > clock.saturating_add(1_000)
            || clock.saturating_sub(view.collected_at_ms) >= VIEW_TTL_MS
        {
            return None;
        }
        let now = Instant::now();
        let expires =
            now + Duration::from_millis(VIEW_TTL_MS - clock.saturating_sub(view.collected_at_ms));
        let mut nodes = HashMap::new();
        for node in view.nodes {
            let expected_kind = if node.node_id == self.viewer {
                "local"
            } else {
                "peer"
            };
            if node.kind != expected_kind
                || !valid_id(&node.node_id)
                || nodes.contains_key(&node.node_id)
            {
                return None;
            }
            let live = match node.status.as_str() {
                "online" => {
                    let receipt = node.last_seen_ms?;
                    if receipt == 0 || receipt > view.collected_at_ms {
                        return None;
                    }
                    Some(
                        now + Duration::from_millis(
                            HEARTBEAT_TTL_MS.saturating_sub(clock.saturating_sub(receipt)),
                        ),
                    )
                }
                "offline" | "awaiting" => None,
                _ => return None,
            };
            nodes.insert(node.node_id, live);
        }
        nodes.contains_key(&self.viewer).then_some(Snapshot {
            collected: view.collected_at_ms,
            expires,
            nodes,
        })
    }
}
