//! `aura-ai --selftest`: start the server, GET it over real HTTP, print what came back, exit.
//! No window, no webview, no Tauri runtime: this is how the bundle is verified headless.

use crate::server;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A minimal HTTP/1.1 GET to a loopback address (`Host` is the exact `127.0.0.1:<port>`).
fn get(addr: SocketAddr, path: &str, cookie: Option<&str>) -> Result<Reply, String> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e| format!("connect {addr}: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAccept: */*\r\nConnection: close\r\n",
        addr.port()
    );
    if let Some(c) = cookie {
        req.push_str(&format!("Cookie: {c}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| format!("read: {e}"))?;
    parse(&raw)
}

fn parse(raw: &[u8]) -> Result<Reply, String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no end of headers")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .ok_or("bad status line")?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    let body_bytes = &raw[split + 4..];
    let chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    let body = if chunked {
        dechunk(body_bytes)
    } else {
        body_bytes.to_vec()
    };
    Ok(Reply {
        status,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(nl) = b.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&b[..nl])
            .ok()
            .and_then(|s| usize::from_str_radix(s.split(';').next().unwrap_or("").trim(), 16).ok())
            .unwrap_or(0);
        if size == 0 || b.len() < nl + 2 + size {
            break;
        }
        out.extend_from_slice(&b[nl + 2..nl + 2 + size]);
        b = b.get(nl + 2 + size + 2..).unwrap_or(&[]);
    }
    out
}

fn short(s: &str) -> String {
    let one_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > 300 {
        format!("{}...", one_line.chars().take(300).collect::<String>())
    } else {
        one_line
    }
}

/// Run the check; returns the process exit code. Prints to stdout.
pub fn run() -> i32 {
    match check() {
        Ok(lines) => {
            for l in lines {
                crate::console::println(&l);
            }
            crate::console::println("selftest: ok");
            0
        }
        Err(e) => {
            crate::console::println(&format!("selftest: FAILED: {e}"));
            1
        }
    }
}

fn check() -> Result<Vec<String>, String> {
    let srv = server::start()?;
    let addr = srv.addr;
    let banner = crate::version_banner();
    crate::log_startup(&format!("{banner} --selftest on {addr}"));
    let mut out = vec![
        format!("release: {banner}"),
        format!(
            "server: {} on {addr} (token: {} chars, never printed)",
            if srv.real {
                "aura-server"
            } else {
                "placeholder"
            },
            srv.token.len()
        ),
    ];
    let result = (|| -> Result<(), String> {
        if srv.real {
            // 1. no cookie: the API must refuse
            let denied = get(addr, "/api/v1/bootstrap", None)?;
            out.push(format!(
                "GET /api/v1/bootstrap (no token) -> {}",
                denied.status
            ));
            if denied.status != 401 {
                return Err(format!(
                    "expected 401 without the token, got {}",
                    denied.status
                ));
            }
            // 2. the token exchange: GET /?t=<token> sets the session cookie
            let ex = get(addr, &format!("/?t={}", srv.token), None)?;
            let cookie = ex
                .header("set-cookie")
                .and_then(|c| c.split(';').next())
                .map(str::to_string)
                .ok_or("the token exchange set no cookie")?;
            out.push(format!("GET /?t=<token> -> {} (cookie set)", ex.status));
            // 3. the bootstrap, with the cookie
            let b = get(addr, "/api/v1/bootstrap", Some(&cookie))?;
            out.push(format!(
                "GET /api/v1/bootstrap (token) -> {} {}",
                b.status,
                short(&b.body)
            ));
            if b.status != 200 || !b.body.contains("\"version\"") {
                return Err("bootstrap did not answer 200 with a version".into());
            }
            // 4. the page itself: the real UI's index.html, not the "not built" placeholder
            let page = get(addr, "/", Some(&cookie))?;
            let csp = page.header("content-security-policy").unwrap_or("");
            out.push(format!(
                "GET / (token) -> {} {} ({} bytes)",
                page.status,
                page.header("content-type").unwrap_or("?"),
                page.body.len()
            ));
            out.push(format!("Content-Security-Policy: {csp}"));
            if page.status != 200 || !page.body.contains("<div id=\"root\">") {
                return Err("`/` is not the web UI's index.html".into());
            }
            if page.body.contains("was not built") {
                return Err("`/` is the placeholder page: the UI was not embedded".into());
            }
            let ws = format!(
                "connect-src 'self' ws://127.0.0.1:{p} ws://localhost:{p}",
                p = addr.port()
            );
            if !csp.contains(&ws) {
                return Err(format!("the CSP does not carry `{ws}`"));
            }
            // 4b. the menu bar popover's page: its own token exchange, then the app shell
            let px = get(addr, &format!("/menubar?t={}", srv.token), None)?;
            let pcookie = px
                .header("set-cookie")
                .and_then(|c| c.split(';').next())
                .map(str::to_string)
                .ok_or("the /menubar token exchange set no cookie")?;
            out.push(format!(
                "GET /menubar?t=<token> -> {} (cookie set, location {})",
                px.status,
                px.header("location").unwrap_or("?")
            ));
            if px.status != 303 || px.header("location") != Some("/menubar") {
                return Err("the /menubar token exchange did not redirect to /menubar".into());
            }
            let menubar = get(addr, "/menubar", Some(&pcookie))?;
            out.push(format!(
                "GET /menubar (token) -> {} {} ({} bytes)",
                menubar.status,
                menubar.header("content-type").unwrap_or("?"),
                menubar.body.len()
            ));
            if menubar.status != 200 || !menubar.body.contains("<div id=\"root\">") {
                return Err("`/menubar` is not the web UI's app shell".into());
            }
            // 5. one asset the page references: served with a script type
            let script = page
                .body
                .split('"')
                .find(|p| p.starts_with("./assets/") && p.ends_with(".js"))
                .map(|p| p.trim_start_matches('.').to_string())
                .ok_or("the page references no script")?;
            let js = get(addr, &script, Some(&cookie))?;
            out.push(format!(
                "GET {script} -> {} {} ({} bytes)",
                js.status,
                js.header("content-type").unwrap_or("?"),
                js.body.len()
            ));
            if js.status != 200
                || !js
                    .header("content-type")
                    .unwrap_or("")
                    .contains("javascript")
            {
                return Err("the UI script was not served as JavaScript".into());
            }
        } else {
            let r = get(addr, "/", None)?;
            out.push(format!("GET / -> {} {}", r.status, short(&r.body)));
            let csp = r.header("content-security-policy").unwrap_or("");
            out.push(format!("Content-Security-Policy: {csp}"));
            if r.status != 200 || (!r.body.contains("aura-ai") && !r.body.contains("AURA")) {
                return Err("the placeholder page did not answer 200".into());
            }
            if !csp.contains(&format!("ws://127.0.0.1:{}", addr.port())) {
                return Err("connect-src does not name the WebSocket origin".into());
            }
        }
        Ok(())
    })();
    srv.stop();
    result.map(|_| out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_length_and_chunked_replies() {
        let r = parse(b"HTTP/1.1 200 OK\r\nContent-Type: x\r\n\r\nhello").unwrap();
        assert_eq!((r.status, r.body.as_str()), (200, "hello"));
        let c =
            parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n")
                .unwrap();
        assert_eq!(c.body, "hello");
        assert_eq!(r.header("content-type"), Some("x"));
    }

    #[cfg(not(feature = "with-server"))]
    #[test]
    fn the_placeholder_selftest_passes_headless() {
        assert_eq!(run(), 0);
    }
}
