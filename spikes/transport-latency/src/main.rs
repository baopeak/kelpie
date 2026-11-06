//! Transport latency spike.
//!
//! `serve`      streams a recorded H.264 Annex B clip, one access unit per tick, over
//!              WebSocket (TCP) and WebTransport (QUIC), with an input echo on each.
//! `udp-proxy`  userspace UDP relay that drops and delays datagrams (QUIC impairment).
//! `tcp-proxy`  userspace TCP relay that delays bytes (it cannot drop TCP segments).
//!
//! Run instructions and results: `plans/reports/spike-261107-webtransport-latency.md`.

mod clip;
mod pacer;
mod proto;
mod proxy;
mod serve;
mod ws;
mod wt;

use tokio::io::AsyncReadExt;

/// Minimal `--key value` argument list.
pub struct Args(Vec<String>);

impl Args {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .position(|a| a == key)
            .and_then(|i| self.0.get(i + 1))
            .map(String::as_str)
    }

    pub fn all(&self, key: &str) -> Vec<&str> {
        self.0
            .windows(2)
            .filter(|w| w[0] == key)
            .map(|w| w[1].as_str())
            .collect()
    }

    pub fn flag(&self, key: &str) -> bool {
        self.0.iter().any(|a| a == key)
    }

    pub fn num<T: std::str::FromStr>(&self, key: &str, default: T) -> anyhow::Result<T>
    where
        T::Err: std::fmt::Display,
    {
        match self.get(key) {
            None => Ok(default),
            Some(v) => v
                .parse()
                .map_err(|e| anyhow::anyhow!("{key} {v}: {e}")),
        }
    }
}

/// Exit cleanly when stdin closes, so a driver can stop the process without killing it.
/// `on_exit` prints final counters first.
pub fn exit_on_stdin_eof(on_exit: impl FnOnce() + Send + 'static) {
    tokio::spawn(async move {
        let mut stdin = tokio::io::stdin();
        let mut buf = [0u8; 256];
        loop {
            match stdin.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        on_exit();
        std::process::exit(0);
    });
}

#[cfg(windows)]
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(period: u32) -> u32;
}

/// 1 ms timer resolution for the frame pacer and the delay lines (Windows defaults to 15.6 ms).
fn raise_timer_resolution() {
    #[cfg(windows)]
    unsafe {
        timeBeginPeriod(1);
    }
}

const USAGE: &str = "usage:
  transport-latency-spike serve --clip 30=PATH [--clip 60=PATH] [--http 127.0.0.1:8740]
        [--wt 127.0.0.1:8741] [--san NAME]... [--wt-cert PEM --wt-key PEM] [--cc cubic|bbr|newreno]
        [--results DIR] [--web DIR] [--exit-on-stdin-eof]
  transport-latency-spike udp-proxy --listen ADDR --upstream ADDR [--loss PCT] [--delay-ms ONE_WAY]
        [--seed N] [--exit-on-stdin-eof]
  transport-latency-spike tcp-proxy --listen ADDR --upstream ADDR [--delay-ms ONE_WAY] [--exit-on-stdin-eof]";

fn main() -> anyhow::Result<()> {
    raise_timer_resolution();
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let cmd = argv.remove(0);
    let args = Args(argv);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match cmd.as_str() {
        "serve" => rt.block_on(serve::run(args)),
        "udp-proxy" => rt.block_on(proxy::udp(args)),
        "tcp-proxy" => rt.block_on(proxy::tcp(args)),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}
