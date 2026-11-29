//! `muster web --port 0`: one line on stdout (the link), a real listener behind it, no browser.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};

fn get(port: u16, path: &str, extra: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn muster_web_prints_only_the_link_and_serves_it() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_muster"))
        .args(["web", "--port", "0", "--cwd"])
        .arg(home.path())
        .env("MUSTER_HOME", home.path())
        .env("MUSTER_CODEX_RATE_LIMITS", "off")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let line = line.trim().to_string();
    let rest = line.strip_prefix("http://127.0.0.1:").expect(&line);
    let (port, token) = rest.split_once("/?t=").expect(&line);
    let port: u16 = port.parse().unwrap();
    assert_ne!(port, 0);
    assert_eq!(token.len(), 64);

    let r = get(port, &format!("/?t={token}"), "");
    assert!(r.starts_with("HTTP/1.1 303"), "{r}");
    assert!(
        r.contains(&format!("set-cookie: muster_session_{port}=")),
        "{r}"
    );
    let r = get(
        port,
        "/api/v1/bootstrap",
        &format!("Cookie: muster_session_{port}={token}\r\n"),
    );
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    assert!(r.contains(&format!("\"port\":{port}")), "{r}");
    let r = get(
        port,
        "/api/v1/bootstrap",
        "Origin: https://evil.example\r\n",
    );
    assert!(r.starts_with("HTTP/1.1 403"), "{r}");

    child.kill().unwrap();
    child.wait().unwrap();
    // nothing else was ever written to stdout
    let mut rest = String::new();
    out.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "");
}
