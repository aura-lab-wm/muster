//! A tiny HTTP/1.1 client for the one server this process runs, over loopback only.
//!
//! The shell reads which request a session is waiting on, and answers it from a notification
//! button, through the same `/api/v1` routes the popover uses (so the server's own checks apply:
//! pinned `Host`, pinned `Origin` and `X-Muster` on a write, the per-launch cookie). It never
//! connects anywhere but `127.0.0.1:<port>` and never writes the token to a log or an error.
//! Building a request and reading a response are pure and tested; only `Loopback::call` does I/O.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::fmt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

/// How long a connect, a write or a read may take; the server is in this process.
const IO_TIMEOUT: Duration = Duration::from_secs(3);
/// More than this in a response is not one of ours.
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

/// The cookie the server sets for a launch: `muster_session_<port>` (`muster_server::cookie_name`).
fn cookie_name(port: u16) -> String {
    format!("muster_session_{port}")
}

/// Where the server is and the per-launch token that lets this process in. `Debug` hides the token.
#[derive(Clone)]
pub struct Loopback {
    port: u16,
    token: String,
}

impl fmt::Debug for Loopback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Loopback")
            .field("port", &self.port)
            .field("token", &"<hidden>")
            .finish()
    }
}

/// A path the server serves: absolute, no query, no whitespace or control character (so a
/// session id can never add a header line).
fn plain_path(p: &str) -> bool {
    p.starts_with('/')
        && p.len() <= 200
        && p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
}

/// The request text for `method path`, with `body` (JSON) for a write; `None` when the path or
/// the token holds anything that does not belong in a header.
pub fn build_request(
    method: &str,
    path: &str,
    port: u16,
    token: &str,
    body: Option<&str>,
) -> Option<String> {
    let token_ok = !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic() && b != b';');
    if !plain_path(path) || !token_ok || !matches!(method, "GET" | "POST") {
        return None;
    }
    let mut r = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {}={token}\r\nAccept: application/json\r\nConnection: close\r\n",
        cookie_name(port)
    );
    if method == "POST" {
        let body = body.unwrap_or("{}");
        r.push_str(&format!(
            "Origin: http://127.0.0.1:{port}\r\nX-Muster: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ));
    } else {
        r.push_str("\r\n");
    }
    Some(r)
}

/// The status and the body of a complete response (`Connection: close`, so it ends at EOF);
/// a chunked body is joined. `None` for anything that is not an HTTP/1.1 response.
pub fn parse_response(raw: &[u8]) -> Option<(u16, Vec<u8>)> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..split]).ok()?;
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next()?;
    let mut parts = status_line.split(' ');
    if !parts.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let status: u16 = parts.next()?.parse().ok()?;
    let chunked = lines.any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.eq_ignore_ascii_case("transfer-encoding") && v.trim().eq_ignore_ascii_case("chunked")
        })
    });
    Some((
        status,
        if chunked {
            dechunk(body)?
        } else {
            body.to_vec()
        },
    ))
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(&b[..eol]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        b = &b[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        if b.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&b[..size]);
        b = &b[size + 2..];
    }
}

impl Loopback {
    pub fn new(port: u16, token: String) -> Self {
        Self { port, token }
    }

    /// One request, one response. `Ok` for a 2xx answer; the error never carries the token.
    fn call(&self, method: &str, path: &str, body: Option<&str>) -> Result<Vec<u8>, String> {
        let req = build_request(method, path, self.port, &self.token, body)
            .ok_or_else(|| "not a request this client sends".to_string())?;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let mut s =
            TcpStream::connect_timeout(&addr, IO_TIMEOUT).map_err(|e| format!("connect: {e}"))?;
        s.set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        s.set_write_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        s.write_all(req.as_bytes())
            .map_err(|e| format!("write: {e}"))?;
        let mut raw = Vec::new();
        s.take(MAX_RESPONSE as u64)
            .read_to_end(&mut raw)
            .map_err(|e| format!("read: {e}"))?;
        let (status, body) =
            parse_response(&raw).ok_or_else(|| "not an HTTP response".to_string())?;
        if (200..300).contains(&status) {
            Ok(body)
        } else {
            Err(format!("{method} {path}: HTTP {status}"))
        }
    }

