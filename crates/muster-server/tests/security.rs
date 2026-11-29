//! The security model, against a real bound server.

mod common;
use common::*;
use serde_json::json;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Error as WsError;

const HOSTILE: &str = "https://evil.example";

fn no_cors(r: &reqwest::Response) {
    for k in r.headers().keys() {
        assert!(
            !k.as_str().starts_with("access-control-"),
            "{} on a {} response",
            k,
            r.status()
        );
    }
}

async fn ws_status(s: &Srv, origin: Option<&str>, cookie: Option<&str>) -> Option<u16> {
    let mut req = format!("ws://127.0.0.1:{}/ws", s.port)
        .into_client_request()
        .unwrap();
    if let Some(o) = origin {
        req.headers_mut()
            .insert("Origin", HeaderValue::from_str(o).unwrap());
    }
    if let Some(c) = cookie {
        req.headers_mut()
            .insert("Cookie", HeaderValue::from_str(c).unwrap());
    }
    match tokio_tungstenite::connect_async(req).await {
        Ok(_) => None,
        Err(WsError::Http(r)) => Some(r.status().as_u16()),
        Err(e) => panic!("unexpected {e}"),
    }
}

#[tokio::test]
async fn two_instances_keep_independent_browser_cookies() {
    let first = Srv::new(&[]).await;
    let second = Srv::new(&[]).await;
    let mut jar = std::collections::BTreeMap::new();
    for srv in [&first, &second] {
        let response = srv
            .http
            .get(srv.url(&format!("/?t={}", srv.token)))
            .send()
            .await
            .unwrap();
        let field = response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let (name, value) = field.split_once('=').unwrap();
        jar.insert(name.to_owned(), value.to_owned());
    }
    let cookies = jar
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    for srv in [&first, &second] {
        assert_eq!(
            srv.http
                .get(srv.url("/api/v1/bootstrap"))
                .header("cookie", &cookies)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            ws_status(srv, Some(&srv.origin()), Some(&cookies)).await,
            None
        );
    }
    first.stop().await;
    second.stop().await;
}

