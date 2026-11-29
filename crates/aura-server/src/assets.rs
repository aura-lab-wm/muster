//! The embedded web build (`web/dist`, when it existed at build time) or a placeholder.

#[cfg(web_dist)]
use axum::http::header::{self, HeaderValue};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};

#[cfg(web_dist)]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../web/dist/"]
struct Dist;

const PLACEHOLDER: &str = "<!doctype html><meta charset=utf-8><title>Partita</title>\
<body style=\"font:16px system-ui;margin:3rem\"><h1>Partita</h1>\
<p>The web UI was not built into this binary (<code>web/dist</code> did not exist at build time). \
The API is up under <code>/api/v1</code>.</p></body>";

fn file(path: &str) -> Option<Response> {
    #[cfg(web_dist)]
    {
        let f = Dist::get(path)?;
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let mut r = (StatusCode::OK, f.data.into_owned()).into_response();
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(mime.as_ref()).ok()?,
        );
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        Some(r)
    }
    #[cfg(not(web_dist))]
    {
        let _ = path;
        None
    }
}

pub async fn serve(uri: Uri) -> Response {
    let p = uri.path().trim_start_matches('/');
    if p.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    }
    let p = if p.is_empty() { "index.html" } else { p };
    if let Some(r) = file(p) {
        return r;
    }
    // A path with an extension that is not in the build is a miss; anything else is a client
    // route of the single-page app.
    let last = p.rsplit('/').next().unwrap_or("");
    if !last.contains('.') {
        if let Some(r) = file("index.html") {
            return r;
        }
    } else if cfg!(web_dist) {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    }
    crate::security::html(StatusCode::OK, PLACEHOLDER)
}
