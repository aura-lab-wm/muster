//! The security model, in one middleware. Order of checks for every request:
//!
//! 1. `Host` must be `127.0.0.1:<port>` or `localhost:<port>` (DNS-rebinding defence) -> 403.
//! 2. Any `Origin` must be exactly `http://127.0.0.1:<port>` or `http://localhost:<port>` -> 403.
//!    Methods other than GET and HEAD also need that `Origin` present and `X-Muster: 1` (for one
//!    release `X-Aura: 1` is accepted too) -> 403.
//!    A WebSocket upgrade needs the pinned `Origin` present.
//! 3. `GET /?t=<token>` (or `GET /menubar?t=<token>`, the desktop popover's own page) exchanges
//!    the per-launch token for the instance’s port-named cookie and redirects to the same path without it.
//! 4. `/api/*` and `/ws` need the cookie -> 401; so does everything else (the plain page at `/`).
//!
//! No CORS header is ever set (any `Access-Control-*` header is stripped from every response).

use crate::util::ct_eq;
use crate::AppState;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderName, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;

pub fn cookie_name(port: u16) -> String {
    format!("muster_session_{port}")
}
/// The CSP of every HTML response. WebKit may not match `connect-src 'self'` against `ws:`, so the
/// WebSocket origins are named, with the port the server actually bound.
pub fn csp(port: u16) -> String {
    format!(
        "default-src 'self'; connect-src 'self' ws://127.0.0.1:{port} ws://localhost:{port}; img-src 'self' data:; style-src 'self' 'unsafe-inline'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'"
    )
}

const PLAIN_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Muster</title>\
<body style=\"font:16px system-ui;margin:3rem\"><p>Open the link Muster printed.</p></body>";

fn forbidden(why: &str) -> Response {
    (StatusCode::FORBIDDEN, format!("forbidden: {why}\n")).into_response()
}

fn unauthorized_json() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::CONTENT_TYPE, "application/json")],
        "{\"error\":\"unauthorized\"}",
    )
        .into_response()
}

pub fn html(status: StatusCode, body: &'static str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response()
}

fn cookie_value(h: &HeaderMap, name: &str) -> Option<String> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

fn host_ok(h: &HeaderMap, port: u16) -> bool {
    let mut it = h.get_all(header::HOST).iter();
    let (Some(v), None) = (it.next(), it.next()) else {
        return false;
    };
    let Ok(v) = v.to_str() else { return false };
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")]
        .iter()
        .any(|a| a.eq_ignore_ascii_case(v))
}

/// `Some(true)` = one Origin and it is pinned; `Some(false)` = present and wrong; `None` = absent.
fn origin_state(h: &HeaderMap, port: u16) -> Option<bool> {
    let mut it = h.get_all(header::ORIGIN).iter();
    let first = it.next()?;
    if it.next().is_some() {
        return Some(false);
    }
    let ok = first.to_str().is_ok_and(|o| {
        o == format!("http://127.0.0.1:{port}") || o == format!("http://localhost:{port}")
    });
    Some(ok)
}

fn query_token(q: &str) -> Option<&str> {
    q.split('&').find_map(|kv| kv.strip_prefix("t="))
}

pub async fn guard(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let mut resp = check(&st, req, next).await;
    let h = resp.headers_mut();
    let denied: Vec<HeaderName> = h
        .keys()
        .filter(|k| k.as_str().starts_with("access-control-"))
        .cloned()
        .collect();
    for k in denied {
        h.remove(k);
    }
    let is_html = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if is_html {
        if let Ok(v) = HeaderValue::from_str(&csp(st.port)) {
            h.insert(header::CONTENT_SECURITY_POLICY, v);
        }
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

/// `X-Muster: 1`, or, for one release, the earlier `X-Aura: 1`. Both are custom headers, so a
/// cross-origin page that sets either one forces a CORS preflight, which this server never grants.
fn csrf_header_ok(h: &HeaderMap) -> bool {
    ["x-muster", "x-aura"]
        .iter()
        .any(|n| h.get(*n).and_then(|v| v.to_str().ok()) == Some("1"))
}

async fn check(st: &AppState, req: Request, next: Next) -> Response {
    let port = st.port;
    let h = req.headers();
    if !host_ok(h, port) {
        return forbidden("host");
    }
    let path = req.uri().path().to_string();
    let safe = matches!(*req.method(), Method::GET | Method::HEAD);
    let ws = path == "/ws";
    match origin_state(h, port) {
        Some(false) => return forbidden("origin"),
        None if !safe || ws => return forbidden("origin required"),
        _ => {}
    }
    if !safe && !csrf_header_ok(h) {
        return forbidden("X-Muster header required");
    }

    // The token exchange: only `GET /?t=...` and `GET /menubar?t=...`.
    if *req.method() == Method::GET && (path == "/" || path == "/menubar") {
        if let Some(t) = req.uri().query().and_then(query_token) {
            if !ct_eq(t, &st.token) {
                return html(StatusCode::UNAUTHORIZED, PLAIN_PAGE);
            }
            return Response::builder()
                .status(StatusCode::SEE_OTHER)
                .header(header::LOCATION, path.as_str())
                .header(
                    header::SET_COOKIE,
                    format!(
                        "{}={}; HttpOnly; SameSite=Strict; Path=/",
                        cookie_name(port),
                        st.token
                    ),
                )
                .header(header::CACHE_CONTROL, "no-store")
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .body(Body::empty())
                .unwrap_or_default();
        }
    }

    let authed = cookie_value(h, &cookie_name(port)).is_some_and(|c| ct_eq(&c, &st.token));
    if !authed {
        return if path.starts_with("/api/") || ws {
            unauthorized_json()
        } else {
            html(StatusCode::UNAUTHORIZED, PLAIN_PAGE)
        };
    }
    let mut resp = next.run(req).await;
    if path.starts_with("/api/") {
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}
