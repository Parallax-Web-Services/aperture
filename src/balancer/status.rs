use std::fmt::Write;
use std::sync::Arc;
use std::time::Instant;

use aperture::pages::{document, escape};
use bytes::Bytes;
use http_body::Frame;
use http_body_util::BodyExt;
use laravel::axum::{
    body::Body,
    extract::{Request, State},
    http::{StatusCode, header, uri::Authority},
    response::{IntoResponse, Response},
};
use serde::Serialize;

use super::{Activity, Balancer, Mode};

struct GatewayRequest {
    pool: Arc<Balancer>,
    bytes: u64,
}

impl GatewayRequest {
    fn count(&mut self, frame: Frame<Bytes>) -> Frame<Bytes> {
        if let Some(data) = frame.data_ref() {
            self.bytes += data.len() as u64;
        }
        frame
    }
}

impl Drop for GatewayRequest {
    fn drop(&mut self) {
        let mut state = self.pool.lock();
        state.in_flight -= 1;
        state.body_bytes += self.bytes;
    }
}

pub(super) async fn count_request(
    State(pool): State<Arc<Balancer>>,
    request: Request,
    next: laravel::axum::middleware::Next,
) -> Response {
    {
        let mut state = pool.lock();
        state.received += 1;
        state.in_flight += 1;
    }
    let mut guard = GatewayRequest { pool, bytes: 0 };
    next.run(request)
        .await
        .map(move |body| Body::new(body.map_frame(move |frame| guard.count(frame))))
}

#[derive(Serialize)]
struct Server {
    name: String,
    address: String,
    node_id: Option<String>,
    membership: &'static str,
    health: &'static str,
    routing: &'static str,
    active: usize,
    answered: u64,
    completed: u64,
    failed: u64,
    interrupted: u64,
    bytes: u64,
    last_status: Option<u16>,
    last_reply_ms_ago: Option<u64>,
}
#[derive(Serialize)]
struct Report {
    routing_generation: u64,
    previous_routing_generation: Option<u64>,
    routing_reload_error: Option<String>,
    mode: Mode,
    uptime_seconds: u64,
    fabric_id: Option<String>,
    requests: u64,
    balanced_requests: u64,
    in_flight: usize,
    body_bytes: u64,
    unavailable: u64,
    capacity_per_backend: usize,
    backends: Vec<Server>,
    active: Vec<Activity>,
    recent: Vec<Activity>,
}

impl Balancer {
    fn report(&self) -> Report {
        let state = self.lock();
        let now = Instant::now();
        let routes = &state.routes;
        let backends = routes
            .backends
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let s = &state.servers[&b.name];
                Server {
                    name: b.name.clone(),
                    address: b.address.clone(),
                    node_id: b.node.clone(),
                    membership: routes.membership(&state, i, now),
                    health: routes.health(&state, i, now),
                    routing: routes.routing(&state, i, now),
                    active: routes.load(&state, i),
                    answered: s.answered,
                    completed: s.completed,
                    failed: s.failed,
                    interrupted: s.interrupted,
                    bytes: s.bytes,
                    last_status: s.last.map(|(status, _)| status),
                    last_reply_ms_ago: s
                        .last
                        .map(|(_, time)| now.duration_since(time).as_millis() as u64),
                }
            })
            .collect();
        let active = state
            .active
            .values()
            .cloned()
            .map(|mut a| {
                a.milliseconds = now.duration_since(a.started).as_millis() as u64;
                a
            })
            .collect();
        Report {
            routing_generation: state.generation,
            previous_routing_generation: state.previous.as_ref().map(|(generation, _)| *generation),
            routing_reload_error: state.reload_error.clone(),
            mode: routes.mode,
            uptime_seconds: self.started.elapsed().as_secs(),
            fabric_id: routes.source.as_ref().map(|s| s.fabric_id.clone()),
            requests: state.received,
            balanced_requests: state.requests,
            in_flight: state.in_flight,
            body_bytes: state.body_bytes,
            unavailable: state.rejected,
            capacity_per_backend: routes.limit,
            backends,
            active,
            recent: state.recent.iter().cloned().collect(),
        }
    }
}

pub(super) fn loopback_authority(request: &Request) -> bool {
    let authority = request.uri().authority().cloned().or_else(|| {
        request
            .headers()
            .get(header::HOST)?
            .to_str()
            .ok()?
            .parse::<Authority>()
            .ok()
    });
    authority.is_some_and(|a| matches!(a.host(), "127.0.0.1" | "localhost" | "[::1]"))
}

