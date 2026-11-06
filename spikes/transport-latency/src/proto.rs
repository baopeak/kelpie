//! Binary messages shared by both transports. Little endian.
//!
//! server -> client
//!   1 VIDEO    [1][flags: bit0 key][u16 0][u32 seq][f64 send_ms][Annex B access unit]
//!   3 ECHO_REP [3][chan][u16 0][u32 id][f64 client_ms][f64 server_ms]          24 bytes
//!   6 STATS    [6][0][u16 0][u32 len][JSON]
//! client -> server
//!   2 ECHO_REQ [2][chan][u16 0][u32 id][f64 client_ms]                         16 bytes
//!   4 ACK      [4][0][u16 0][u32 seq]  cumulative: every frame up to seq decoded 8 bytes
//!   5 START    [5][0][u16 0][u32 0]                                             8 bytes
//!   7 STATS_RQ [7][0][u16 0][u32 0]                                             8 bytes
//!
//! On WebTransport the single-stream mode prefixes each VIDEO message with a u32 length.

use crate::pacer::Shared;

pub const VIDEO: u8 = 1;
pub const ECHO_REQ: u8 = 2;
pub const ECHO_REP: u8 = 3;
pub const ACK: u8 = 4;
pub const START: u8 = 5;
pub const STATS: u8 = 6;
pub const STATS_REQ: u8 = 7;
pub const VIDEO_HEADER: usize = 16;

pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

pub fn video_message(seq: u32, key: bool, send_ms: f64, data: &[u8], length_prefix: bool) -> Vec<u8> {
    let mut m = Vec::with_capacity(4 + VIDEO_HEADER + data.len());
    if length_prefix {
        m.extend_from_slice(&((VIDEO_HEADER + data.len()) as u32).to_le_bytes());
    }
    m.push(VIDEO);
    m.push(key as u8);
    m.extend_from_slice(&[0, 0]);
    m.extend_from_slice(&seq.to_le_bytes());
    m.extend_from_slice(&send_ms.to_le_bytes());
    m.extend_from_slice(data);
    m
}

/// Size of a client message, from its first byte.
pub fn client_msg_len(kind: u8) -> Option<usize> {
    match kind {
        ECHO_REQ => Some(16),
        ACK | START | STATS_REQ => Some(8),
        _ => None,
    }
}

fn u32_at(m: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([m[at], m[at + 1], m[at + 2], m[at + 3]])
}

/// Handle one client message; returns the reply to send on the same channel, if any.
pub fn handle(m: &[u8], shared: &Shared, stats: impl FnOnce() -> serde_json::Value) -> Option<Vec<u8>> {
    let kind = *m.first()?;
    if m.len() < client_msg_len(kind)? {
        return None;
    }
    match kind {
        ECHO_REQ => {
            let mut r = Vec::with_capacity(24);
            r.push(ECHO_REP);
            r.extend_from_slice(&m[1..16]);
            r.extend_from_slice(&now_ms().to_le_bytes());
            Some(r)
        }
        ACK => {
            shared.ack(u32_at(m, 4));
            None
        }
        START => {
            shared.start();
            None
        }
        STATS_REQ => {
            let json = stats().to_string().into_bytes();
            let mut r = Vec::with_capacity(8 + json.len());
            r.extend_from_slice(&[STATS, 0, 0, 0]);
            r.extend_from_slice(&(json.len() as u32).to_le_bytes());
            r.extend_from_slice(&json);
            Some(r)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_reply_keeps_channel_id_and_client_time() {
        let sh = Shared::default();
        let mut req = vec![ECHO_REQ, 3, 0, 0];
        req.extend_from_slice(&7u32.to_le_bytes());
        req.extend_from_slice(&123.5f64.to_le_bytes());
        let r = handle(&req, &sh, || serde_json::Value::Null).unwrap();
        assert_eq!(r.len(), 24);
        assert_eq!(r[0], ECHO_REP);
        assert_eq!(r[1], 3);
        assert_eq!(u32_at(&r, 4), 7);
        assert_eq!(f64::from_le_bytes(r[8..16].try_into().unwrap()), 123.5);
    }

    #[test]
    fn acks_are_cumulative_and_never_go_back() {
        let sh = Shared::default();
        let ack = |seq: u32| {
            let mut m = vec![ACK, 0, 0, 0];
            m.extend_from_slice(&seq.to_le_bytes());
            m
        };
        handle(&ack(5), &sh, || serde_json::Value::Null);
        handle(&ack(2), &sh, || serde_json::Value::Null);
        assert_eq!(sh.acked(), 6);
    }

    #[test]
    fn video_message_length_prefix_covers_header_and_payload() {
        let m = video_message(9, true, 1.0, &[1, 2, 3], true);
        assert_eq!(u32_at(&m, 0) as usize, VIDEO_HEADER + 3);
        assert_eq!(m[4], VIDEO);
        assert_eq!(m[5], 1);
        assert_eq!(u32_at(&m, 8), 9);
        assert_eq!(m.len(), 4 + VIDEO_HEADER + 3);
    }
}
