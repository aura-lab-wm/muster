//! The local server the window talks to, and the only place that knows which one it is.
//!
//! * feature `with-server`: `aura_server::start` runs in this process on 127.0.0.1, port 0.
//! * default: a tiny loopback listener serves the static placeholder page, so the window (and
//!   `--selftest`) behave the same in both builds: one `http://127.0.0.1:<port>/` origin.

use std::net::SocketAddr;

/// A running server: where it listens, its per-launch token, and how to stop it.
pub struct Running {
    pub addr: SocketAddr,
    pub token: String,
    /// True when this is the real aura-server, false for the placeholder page.
    pub real: bool,
    inner: imp::Inner,
}

impl Running {
    /// `http://127.0.0.1:<port>/?t=<token>`: the URL the one window loads. Never logged.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/?t={}", self.addr.port(), self.token)
    }

    pub fn stop(self) {
        imp::stop(self.inner);
    }
}

pub fn start() -> Result<Running, String> {
    imp::start()
}

// ---- the real server ------------------------------------------------------------------------
#[cfg(feature = "with-server")]
mod imp {
    use super::Running;

    pub struct Inner {
        rt: tokio::runtime::Runtime,
        handle: aura_server::ServerHandle,
    }

    pub fn start() -> Result<Running, String> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| format!("cannot start the async runtime: {e}"))?;
        // A GUI launch has no useful cwd (Finder starts apps in `/`): new sessions start in the
        // user's home unless the request names a directory.
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let mut cfg = aura_server::ServerConfig::new(home);
        cfg.port = 0; // a free port, never the browser front door's 3108
        let (addr, token, handle) = rt
            .block_on(aura_server::start(cfg))
            .map_err(|e| format!("cannot start aura-server: {e:#}"))?;
        Ok(Running {
            addr,
            token,
            real: true,
            inner: Inner { rt, handle },
        })
    }

    pub fn stop(inner: Inner) {
        // closes every live session (their process trees are killed) before the runtime goes
        inner.rt.block_on(inner.handle.stop());
    }
}

// ---- the placeholder ------------------------------------------------------------------------
#[cfg(not(feature = "with-server"))]
mod imp {
    use super::Running;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const PAGE: &str = include_str!("../ui/index.html");

    pub struct Inner {
        stop: Arc<AtomicBool>,
        thread: std::thread::JoinHandle<()>,
    }

    pub fn start() -> Result<Running, String> {
        let l = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("cannot bind: {e}"))?;
        let addr = l.local_addr().map_err(|e| e.to_string())?;
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let port = addr.port();
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match l.accept() {
                    Ok((mut s, _)) => {
                        let _ = s.set_nonblocking(false);
                        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        let mut buf = [0u8; 2048];
                        let _ = s.read(&mut buf);
                        // Same shape as the real server's page CSP (WebSocket origins named).
                        let csp = format!(
                            "default-src 'self'; connect-src 'self' ws://127.0.0.1:{port} ws://localhost:{port}; img-src 'self' data:; \
                             style-src 'self' 'unsafe-inline'; font-src 'self'; \
                             frame-ancestors 'none'; base-uri 'none'"
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
                             Content-Length: {}\r\nContent-Security-Policy: {csp}\r\n\
                             X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
                             Cache-Control: no-store\r\nConnection: close\r\n\r\n{PAGE}",
                            PAGE.len()
                        );
                        let _ = s.write_all(resp.as_bytes());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Running {
            addr,
            token: "placeholder".into(),
            real: false,
            inner: Inner { stop, thread },
        })
    }

    pub fn stop(inner: Inner) {
        inner.stop.store(true, Ordering::Relaxed);
        let _ = inner.thread.join();
    }
}
