//! Request log, unknown-route reporting and protection of the local management API.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hw_core::storage::now_ms;

const MAX_LOGGED_BODY: usize = 2048;

static LAST_GAME_REQUEST: AtomicI64 = AtomicI64::new(0);

/// When the game last asked this server for something, 0 = never.
pub fn last_game_request_ms() -> i64 {
    LAST_GAME_REQUEST.load(Ordering::Relaxed)
}

/// Logs one line per game request. Management polling and images are left out.
pub async fn log_requests(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let start = Instant::now();
    let resp = next.run(req).await;
    let ours = ["/api/", "/assets/", "/ui/"].iter().any(|p| path.starts_with(p)) || path == "/health" || path == "/";
    if !ours {
        LAST_GAME_REQUEST.store(now_ms(), Ordering::Relaxed);
        tracing::info!("{method} {path} -> {} ({} ms)", resp.status().as_u16(), start.elapsed().as_millis());
    }
    resp
}

/// Management is local to the bound endpoint. Native tools do not need browser headers.
/// Browser writes outside /api/ also affect the save, including gameplay requests.
pub async fn reject_foreign_origin(State(bound): State<SocketAddr>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let browser_write = !matches!(*req.method(), Method::GET | Method::HEAD)
        && ["origin", "referer", "sec-fetch-site"].iter().any(|name| headers.contains_key(*name));
    if (req.uri().path().starts_with("/api/") || browser_write) && !is_same_origin(headers, bound) {
        tracing::warn!("rejected {} from a foreign page", req.uri().path());
        return (StatusCode::FORBIDDEN, "仅允许本机启动器和当前端口的同源页面操作").into_response();
    }
    next.run(req).await
}

fn is_same_origin(headers: &HeaderMap, bound: SocketAddr) -> bool {
    if !bound.ip().is_loopback() {
        return false;
    }
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else { return false };
    if headers.get_all(header::HOST).iter().count() != 1 {
        return false;
    }
    let suffix = format!(":{}", bound.port());
    let name = match host.strip_suffix(&suffix) {
        Some(name) => name,
        None if bound.port() == 80 => host,
        _ => return false,
    };
    let local_name = match bound.ip() {
        std::net::IpAddr::V4(ip) => ip.to_string(),
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
    };
    if !name.eq_ignore_ascii_case("localhost") && name != local_name {
        return false;
    }
    let origin = if bound.port() == 80 { format!("http://{name}") } else { format!("http://{host}") };
    let single = |key: &str, valid: &dyn Fn(&str) -> bool| {
        let mut values = headers.get_all(key).iter();
        values.next().is_none_or(|v| v.to_str().is_ok_and(valid)) && values.next().is_none()
    };
    single("origin", &|value| value == origin)
        && single("sec-fetch-site", &|value| value == "same-origin")
        && single("referer", &|value| value.strip_prefix(&origin).is_some_and(|path| path.starts_with('/')))
}

/// Unknown path: say so and log what the game wanted, instead of failing silently.
pub async fn unknown_route(method: Method, uri: Uri, body: Bytes) -> Response {
    let decoded = rmp_serde::from_slice::<serde_json::Value>(&body)
        .map(|v| v.to_string())
        .unwrap_or_else(|_| "<not MessagePack>".to_string());
    let shown: String = decoded.chars().take(MAX_LOGGED_BODY).collect();
    tracing::warn!("UNKNOWN_ROUTE {method} {uri} body={} bytes {shown}", body.len());
    (StatusCode::NOT_FOUND, format!("not implemented: {method} {}", uri.path())).into_response()
}

pub async fn wrong_method(method: Method, uri: Uri) -> Response {
    tracing::warn!("WRONG_METHOD {method} {uri}");
    (StatusCode::METHOD_NOT_ALLOWED, format!("wrong method: {method} {}", uri.path())).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(host: &str, origin: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, host.parse().unwrap());
        if let Some(o) = origin {
            h.insert(header::ORIGIN, o.parse().unwrap());
        }
        h
    }

    #[test]
    fn e12_only_our_own_page_may_manage_the_save() {
        let same = |h: &HeaderMap| is_same_origin(h, "127.0.0.1:10091".parse().unwrap());
        assert!(same(&headers("127.0.0.1:10091", None)));
        assert!(same(&headers("127.0.0.1:10091", Some("http://127.0.0.1:10091"))));
        assert!(!same(&headers("127.0.0.1:10091", Some("https://evil.example"))));
        assert!(!same(&headers("127.0.0.1:10091", Some("null"))));
        assert!(!same(&headers("evil.example:10091", Some("http://evil.example:10091"))));
    }

    #[test]
    fn requires_one_consistent_loopback_origin_on_the_bound_port() {
        let local = "127.0.0.1:10091".parse().unwrap();
        let mut h = headers("localhost:10091", Some("http://localhost:10091"));
        h.insert(header::REFERER, "http://localhost:10091/".parse().unwrap());
        assert!(is_same_origin(&h, local));
        assert!(!is_same_origin(&h, "127.0.0.1:10092".parse().unwrap()));
        assert!(!is_same_origin(&h, "0.0.0.0:10091".parse().unwrap()));
        for name in [header::HOST, header::ORIGIN, header::REFERER] {
            let mut duplicate = h.clone();
            duplicate.append(name, "invalid".parse().unwrap());
            assert!(!is_same_origin(&duplicate, local));
        }
        h.insert(header::REFERER, "http://localhost:100910/".parse().unwrap());
        assert!(!is_same_origin(&h, local));
        assert!(is_same_origin(&headers("127.0.0.1", Some("http://127.0.0.1")), "127.0.0.1:80".parse().unwrap()));
        assert!(is_same_origin(&headers("[::1]:10091", Some("http://[::1]:10091")), "[::1]:10091".parse().unwrap()));
    }
}
