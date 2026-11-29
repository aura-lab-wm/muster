//! `/ws`: server to client only. Every live session's events and the session summaries.
//! Commands go through REST. The cookie and the pinned Origin were checked before the upgrade.

use crate::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;

/// A send that takes longer than this (a peer that does not read) ends the connection.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// One admitted connection; the slot is released when it drops.
struct Conn(Arc<AppState>);

impl Drop for Conn {
    fn drop(&mut self) {
        self.0.ws_conns.fetch_sub(1, Ordering::SeqCst);
    }
}

pub async fn handler(State(st): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    if st.ws_conns.fetch_add(1, Ordering::SeqCst) >= st.max_ws {
        st.ws_conns.fetch_sub(1, Ordering::SeqCst);
        return crate::util::err(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "{} WebSocket connections are open; close one first",
                st.max_ws
            ),
        );
    }
    let conn = Conn(st.clone());
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |sock| async move {
            run(st, sock).await;
            drop(conn);
        })
}

/// Send one text frame; `false` = the peer is gone, too slow, or the server is stopping.
async fn send(sock: &mut WebSocket, text: String, down: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        r = tokio::time::timeout(SEND_TIMEOUT, sock.send(Message::Text(text.into()))) => matches!(r, Ok(Ok(()))),
        _ = down.changed() => false,
    }
}

async fn run(st: Arc<AppState>, mut sock: WebSocket) {
    // Subscribe first so nothing falls between the snapshot and the stream.
    let mut rx = st.tx.subscribe();
    let mut down = st.shutdown.subscribe();
    let snap = || json!({"type": "sessions", "sessions": st.sessions_list()}).to_string();
    if !send(&mut sock, snap(), &mut down).await {
        return;
    }
    loop {
        tokio::select! {
            m = rx.recv() => {
                let out = match m {
                    Ok(s) => s.to_string(),
                    // Missed messages: tell the client to replay with `?since=` and resend the summaries.
                    Err(RecvError::Lagged(_)) => {
                        if !send(&mut sock, json!({"type": "resync"}).to_string(), &mut down).await { break; }
                        snap()
                    }
                    Err(RecvError::Closed) => break,
                };
                if !send(&mut sock, out, &mut down).await { break; }
            }
            c = sock.recv() => match c {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => {}
            },
            _ = down.changed() => break,
        }
    }
}
