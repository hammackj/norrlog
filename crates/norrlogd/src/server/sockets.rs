//! The WebSocket streams: snapshots and events.

use super::*;

pub(super) async fn events_upgrade(ws: WebSocketUpgrade, State(s): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| events_loop(socket, s))
}

/// Push each [`norrlog_api::Event`] as a JSON text frame.
///
/// Nothing is sent on connect: events are news, and the state they change is
/// a request away. A client that falls behind by more than the channel holds
/// is told how many it missed in a log line, not on the wire, and should
/// re-read whatever it keeps.
pub(super) async fn events_loop(mut socket: WebSocket, state: AppState) {
    let _client = state.life.connect();
    let mut rx = state.events.subscribe();
    loop {
        tokio::select! {
            got = rx.recv() => match got {
                Ok(e) => {
                    let body = serde_json::to_string(&e).unwrap_or_else(|_| "{}".into());
                    if socket.send(Message::Text(body.into())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    eprintln!("[norrlogd] events: a client fell {n} behind");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            // Read only to notice the client going: otherwise a quiet stream
            // finds out at the next event, which may be an hour away, and the
            // daemon counts a client that left as still here.
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            },
        }
    }
}

// ---------------------------------------------------------------------------
// WebSocket
// ---------------------------------------------------------------------------

pub(super) async fn ws_upgrade(ws: WebSocketUpgrade, State(s): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| ws_loop(socket, s))
}

/// Push a fresh snapshot on every update.
///
/// Clients get the current state immediately on connect so the overlay renders
/// without waiting for the next combat line.
pub(super) async fn ws_loop(mut socket: WebSocket, state: AppState) {
    let _client = state.life.connect();
    let mut rx = state.updates.subscribe();

    let initial = { state.snapshot.reading("snapshot").clone() };
    if send_snapshot(&mut socket, &initial).await.is_err() {
        return;
    }

    loop {
        // A lagging client misses intermediate updates, which is harmless: the
        // next snapshot is complete in itself. The socket is read only to
        // notice a close, which otherwise went unseen until the next send.
        tokio::select! {
            got = rx.recv() => match got {
                Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => continue,
            },
        }
        let snap = { state.snapshot.reading("snapshot").clone() };
        if send_snapshot(&mut socket, &snap).await.is_err() {
            break;
        }
    }
}

pub(super) async fn send_snapshot(
    socket: &mut WebSocket,
    snap: &Snapshot,
) -> Result<(), axum::Error> {
    let body = serde_json::to_string(snap).unwrap_or_else(|_| "{}".to_string());
    socket.send(Message::Text(body.into())).await
}
