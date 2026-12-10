//! A phone's speech, turned into text by this computer (`voice`, API 62; the engine is `speech`). It needs `write`: the text goes into a box
//! the person types in. The phone sends `voice {op}`:
//!
//! - `info`: whether there is a model to use now, answered `{ready: true, model}` or refused `no_model` / `no_speech_engine`, so the phone can
//!   say so while the person is still speaking.
//! - `chunk {vid, seq, pcm, last}`: the recording as 16 kHz mono 16-bit PCM in base64, in pieces of at most `speech::MAX_CHUNK_BYTES`, `seq`
//!   counting from 0, each answered before the next is sent. A first piece starts a recording (one per connection; a new one replaces an
//!   unfinished one), costs one of the device's turns (`VOICE_BURST`, `VOICE_RATE`) and is refused when it has none; a recording longer than
//!   `speech::MAX_SECONDS` is dropped and refused `too_long`. The last piece's answer comes later on the connection's control queue, as the
//!   screen's slow verbs do: `{text, seconds}`, or why there is none.
//! - `cancel {vid}`: the recording is dropped.
//!
//! The audit log gets one line per recording turned into text, with its length and never what was said.

use base64::Engine as _;
use serde_json::{json, Value};

use super::{refuse, take_device_token, Conn, Permission, Refusal, Verb, SLOW_AFTER};
use crate::speech;

/// Recordings one device may have turned into text: this many at once, then one every ten seconds.
pub(super) const VOICE_BURST: f64 = 4.0;
pub(super) const VOICE_RATE: f64 = 0.1;

/// A recording coming in on a connection.
pub(super) struct Upload {
    vid: String,
    next: u64,
    pcm: Vec<u8>,
}

fn reply_of(tag: &Option<Value>, r: Result<Value, Refusal>) -> Value {
    match r {
        Ok(mut v) => {
            v["req"] = tag.clone().unwrap_or(Value::Null);
            v
        }
        Err(r) => json!({"type": "error", "req": tag, "code": r.code, "reason": r.reason, "message": r.message}),
    }
}

impl Conn {
    /// `voice {op}`: checked here, and what takes time (the helper) answered later. `None` is returned for that.
    pub(super) fn voice(&mut self, granted: Permission, req: &Value, tag: Option<Value>) -> Option<Value> {
        if let Err(r) = self.verb_allowed(Verb::Voice, granted, req) {
            return Some(reply_of(&tag, Err(r)));
        }
        match req["op"].as_str() {
            Some("info") => {
                let daemon = self.daemon.clone();
                self.voice_later(tag, async move {
                    let chosen = daemon.speech.chosen().await.map_err(|u| refuse(u.code, u.message))?;
                    Ok(json!({"type": "ack", "ready": true, "model": chosen.model}))
                })
            }
            Some("cancel") => {
                if self.voice.as_ref().is_some_and(|u| Some(u.vid.as_str()) == req["vid"].as_str()) {
                    self.voice = None;
                }
                Some(reply_of(&tag, Ok(json!({"type": "ack"}))))
            }
            Some("chunk") => match self.voice_chunk(req) {
                Ok(None) => Some(reply_of(&tag, Ok(json!({"type": "ack"})))),
                Ok(Some(pcm)) => {
                    let seconds = pcm.len() as f64 / f64::from(speech::RATE * 2);
                    // What was carried out, never what was said.
                    self.daemon.mobile.audit(&self.device, "voice", &format!("{seconds:.1} s of speech"));
                    let daemon = self.daemon.clone();
                    self.voice_later(tag, async move {
                        let text = daemon.speech.transcribe(&pcm).await.map_err(|u| refuse(u.code, u.message))?;
                        Ok(json!({"type": "ack", "text": text, "seconds": (seconds * 10.0).round() / 10.0}))
                    })
                }
                Err(r) => Some(reply_of(&tag, Err(r))),
            },
            _ => Some(reply_of(&tag, Err(refuse("bad_request", "voice needs op: info, chunk or cancel")))),
        }
    }

    /// One piece of a recording: `Some` with the whole recording once its last piece is in.
    fn voice_chunk(&mut self, req: &Value) -> Result<Option<Vec<u8>>, Refusal> {
        let vid = req["vid"].as_str().filter(|v| !v.is_empty() && v.len() <= 40 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).ok_or_else(|| refuse("bad_request", "missing or bad vid"))?;
        let seq = req["seq"].as_u64().ok_or_else(|| refuse("bad_request", "missing seq"))?;
        let b64 = req["pcm"].as_str().ok_or_else(|| refuse("bad_request", "missing pcm"))?;
        // Checked before decoding: base64 is four characters for three bytes.
        if b64.len() > speech::MAX_CHUNK_BYTES / 3 * 4 + 4 {
            self.voice = None;
            return Err(refuse("too_long", format!("One piece of a recording is at most {} KiB.", speech::MAX_CHUNK_BYTES / 1024)));
        }
        let pcm = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| refuse("bad_request", "pcm is not base64"))?;
        if pcm.len() > speech::MAX_CHUNK_BYTES {
            self.voice = None;
            return Err(refuse("too_long", format!("One piece of a recording is at most {} KiB.", speech::MAX_CHUNK_BYTES / 1024)));
        }
        if pcm.len() % 2 != 0 {
            return Err(refuse("bad_request", "pcm is 16-bit samples"));
        }
        if seq == 0 {
            if !take_device_token(&self.daemon.mobile.voice_rate, &self.device, VOICE_RATE, VOICE_BURST) {
                self.voice = None;
                return Err(refuse("rate_limited", "Speaking too often: wait a moment, then try again."));
            }
            self.voice = Some(Upload { vid: vid.to_string(), next: 0, pcm: Vec::new() });
        }
        let upload = self.voice.as_mut().filter(|u| u.vid == vid && u.next == seq).ok_or_else(|| refuse("bad_request", "that piece of the recording is out of order: record again"))?;
        if upload.pcm.len() + pcm.len() > speech::MAX_BYTES {
            self.voice = None;
            return Err(refuse("too_long", format!("A recording is at most {} seconds.", speech::MAX_SECONDS)));
        }
        upload.pcm.extend_from_slice(&pcm);
        upload.next += 1;
        if req["last"].as_bool() != Some(true) {
            return Ok(None);
        }
        let done = self.voice.take().map(|u| u.pcm).unwrap_or_default();
        if done.len() < speech::MIN_BYTES {
            return Err(refuse("empty", "Nothing was heard."));
        }
        Ok(Some(done))
    }

    /// Sends what `work` comes to on this connection's control queue, tagged as the request was; the connection goes on meanwhile.
    fn voice_later(&self, tag: Option<Value>, work: impl std::future::Future<Output = Result<Value, Refusal>> + Send + 'static) -> Option<Value> {
        let out = self.ctl.clone();
        tokio::spawn(async move {
            let reply = reply_of(&tag, work.await);
            // Waits for room: an answer is never dropped.
            let _ = tokio::time::timeout(SLOW_AFTER, out.send(reply.to_string())).await;
        });
        None
    }
}
