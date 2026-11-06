//! A recorded H.264 Annex B clip split into access units at its access unit delimiters.

use anyhow::{bail, Context, Result};
use std::path::Path;

pub struct Frame {
    pub data: Vec<u8>,
    pub key: bool,
}

pub struct Clip {
    pub fps: u32,
    pub frames: Vec<Frame>,
    /// WebCodecs codec string, `avc1.PPCCLL`, from the first SPS.
    pub codec: String,
}

/// Byte offsets of every start code (where the `00 00 01` or `00 00 00 01` prefix begins)
/// and of the NAL header that follows it.
fn start_codes(buf: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 <= buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1 {
            let prefix = if i > 0 && buf[i - 1] == 0 { i - 1 } else { i };
            out.push((prefix, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

impl Clip {
    pub fn load(path: &Path, fps: u32) -> Result<Self> {
        let buf = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        let nals = start_codes(&buf);
        let mut frames = Vec::new();
        let mut codec = None;
        let mut au_start: Option<usize> = None;
        let mut key = false;
        for &(prefix, nal) in &nals {
            let Some(&header) = buf.get(nal) else { continue };
            match header & 0x1f {
                9 => {
                    if let Some(s) = au_start {
                        frames.push(Frame { data: buf[s..prefix].to_vec(), key });
                    }
                    au_start = Some(prefix);
                    key = false;
                }
                5 => key = true,
                7 if codec.is_none() && nal + 4 <= buf.len() => {
                    codec = Some(format!(
                        "avc1.{:02x}{:02x}{:02x}",
                        buf[nal + 1],
                        buf[nal + 2],
                        buf[nal + 3]
                    ));
                }
                _ => {}
            }
        }
        if let Some(s) = au_start {
            frames.push(Frame { data: buf[s..].to_vec(), key });
        }
        if frames.is_empty() {
            bail!("{}: no access unit delimiters; encode with x264 aud=1", path.display());
        }
        if !frames[0].key {
            bail!("{}: first access unit is not an IDR", path.display());
        }
        let codec = codec.context("no SPS in the clip")?;
        Ok(Clip { fps, frames, codec })
    }

    pub fn info(&self) -> serde_json::Value {
        let total: usize = self.frames.iter().map(|f| f.data.len()).sum();
        let idr_max = self.frames.iter().filter(|f| f.key).map(|f| f.data.len()).max().unwrap_or(0);
        let deltas: Vec<usize> = self.frames.iter().filter(|f| !f.key).map(|f| f.data.len()).collect();
        let delta_mean = if deltas.is_empty() { 0 } else { deltas.iter().sum::<usize>() / deltas.len() };
        let delta_max = deltas.iter().copied().max().unwrap_or(0);
        let kbps = total as f64 * 8.0 * self.fps as f64 / self.frames.len() as f64 / 1000.0;
        serde_json::json!({
            "fps": self.fps,
            "codec": self.codec,
            "frames": self.frames.len(),
            "keyframes": self.frames.iter().filter(|f| f.key).count(),
            "bytes": total,
            "kbps": kbps.round(),
            "idr_bytes_max": idr_max,
            "delta_bytes_mean": delta_mean,
            "delta_bytes_max": delta_max,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_access_units_at_delimiters_and_marks_idr() {
        // AUD, SPS, PPS, IDR | AUD, non-IDR slice
        let mut b = Vec::new();
        b.extend_from_slice(&[0, 0, 0, 1, 0x09, 0xf0]);
        b.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0xac]);
        b.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xee]);
        b.extend_from_slice(&[0, 0, 1, 0x65, 0x88, 0x84]);
        b.extend_from_slice(&[0, 0, 0, 1, 0x09, 0xf0]);
        b.extend_from_slice(&[0, 0, 1, 0x41, 0x9a]);
        let dir = std::env::temp_dir().join("transport-latency-spike-clip-test.h264");
        std::fs::write(&dir, &b).unwrap();
        let clip = Clip::load(&dir, 30).unwrap();
        let _ = std::fs::remove_file(&dir);
        assert_eq!(clip.frames.len(), 2);
        assert!(clip.frames[0].key);
        assert!(!clip.frames[1].key);
        assert_eq!(clip.codec, "avc1.640028");
        assert_eq!(clip.frames[1].data, vec![0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x41, 0x9a]);
    }
}
