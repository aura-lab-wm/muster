//! `muster web`: serve the UI and API on 127.0.0.1. Prints the one link that opens it (stdout,
//! nothing else); logs go to stderr. It never opens a browser.

use anyhow::Result;
use muster_server::{start, ServerConfig};
use std::path::PathBuf;
use std::process::ExitCode;

pub fn run(port: Option<u16>, cwd: Option<PathBuf>, test_argv: Vec<String>) -> Result<ExitCode> {
    let mut overrides = std::collections::BTreeMap::new();
    for t in test_argv {
        let (agent, json) = t
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--test-argv wants <agent>=<JSON argv>"))?;
        overrides.insert(
            agent.to_string(),
            serde_json::from_str::<Vec<String>>(json)?,
        );
    }
    let cwd = match cwd {
        Some(c) => std::fs::canonicalize(&c)
            .map_err(|e| anyhow::anyhow!("cannot use {}: {e}", c.display()))?,
        None => std::env::current_dir()?,
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let mut cfg = ServerConfig::new(cwd);
        if let Some(p) = port {
            cfg.port = p;
        }
        cfg.argv_overrides = overrides;
        let (addr, token, handle) = start(cfg).await?;
        println!("http://127.0.0.1:{}/?t={token}", addr.port());
        eprintln!("muster web: listening on {addr}; Ctrl-C stops it and closes every session");
        wait_for_signal().await;
        eprintln!("muster web: stopping");
        handle.stop().await;
        Ok(ExitCode::SUCCESS)
    })
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    #[cfg(windows)]
    {
        // Ctrl-Break, closing the console window and logging off all end the server the same way
        // Ctrl-C does: every session is closed and its end is recorded.
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};
        if let (Ok(mut b), Ok(mut c), Ok(mut s)) = (ctrl_break(), ctrl_close(), ctrl_shutdown()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = b.recv() => {}
                _ = c.recv() => {}
                _ = s.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
