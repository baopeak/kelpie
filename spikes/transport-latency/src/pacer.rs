//! Fixed-rate frame pacer with Kelpie's flow-control rule: at most `max_inflight` frames
//! sent and not yet acknowledged as decoded. A tick that cannot send skips the capture
//! (the clip simply continues with its next frame later), never a frame after "encode".

use crate::clip::{Clip, Frame};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::MissedTickBehavior;

#[derive(Default)]
pub struct Shared {
    /// Next sequence number = frames sent.
    sent: AtomicU32,
    /// Highest acknowledged seq + 1.
    acked: AtomicU32,
    skipped_gate: AtomicU32,
    skipped_busy: AtomicU32,
    bytes: AtomicU64,
    started: AtomicBool,
    start: Notify,
}

impl Shared {
    pub fn ack(&self, seq: u32) {
        self.acked.fetch_max(seq.saturating_add(1), Relaxed);
    }

    #[cfg(test)]
    pub fn acked(&self) -> u32 {
        self.acked.load(Relaxed)
    }

    pub fn start(&self) {
        if !self.started.swap(true, Relaxed) {
            self.start.notify_one();
        }
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "sent": self.sent.load(Relaxed),
            "acked": self.acked.load(Relaxed),
            "skipped_gate": self.skipped_gate.load(Relaxed),
            "skipped_busy": self.skipped_busy.load(Relaxed),
            "bytes": self.bytes.load(Relaxed),
        })
    }
}

/// Runs until aborted. `emit(seq, frame, send_ms)` hands the frame to the transport and
/// returns false when the transport is busy (the tick is then skipped).
pub async fn run<F>(clip: Arc<Clip>, max_inflight: u32, shared: Arc<Shared>, mut emit: F)
where
    F: FnMut(u32, &Frame, f64) -> bool,
{
    shared.start.notified().await;
    let mut ticker = tokio::time::interval(Duration::from_secs_f64(1.0 / clip.fps as f64));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut index = 0usize;
    loop {
        ticker.tick().await;
        let sent = shared.sent.load(Relaxed);
        if max_inflight > 0 && sent.saturating_sub(shared.acked.load(Relaxed)) >= max_inflight {
            shared.skipped_gate.fetch_add(1, Relaxed);
            continue;
        }
        let frame = &clip.frames[index];
        if emit(sent, frame, crate::proto::now_ms()) {
            shared.sent.store(sent + 1, Relaxed);
            shared.bytes.fetch_add(frame.data.len() as u64, Relaxed);
            index = (index + 1) % clip.frames.len();
        } else {
            shared.skipped_busy.fetch_add(1, Relaxed);
        }
    }
}
