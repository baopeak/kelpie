//! WebSocket over TCP: video, acks and the echo share one socket (as Kelpie's link does today).
//! `?role=echo` opens an echo-only socket, to measure input on its own TCP connection.

use crate::pacer::{self, Shared};
use crate::proto;
use crate::serve::{App, SessionOpts};
use anyhow::Result;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc;

pub async fn handler(
    ws: WebSocketUpgrade,
    State(app): State<Arc<App>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    ws.on_upgrade(move |socket| async move {
        if let Err(e) = session(socket, app, q).await {
            eprintln!("ws session: {e:#}");
        }
    })
}

async fn session(socket: WebSocket, app: Arc<App>, q: HashMap<String, String>) -> Result<()> {
    let echo_only = q.get("role").is_some_and(|r| r == "echo");
    let opts = SessionOpts::from_query(&q, &app)?;
    let (mut sink, mut stream) = socket.split();
    // Replies jump the queue between messages, but still wait behind bytes already in the socket.
    let (ctl_tx, mut ctl_rx) = mpsc::channel::<Vec<u8>>(1024);
    let (vid_tx, mut vid_rx) = mpsc::channel::<Vec<u8>>(1);
    let writer = tokio::spawn(async move {
        loop {
            let m = tokio::select! {
                biased;
                m = ctl_rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
                // Disabled once the video sender is gone (echo-only socket).
                Some(m) = vid_rx.recv() => m,
            };
            if sink.send(Message::Binary(m.into())).await.is_err() {
                break;
            }
        }
    });

    let shared = Arc::new(Shared::default());
    let pacer = (!echo_only).then(|| {
        tokio::spawn(pacer::run(opts.clip.clone(), opts.inflight, shared.clone(), move |seq, f, t| {
            vid_tx.try_send(proto::video_message(seq, f.key, t, &f.data, false)).is_ok()
        }))
    });

    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            Message::Binary(b) => {
                if let Some(reply) = proto::handle(&b, &shared, || shared.json()) {
                    if ctl_tx.send(reply).await.is_err() {
                        break;
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    if let Some(p) = pacer {
        p.abort();
    }
    drop(ctl_tx);
    writer.abort();
    println!("ws session end {}{}", if echo_only { "(echo) " } else { "" }, shared.json());
    Ok(())
}
