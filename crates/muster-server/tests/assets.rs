//! Static files: the embedded `web/dist` when it existed at build time, else the placeholder.

mod common;
use common::*;

#[cfg(web_dist)]
#[tokio::test]
async fn the_embedded_ui_is_served_with_the_right_types_the_spa_fallback_and_the_csp() {
    let s = Srv::new(&[]).await;
    let r = s.get("/").await;
    assert_eq!(r.status(), 200);
    assert!(r.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert_eq!(
        r.headers()["content-security-policy"],
        muster_server::csp(s.port).as_str()
    );
    let html = r.text().await.unwrap();
    assert!(html.contains("<div id=\"root\">"), "{html}");
    // no inline script: every <script> has a src (the CSP is script-src 'self')
    for part in html.split("<script").skip(1) {
        let tag = part.split('>').next().unwrap();
        assert!(tag.contains(" src="), "inline script: <script{tag}>");
    }
    // assets: find them in the page and check the type of each kind
    let find = |ext: &str| {
        html.split(['"', '\''])
            .find(|p| p.starts_with("./assets/") && p.ends_with(ext))
            .map(|p| p.trim_start_matches("./").to_string())
    };
    for (ext, want) in [(".js", "javascript"), (".css", "text/css")] {
        let path = find(ext).unwrap_or_else(|| panic!("no {ext} in the page"));
        let r = s.get(&format!("/{path}")).await;
        assert_eq!(r.status(), 200, "{path}");
        assert!(
            r.headers()["content-type"].to_str().unwrap().contains(want),
            "{path}"
        );
        assert!(r.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable"));
        assert!(r
            .headers()
            .keys()
            .all(|k| !k.as_str().starts_with("access-control-")));
    }
    // a client route falls back to the page; a missing file and a missing API path do not
    for p in ["/sessions/abc", "/start"] {
        let r = s.get(p).await;
        assert_eq!(r.status(), 200, "{p}");
        assert!(r.text().await.unwrap().contains("<div id=\"root\">"));
    }
    assert_eq!(s.get("/assets/nope.js").await.status(), 404);
    assert_eq!(s.get("/api/v1/nope").await.status(), 404);
    // without the cookie the page is the plain "open the link" page, never the app
    let r = s.http.get(s.url("/")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(!r.text().await.unwrap().contains("id=\"root\""));
    s.stop().await;
}

#[cfg(not(web_dist))]
#[tokio::test]
async fn without_a_web_build_a_placeholder_page_is_served() {
    let s = Srv::new(&[]).await;
    let r = s.get("/").await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.headers()["content-security-policy"],
        muster_server::csp(s.port).as_str()
    );
    assert!(r.text().await.unwrap().contains("was not built"));
    let r = s.get("/anything/else").await;
    assert_eq!(r.status(), 200);
    s.stop().await;
}