    pub fn get_json(&self, path: &str) -> Result<serde_json::Value, String> {
        let body = self.call("GET", path, None)?;
        serde_json::from_slice(&body).map_err(|e| format!("{path}: not JSON: {e}"))
    }

    /// Answer one permission request of a session with one of its offered options.
    pub fn answer(&self, session: &str, request: &str, option: &str) -> Result<(), String> {
        let body = serde_json::json!({ "request_id": request, "option": option }).to_string();
        self.call(
            "POST",
            &format!("/api/v1/sessions/{session}/permission"),
            Some(&body),
        )
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_carries_the_host_and_the_cookie_and_no_origin() {
        let r = build_request("GET", "/api/v1/sessions", 4321, "tok123", None).unwrap();
        assert!(r.starts_with("GET /api/v1/sessions HTTP/1.1\r\n"));
        assert!(r.contains("\r\nHost: 127.0.0.1:4321\r\n"));
        assert!(r.contains("\r\nCookie: muster_session_4321=tok123\r\n"));
        assert!(!r.contains("Origin"));
        assert!(r.ends_with("\r\n\r\n"));
    }

    #[test]
    fn a_write_carries_the_pinned_origin_the_muster_header_and_its_length() {
        let r = build_request(
            "POST",
            "/api/v1/sessions/abc/permission",
            4321,
            "tok",
            Some("{\"a\":1}"),
        )
        .unwrap();
        assert!(r.contains("\r\nOrigin: http://127.0.0.1:4321\r\n"));
        assert!(r.contains("\r\nX-Muster: 1\r\n"));
        assert!(r.contains("\r\nContent-Length: 7\r\n"));
        assert!(r.ends_with("\r\n\r\n{\"a\":1}"));
    }

    #[test]
    fn nothing_that_could_add_a_header_line_gets_into_a_request() {
        assert!(build_request("GET", "/api/v1/sessions", 1, "a\r\nX: y", None).is_none());
        assert!(build_request("GET", "/api/v1/sessions", 1, "a;b", None).is_none());
        assert!(build_request("GET", "/api/v1/sessions", 1, "", None).is_none());
        assert!(build_request("GET", "/api/v1/sessions/a b", 1, "t", None).is_none());
        assert!(build_request("GET", "/api/v1/x\r\nHost: evil", 1, "t", None).is_none());
        assert!(build_request("GET", "api/v1/sessions", 1, "t", None).is_none());
        assert!(build_request("GET", "/a?b=c", 1, "t", None).is_none());
        assert!(build_request("DELETE", "/api/v1/sessions", 1, "t", None).is_none());
    }

    #[test]
    fn a_response_is_its_status_and_body() {
        let raw =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(parse_response(raw), Some((200, b"{}".to_vec())));
        let nf = b"HTTP/1.1 404 Not Found\r\n\r\nnope";
        assert_eq!(parse_response(nf), Some((404, b"nope".to_vec())));
    }

    #[test]
    fn a_chunked_body_is_joined() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n";
        assert_eq!(parse_response(raw), Some((200, b"{\"a\":1}".to_vec())));
        let cut = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\nshort\r\n";
        assert_eq!(parse_response(cut), None);
    }

    #[test]
    fn something_that_is_not_http_is_refused() {
        assert_eq!(parse_response(b"garbage"), None);
        assert_eq!(parse_response(b"SSH-2.0 x\r\n\r\n"), None);
        assert_eq!(parse_response(b"HTTP/1.1 abc\r\n\r\n"), None);
    }

    #[cfg(feature = "with-server")]
    #[test]
    fn the_cookie_is_the_one_the_server_sets() {
        assert_eq!(cookie_name(4321), muster_server::cookie_name(4321));
    }

    #[test]
    fn the_token_is_not_in_the_debug_text() {
        let l = Loopback::new(9, "secret-token".into());
        assert!(!format!("{l:?}").contains("secret-token"));
    }
}
