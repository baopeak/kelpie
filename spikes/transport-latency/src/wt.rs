//! WebTransport over QUIC.
//!
//! Video, `mode=streams` (default): one unidirectional stream per frame, older frames first
//! (priority = -seq), so a lost packet delays only the frame it belongs to.
//! Video, `mode=single`: every frame on one long unidirectional stream, length-prefixed:
//! the same head-of-line blocking as a TCP byte stream, with QUIC's loss recovery.
//! Control: the client's bidirectional stream carries START, STATS and a reliable echo
//! (channel 1). Datagrams carry the unreliable echo (channel 0) and cumulative acks.

use crate::pacer::{self, Shared};
use crate::proto;
use crate::serve::{parse_query, App, SessionOpts};
use anyhow::Result;
use std::sync::Arc;
use tokio::sync::mpsc;
use wtransport::endpoint::endpoint_side::Server;
use wtransport::endpoint::IncomingSession;
use wtransport::{Connection, Endpoint};

pub async fn accept_loop(endpoint: Endpoint<Server>, app: Arc<App>) {
    loop {
        let incoming = endpoint.accept().await;
        let app = app.clone();
        tokio::spawn(async move {
            if let Err(e) = session(incoming, app).await {
                eprintln!("wt session: {e:#}");
            }
        });
    }
}

fn quic_stats(conn: &Connection) -> serde_json::Value {
    let s = conn.quic_connection().stats();
    serde_json::json!({
        "rtt_ms": s.path.rtt.as_secs_f64() * 1000.0,
        "cwnd": s.path.cwnd,
        "congestion_events": s.path.congestion_events,
        "lost_packets": s.path.lost_packets,
        "sent_packets": s.path.sent_packets,
        "mtu": s.path.current_mtu,
    })
}

fn stats_json(shared: &Shared, conn: &Connection) -> serde_json::Value {
    let mut v = shared.json();
    v["quic"] = quic_stats(conn);
    v
}

async fn session(incoming: IncomingSession, app: Arc<App>) -> Result<()> {
    let request = incoming.await?;
    let q = parse_query(request.path());
    let opts = SessionOpts::from_query(&q, &app)?;
    let single = q.get("mode").is_some_and(|m| m == "single");
    let conn = request.accept().await?;
    let shared = Arc::new(Shared::default());

    let (mut ctl_send, mut ctl_recv) = conn.accept_bi().await?;
    let (ctl_tx, mut ctl_rx) = mpsc::channel::<Vec<u8>>(1024);
    let ctl_writer = tokio::spawn(async move {
        while let Some(m) = ctl_rx.recv().await {
            if ctl_send.write_all(&m).await.is_err() {
                break;
            }
        }
    });
    let ctl_reader = {
        let (shared, conn) = (shared.clone(), conn.clone());
        tokio::spawn(async move {
            loop {
                let mut kind = [0u8; 1];
                if ctl_recv.read_exact(&mut kind).await.is_err() {
                    break;
                }
                let Some(len) = proto::client_msg_len(kind[0]) else { break };
                let mut m = vec![0u8; len];
                m[0] = kind[0];
                if ctl_recv.read_exact(&mut m[1..]).await.is_err() {
                    break;
                }
                if let Some(r) = proto::handle(&m, &shared, || stats_json(&shared, &conn)) {
                    if ctl_tx.send(r).await.is_err() {
                        break;
                    }
                }
            }
        })
    };
    let datagrams = {
        let (shared, conn) = (shared.clone(), conn.clone());
        tokio::spawn(async move {
            while let Ok(d) = conn.receive_datagram().await {
                if let Some(r) = proto::handle(&d, &shared, || serde_json::Value::Null) {
                    let _ = conn.send_datagram(r);
                }
            }
        })
    };

    let mut tasks = vec![ctl_writer, ctl_reader, datagrams];
    if single {
        let mut stream = conn.open_uni().await?.await?;
        let (vid_tx, mut vid_rx) = mpsc::channel::<Vec<u8>>(1);
        tasks.push(tokio::spawn(async move {
            while let Some(m) = vid_rx.recv().await {
                if stream.write_all(&m).await.is_err() {
                    break;
                }
            }
        }));
        tasks.push(tokio::spawn(pacer::run(opts.clip.clone(), opts.inflight, shared.clone(), move |seq, f, t| {
            vid_tx.try_send(proto::video_message(seq, f.key, t, &f.data, true)).is_ok()
        })));
    } else {
        let conn = conn.clone();
        tasks.push(tokio::spawn(pacer::run(opts.clip.clone(), opts.inflight, shared.clone(), move |seq, f, t| {
            let m = proto::video_message(seq, f.key, t, &f.data, false);
            let conn = conn.clone();
            tokio::spawn(async move {
                let sent: Result<()> = async {
                    let mut s = conn.open_uni().await?.await?;
                    s.set_priority(-(seq as i32));
                    s.write_all(&m).await?;
                    s.finish().await?;
                    Ok(())
                }
                .await;
                if let Err(e) = sent {
                    eprintln!("wt frame {seq}: {e:#}");
                }
            });
            true
        })));
    }

    let reason = conn.closed().await;
    for t in &tasks {
        t.abort();
    }
    println!(
        "wt session end mode={} reason={reason} {}",
        if single { "single" } else { "streams" },
        stats_json(&shared, &conn)
    );
    Ok(())
}
