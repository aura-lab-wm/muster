//! `/ws`: server to client only. Every live session's events and the session summaries.
//! Commands go through REST. The cookie and the pinned Origin were checked before the upgrade.

use crate::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

pub async fn handler(State(st): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |sock| run(st, sock))
}

async fn run(st: Arc<AppState>, mut sock: WebSocket) {
    // Subscribe first so nothing falls between the snapshot and the stream.
    let mut rx = st.tx.subscribe();
    let mut down = st.shutdown.subscribe();
    let snap = || json!({"type": "sessions", "sessions": st.sessions_list()}).to_string();
    if sock.send(Message::Text(snap().into())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            m = rx.recv() => {
                let out = match m {
                    Ok(s) => s.to_string(),
                    // Missed messages: tell the client to replay with `?since=` and resend the summaries.
                    Err(RecvError::Lagged(_)) => {
                        if sock.send(Message::Text(json!({"type": "resync"}).to_string().into())).await.is_err() { break; }
                        snap()
                    }
                    Err(RecvError::Closed) => break,
                };
                if sock.send(Message::Text(out.into())).await.is_err() { break; }
            }
            c = sock.recv() => match c {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => {}
            },
            _ = down.changed() => break,
        }
    }
}
