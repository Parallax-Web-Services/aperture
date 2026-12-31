//! Private listener behind one operator-controlled reverse proxy.
use std::net::IpAddr;

use laravel::axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};

use crate::transport::ClientAddress;

pub fn mount(router: Router, peer: IpAddr) -> Router {
    router.layer(middleware::from_fn_with_state(peer, ingress))
}

fn client(headers: &HeaderMap, peer: IpAddr) -> Result<IpAddr, StatusCode> {
    // Require an overwrite, never select an element of a proxy chain. Local
    // gateway health probes do not have a public client.
    let mut values = headers.get_all("x-forwarded-for").iter();
    let first = values.next();
    if first.is_none() && peer.is_loopback() {
        return Ok(peer);
    }
    if values.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    first
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.parse().ok())
        .ok_or(StatusCode::BAD_REQUEST)
}

async fn ingress(State(peer): State<IpAddr>, mut request: Request, next: Next) -> Response {
    let Some(ClientAddress(mut address)) = request.extensions().get::<ClientAddress>().copied()
    else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if address.ip() != peer {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ip = match client(request.headers(), peer) {
        Ok(ip) => ip,
        Err(status) => return status.into_response(),
    };
    // prepare_proxy_headers will rebuild forwarding headers using this IP.
    address.set_ip(ip);
    request.extensions_mut().insert(ClientAddress(address));
    let method = request.method().clone();
    let started = std::time::Instant::now();
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::SERVER, HeaderValue::from_static("Aperture"));
    // Each unit has its own journal. Avoid logging paths, cookies or query
    // strings since even a path can be a private review capability.
    println!(
        "method={method} status={} headers_us={}",
        response.status().as_u16(),
        started.elapsed().as_micros()
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use laravel::axum::{Extension, body::Body, routing::get};
    use tower::ServiceExt;

    #[tokio::test]
    async fn restricts_source_and_replaces_origin_identity() {
        let router = mount(
            Router::new().route(
                "/",
                get(|Extension(ClientAddress(addr)): Extension<ClientAddress>| async move {
                    assert_eq!(addr.ip().to_string(), "2001:db8::4");
                    [(header::SERVER, "origin")]
                }),
            ),
            "192.0.2.10".parse().unwrap(),
        );
        for (source, values, expected) in [
            ("192.0.2.11:443", vec!["2001:db8::4"], 403),
            ("192.0.2.10:443", vec![], 400),
            ("192.0.2.10:443", vec!["127.0.0.1, 192.0.2.44"], 400),
            ("192.0.2.10:443", vec!["127.0.0.1", "192.0.2.44"], 400),
            ("192.0.2.10:443", vec!["2001:db8::4"], 200),
        ] {
            let mut req = Request::new(Body::empty());
            req.extensions_mut()
                .insert(ClientAddress(source.parse().unwrap()));
            for value in values {
                req.headers_mut()
                    .append("x-forwarded-for", value.parse().unwrap());
            }
            let res = router.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), expected);
            if expected == 200 {
                assert_eq!(res.headers()[header::SERVER], "Aperture");
            }
        }
    }
}