pub(super) async fn page(State(pool): State<Arc<Balancer>>, request: Request) -> Response {
    if !loopback_authority(&request) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let report = pool.report();
    let (mime, content) = match request.uri().query() {
        Some("auto") => ("text/plain; charset=utf-8", report.auto()),
        Some("format=json") => ("application/json", serde_json::to_string(&report).unwrap()),
        None | Some("") => ("text/html; charset=utf-8", report.html()),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    Response::builder().header(header::CONTENT_TYPE, mime).header(header::CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff").header("referrer-policy", "no-referrer")
        .header("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'")
        .body(Body::from(content)).unwrap()
}

impl Report {
    fn mode_name(&self) -> &'static str {
        match self.mode {
            Mode::RoundRobin => "round_robin",
            Mode::LeastConnections => "least_connections",
        }
    }

    fn auto(&self) -> String {
        let mut text = format!(
            "Uptime: {}\nTotal Accesses: {}\nTotal kBytes: {}\nBusyWorkers: {}\nMode: {}\nUnavailable: {}\n",
            self.uptime_seconds,
            self.requests,
            self.body_bytes / 1024,
            self.in_flight,
            self.mode_name(),
            self.unavailable
        );
        writeln!(text, "RoutingGeneration: {}", self.routing_generation).unwrap();
        if let Some(error) = &self.routing_reload_error {
            writeln!(text, "RoutingReloadError: {error}").unwrap();
        }
        for s in &self.backends {
            writeln!(text, "Backend: {} {} membership={} health={} routing={} active={} answered={} completed={} failed={} interrupted={} bytes={} last_status={}",
                s.name, s.address, s.membership, s.health, s.routing, s.active, s.answered, s.completed, s.failed, s.interrupted, s.bytes, s.last_status.unwrap_or(0)).unwrap();
        }
        text
    }

    fn html(&self) -> String {
        let mut out = document(
            "Server status",
            include_str!("status-header.html"),
            "<nav aria-label='Status formats'><a href='?auto'>Plain text</a><a href='?format=json'>JSON</a></nav>",
        );
        out.push_str("<main class='wrap status'><h1><span>Server status</span></h1>");
        let mode = match (self.backends.is_empty(), self.mode) {
            (true, _) => "Local serving",
            (_, Mode::RoundRobin) => "Round robin",
            (_, Mode::LeastConnections) => "Least connections",
        };
        write!(
            out,
            "<p class=meta>{mode} &nbsp;·&nbsp; Uptime {}s &nbsp;·&nbsp; Refreshes every 3s</p>",
            self.uptime_seconds
        )
        .unwrap();
        write!(out, "<p class=meta>Routing generation {}</p>", self.routing_generation).unwrap();
        if let Some(error) = &self.routing_reload_error {
            write!(out, "<p>Routing reload rejected. {}</p>", escape(error)).unwrap();
        }
        let answered: u64 = self.backends.iter().map(|s| s.answered).sum();
        out.push_str("<dl class=metrics>");
        for (label, value) in [
            ("Requests", self.requests),
            ("Active", self.in_flight as u64),
            ("Answered", answered),
            ("Unavailable", self.unavailable),
            ("Body bytes", self.body_bytes),
        ] {
            write!(out, "<div><dt>{label}</dt><dd>{value}</dd></div>").unwrap();
        }
        out.push_str("</dl><section><h2>Backend servers</h2>");
        if let Some(id) = &self.fabric_id {
            write!(out, "<p class=meta>Nucleus fabric <code>{id}</code></p>").unwrap();
        }
        out.push_str("<div class=scroll role=region aria-label='Backend servers' tabindex=0><table><thead><tr><th>Server / node</th><th>Routing</th><th>Membership</th><th>HTTP probe</th><th>Active / limit</th><th>Answered</th><th>Completed</th><th>Failed</th><th>Interrupted</th><th>Last reply</th></tr></thead><tbody>");
        for s in &self.backends {
            let class = match s.routing {
                "available" => "routing up",
                "saturated" | "draining" => "routing busy",
                _ => "routing down",
            };
            let last = match (s.last_status, s.last_reply_ms_ago) {
                (Some(code), Some(ms)) => format!("HTTP {code} · {}s ago", ms / 1000),
                _ => "—".into(),
            };
            write!(
                out,
                "<tr><th>{}<small>{}</small>",
                s.name,
                escape(&s.address)
            )
            .unwrap();
            if let Some(node) = &s.node_id {
                write!(out, "<small title='{node}'>node {}</small>", &node[..12]).unwrap();
            }
            write!(out, "</th><td class='{class}'>{}</td><td>{}</td><td>{}</td><td>{} / {}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{last}</td></tr>",
                s.routing, s.membership, s.health, s.active, self.capacity_per_backend, s.answered, s.completed, s.failed, s.interrupted).unwrap();
        }
        if self.backends.is_empty() {
            out.push_str("<tr><td colspan=10>No backend pool configured.</td></tr>");
        }
        out.push_str("</tbody></table></div></section>");
        for (heading, entries, empty) in [
            ("Active requests", &self.active, "No requests in flight."),
            ("Recent requests", &self.recent, "No requests recorded."),
        ] {
            write!(out,"<section><h2>{heading}</h2><div class=scroll role=region aria-label='{heading}' tabindex=0><table><thead><tr><th>Request</th><th>Server</th><th>Protocol</th><th>State</th><th>HTTP</th><th>Duration</th></tr></thead><tbody>").unwrap();
            for a in entries {
                let status = a.status.map_or_else(|| "—".into(), |n| n.to_string());
                write!(out, "<tr><td><code>{} {}</code></td><td>{}</td><td>{}</td><td>{}</td><td>{status}</td><td>{} ms</td></tr>",
                    escape(&a.method), escape(&a.path), a.backend, escape(&a.protocol), a.outcome, a.milliseconds).unwrap();
            }
            if entries.is_empty() {
                write!(out, "<tr><td colspan=6>{empty}</td></tr>").unwrap();
            }
            out.push_str("</tbody></table></div></section>");
        }
        out.push_str("</main></body></html>");
        out
    }
}
