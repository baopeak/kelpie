//! Userspace impairment relays.
//!
//! UDP: each datagram is dropped with probability `--loss` percent, in each direction
//! independently, and the rest are delayed by `--delay-ms` (one way, so added RTT is twice
//! that). Order is kept. This is real packet loss for QUIC, whose transport runs in user space.
//!
//! TCP: bytes are delayed by `--delay-ms` each way. A relay terminates TCP on both sides, so it
//! cannot drop a segment of the end-to-end connection: no `--loss` here, by design.

use crate::Args;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::Instant;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }

    /// xorshift64*
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn chance(&mut self, p: f64) -> bool {
        p > 0.0 && ((self.next() >> 11) as f64 / (1u64 << 53) as f64) < p
    }
}

#[derive(Default)]
struct Counters {
    up_pkts: AtomicU64,
    up_drop: AtomicU64,
    up_bytes: AtomicU64,
    down_pkts: AtomicU64,
    down_drop: AtomicU64,
    down_bytes: AtomicU64,
    max_len: AtomicU64,
}

impl Counters {
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "up_pkts": self.up_pkts.load(Relaxed),
            "up_drop": self.up_drop.load(Relaxed),
            "up_bytes": self.up_bytes.load(Relaxed),
            "down_pkts": self.down_pkts.load(Relaxed),
            "down_drop": self.down_drop.load(Relaxed),
            "down_bytes": self.down_bytes.load(Relaxed),
            "max_len": self.max_len.load(Relaxed),
        })
    }
}

struct Impairment {
    loss: f64,
    delay: Duration,
}

fn impairment(a: &Args) -> Result<Impairment> {
    let loss: f64 = a.num("--loss", 0.0)?;
    let delay_ms: f64 = a.num("--delay-ms", 0.0)?;
    anyhow::ensure!((0.0..100.0).contains(&loss), "--loss is a percentage below 100");
    anyhow::ensure!(delay_ms >= 0.0, "--delay-ms must be >= 0");
    Ok(Impairment { loss: loss / 100.0, delay: Duration::from_secs_f64(delay_ms / 1000.0) })
}

fn report(kind: &'static str, counters: Arc<Counters>, a: &Args) {
    let c = counters.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tick.tick().await;
            println!("{kind} {}", c.json());
        }
    });
    if a.flag("--exit-on-stdin-eof") {
        crate::exit_on_stdin_eof(move || println!("{kind} final {}", counters.json()));
    }
}

type Packet = (Instant, Vec<u8>, SocketAddr);

/// A FIFO delay line that sends each packet from `sock` when it is due.
fn delay_line(sock: Arc<UdpSocket>) -> mpsc::UnboundedSender<Packet> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Packet>();
    tokio::spawn(async move {
        while let Some((due, pkt, to)) = rx.recv().await {
            tokio::time::sleep_until(due).await;
            let _ = sock.send_to(&pkt, to).await;
        }
    });
    tx
}