#[tokio::test]
async fn hostile_origin_gets_403_on_get_post_and_ws() {
    let s = Srv::new(&[]).await;
    // even with a valid cookie
    for path in ["/api/v1/bootstrap", "/", "/api/v1/sessions"] {
        let r = s
            .http
            .get(s.url(path))
            .header("Cookie", s.cookie())
            .header("Origin", HOSTILE)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "GET {path}");
        no_cors(&r);
    }
    for origin in [
        HOSTILE,
        "null",
        "http://127.0.0.1:1",
        "http://localhost.evil.example:80",
        "http://127.0.0.1",
    ] {
        let r = s
            .http
            .post(s.url("/api/v1/sessions"))
            .header("Cookie", s.cookie())
            .header("Origin", origin)
            .header("X-Muster", "1")
            .json(&json!({"agent": "claude"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "POST with Origin {origin}");
    }
    assert_eq!(
        ws_status(&s, Some(HOSTILE), Some(&s.cookie())).await,
        Some(403)
    );
    // a hostile Origin on the token exchange gets no cookie
    let r = s
        .http
        .get(s.url(&format!("/?t={}", s.token)))
        .header("Origin", HOSTILE)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(r.headers().get("set-cookie").is_none());
    s.stop().await;
}

#[tokio::test]
async fn the_popover_page_exchanges_the_token_too_and_nothing_else_does() {
    let s = Srv::new(&[]).await;
    let r = s
        .http
        .get(s.url(&format!("/menubar?t={}", s.token)))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    assert_eq!(r.headers()["location"], "/menubar");
    assert!(r.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .starts_with(&format!("{};", s.cookie())));
    // a wrong token on it sets nothing; any other path never exchanges
    let r = s.http.get(s.url("/menubar?t=nope")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(r.headers().get("set-cookie").is_none());
    for p in [
        "/menubar/x",
        "/desktop/open",
        "/api/v1/bootstrap",
        "/menubarx",
    ] {
        let r = s
            .http
            .get(s.url(&format!("{p}?t={}", s.token)))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "{p}");
        assert!(r.headers().get("set-cookie").is_none(), "{p}");
    }
    // with the cookie the route is the app shell (a client route of the single-page app)
    let r = s.get("/menubar").await;
    assert_eq!(r.status(), 200);
    // a hostile Origin on it gets no cookie
    let r = s
        .http
        .get(s.url(&format!("/menubar?t={}", s.token)))
        .header("Origin", HOSTILE)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(r.headers().get("set-cookie").is_none());
    s.stop().await;
}

#[tokio::test]
async fn a_missing_or_wrong_token_gets_401() {
    let s = Srv::new(&[]).await;
    for path in [
        "/api/v1/bootstrap",
        "/api/v1/sessions",
        "/api/v1/money",
        "/api/v1/nothing",
    ] {
        let r = s.http.get(s.url(path)).send().await.unwrap();
        assert_eq!(r.status(), 401, "{path}");
        no_cors(&r);
    }
    let r = s
        .http
        .get(s.url("/api/v1/bootstrap"))
        .header("Cookie", &format!("muster_session_{}=wrong", s.port))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // `/` without the cookie is the plain page, and a wrong ?t= does not set one
    let r = s.http.get(s.url("/")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(r
        .text()
        .await
        .unwrap()
        .contains("Open the link Muster printed"));
    let r = s.http.get(s.url("/?t=nope")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(r.headers().get("set-cookie").is_none());
    // WebSocket: pinned Origin but no or wrong cookie
    assert_eq!(ws_status(&s, Some(&s.origin()), None).await, Some(401));
    assert_eq!(
        ws_status(
            &s,
            Some(&s.origin()),
            Some(&format!("muster_session_{}=wrong", s.port))
        )
        .await,
        Some(401)
    );
    // WebSocket without an Origin is refused even with the cookie
    assert_eq!(ws_status(&s, None, Some(&s.cookie())).await, Some(403));
    assert_eq!(
        ws_status(&s, Some(&s.origin()), Some(&s.cookie())).await,
        None
    );
    s.stop().await;
}

#[tokio::test]
async fn a_wrong_host_gets_403() {
    let s = Srv::new(&[]).await;
    for host in [
        "evil.example",
        "127.0.0.1",
        "127.0.0.1:1",
        "localhost",
        "evil.example:80",
        "[::1]:80",
    ] {
        let r = s
            .http
            .get(s.url("/api/v1/bootstrap"))
            .header("Host", host)
            .header("Cookie", s.cookie())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "Host {host}");
        no_cors(&r);
    }
    // localhost:<port> is fine, for both Host and Origin
    let r = s
        .http
        .get(s.url("/api/v1/bootstrap"))
        .header("Host", format!("localhost:{}", s.port))
        .header("Origin", format!("http://localhost:{}", s.port))
        .header("Cookie", s.cookie())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    s.stop().await;
}

/// For one release the earlier `X-Aura: 1` still counts as the CSRF header; the Origin pin is the
/// same, and neither header is accepted with another value.
#[tokio::test]
async fn the_earlier_x_aura_header_is_accepted_for_one_release() {
    let s = Srv::new(&[]).await;
    let body = json!({"agent": "no-such-agent"});
    let url = s.url("/api/v1/sessions");
    let post = |origin: String, name: &'static str, value: &'static str| {
        let req = s
            .http
            .post(&url)
            .header("Cookie", s.cookie())
            .header("Origin", origin)
            .header(name, value)
            .json(&body);
        async move { req.send().await.unwrap().status() }
    };
    assert_ne!(post(s.origin(), "X-Aura", "1").await, 403);
    assert_eq!(post(s.origin(), "X-Aura", "0").await, 403);
    // A hostile origin is refused whichever header it sets.
    assert_eq!(post("http://evil.example".into(), "X-Aura", "1").await, 403);
    assert_eq!(
        post("http://evil.example".into(), "X-Muster", "1").await,
        403
    );
    s.stop().await;
}

#[tokio::test]
async fn writes_need_origin_and_x_muster() {
    let s = Srv::new(&[]).await;
    let body = json!({"agent": "no-such-agent"});
    let url = s.url("/api/v1/sessions");
    // no X-Muster
    let r = s
        .http
        .post(&url)
        .header("Cookie", s.cookie())
        .header("Origin", s.origin())
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // X-Muster with another value
    let r = s
        .http
        .post(&url)
        .header("Cookie", s.cookie())
        .header("Origin", s.origin())
        .header("X-Muster", "0")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // no Origin
    let r = s
        .http
        .post(&url)
        .header("Cookie", s.cookie())
        .header("X-Muster", "1")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // other write verbs
    for m in [
        reqwest::Method::PUT,
        reqwest::Method::DELETE,
        reqwest::Method::PATCH,
        reqwest::Method::OPTIONS,
    ] {
        let r = s
            .http
            .request(m.clone(), &url)
            .header("Cookie", s.cookie())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{m}");
        no_cors(&r);
    }
    // all three: it gets as far as the handler (an unknown agent is a 400, not a 403)
    let r = s.post("/api/v1/sessions", body).await;
    assert_eq!(r.status(), 400);
    s.stop().await;
}

#[tokio::test]
async fn the_token_exchange_sets_a_strict_http_only_cookie_and_csp_is_on_html() {
    let s = Srv::new(&[]).await;
    let r = s
        .http
        .get(s.url(&format!("/?t={}", s.token)))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    assert_eq!(r.headers()["location"], "/");
    let c = r.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(c.starts_with(&s.cookie()), "{c}");
    for part in ["HttpOnly", "SameSite=Strict", "Path=/"] {
        assert!(c.contains(part), "{c}");
    }
    assert!(r.headers().contains_key("content-security-policy"));
    no_cors(&r);
    // the cookie opens the page and the API; the page carries the CSP exactly
    let r = s.get("/").await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.headers()["content-security-policy"],
        muster_server::csp(s.port).as_str()
    );
    assert_eq!(
        muster_server::csp(s.port),
        format!("default-src 'self'; connect-src 'self' ws://127.0.0.1:{p} ws://localhost:{p}; img-src 'self' data:; style-src 'self' 'unsafe-inline'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'", p = s.port)
    );
    no_cors(&r);
    let b = s.get_json("/api/v1/bootstrap").await;
    assert_eq!(b["port"], s.port);
    assert_eq!(b["theme"], "system");
    // 404s and API responses carry no CORS header either
    let r = s.get("/api/v1/sessions/unknown").await;
    assert_eq!(r.status(), 404);
    no_cors(&r);
    s.stop().await;
}