pub async fn udp(a: Args) -> Result<()> {
    let listen: SocketAddr = a.get("--listen").context("--listen ADDR")?.parse()?;
    let upstream: SocketAddr = a.get("--upstream").context("--upstream ADDR")?.parse()?;
    let imp = Arc::new(impairment(&a)?);
    let seed: u64 = a.num("--seed", 0x5eed_1234)?;
    let counters = Arc::new(Counters::default());
    report("udp", counters.clone(), &a);

    let sock = Arc::new(UdpSocket::bind(listen).await?);
    let to_client = delay_line(sock.clone());
    let mut sessions: HashMap<SocketAddr, (Arc<UdpSocket>, mpsc::UnboundedSender<Packet>)> = HashMap::new();
    let mut rng = Rng::new(seed);
    let mut buf = vec![0u8; 65536];
    println!(
        "udp proxy {listen} -> {upstream}, loss {}% each way, delay {} ms each way",
        imp.loss * 100.0,
        imp.delay.as_secs_f64() * 1000.0
    );
    loop {
        // Windows reports ICMP port-unreachable as a receive error (WSAECONNRESET): ignore it.
        let Ok((n, client)) = sock.recv_from(&mut buf).await else { continue };
        counters.up_pkts.fetch_add(1, Relaxed);
        counters.up_bytes.fetch_add(n as u64, Relaxed);
        counters.max_len.fetch_max(n as u64, Relaxed);
        let session = match sessions.get(&client) {
            Some(s) => s.clone(),
            None => {
                let bind: SocketAddr = if upstream.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse()?;
                let up = Arc::new(UdpSocket::bind(bind).await?);
                let line = delay_line(up.clone());
                let (up_r, to_client, imp, counters) = (up.clone(), to_client.clone(), imp.clone(), counters.clone());
                let mut down_rng = Rng::new(seed ^ rng.next());
                tokio::spawn(async move {
                    let mut b = vec![0u8; 65536];
                    loop {
                        let Ok((n, from)) = up_r.recv_from(&mut b).await else { continue };
                        if from != upstream {
                            continue;
                        }
                        counters.down_pkts.fetch_add(1, Relaxed);
                        counters.down_bytes.fetch_add(n as u64, Relaxed);
                        counters.max_len.fetch_max(n as u64, Relaxed);
                        if down_rng.chance(imp.loss) {
                            counters.down_drop.fetch_add(1, Relaxed);
                            continue;
                        }
                        if to_client.send((Instant::now() + imp.delay, b[..n].to_vec(), client)).is_err() {
                            break;
                        }
                    }
                });
                let s = (up, line);
                sessions.insert(client, s.clone());
                s
            }
        };
        if rng.chance(imp.loss) {
            counters.up_drop.fetch_add(1, Relaxed);
            continue;
        }
        let _ = session.1.send((Instant::now() + imp.delay, buf[..n].to_vec(), upstream));
    }
}

pub async fn tcp(a: Args) -> Result<()> {
    let listen: SocketAddr = a.get("--listen").context("--listen ADDR")?.parse()?;
    let upstream: SocketAddr = a.get("--upstream").context("--upstream ADDR")?.parse()?;
    let imp = impairment(&a)?;
    anyhow::ensure!(imp.loss == 0.0, "tcp-proxy cannot drop segments of an end-to-end TCP connection");
    let delay = imp.delay;
    let counters = Arc::new(Counters::default());
    report("tcp", counters.clone(), &a);
    let listener = TcpListener::bind(listen).await?;
    println!("tcp proxy {listen} -> {upstream}, delay {} ms each way", delay.as_secs_f64() * 1000.0);
    loop {
        let (client, _) = listener.accept().await?;
        let counters = counters.clone();
        tokio::spawn(async move {
            let Ok(server) = TcpStream::connect(upstream).await else { return };
            let _ = client.set_nodelay(true);
            let _ = server.set_nodelay(true);
            let (cr, cw) = client.into_split();
            let (sr, sw) = server.into_split();
            tokio::join!(
                pipe(cr, sw, delay, counters.clone(), true),
                pipe(sr, cw, delay, counters, false)
            );
        });
    }
}

async fn pipe(
    mut r: tokio::net::tcp::OwnedReadHalf,
    mut w: tokio::net::tcp::OwnedWriteHalf,
    delay: Duration,
    counters: Arc<Counters>,
    up: bool,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    let reader = async move {
        let mut buf = vec![0u8; 65536];
        loop {
            match r.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let (p, b) = if up {
                        (&counters.up_pkts, &counters.up_bytes)
                    } else {
                        (&counters.down_pkts, &counters.down_bytes)
                    };
                    p.fetch_add(1, Relaxed);
                    b.fetch_add(n as u64, Relaxed);
                    if tx.send((Instant::now() + delay, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    };
    let writer = async move {
        while let Some((due, b)) = rx.recv().await {
            tokio::time::sleep_until(due).await;
            if w.write_all(&b).await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    };
    tokio::join!(reader, writer);
}

#[cfg(test)]
mod tests {
    use super::Rng;

    #[test]
    fn loss_rate_matches_the_requested_probability() {
        let mut rng = Rng::new(42);
        let n = 200_000;
        let dropped = (0..n).filter(|_| rng.chance(0.03)).count() as f64 / n as f64;
        assert!((dropped - 0.03).abs() < 0.002, "{dropped}");
        assert!(!(0..1000).any(|_| rng.chance(0.0)));
    }
}
