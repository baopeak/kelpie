//! A picture from a phone for an agent to look at (`photo`, API 65): a screenshot of a bug, a drawing, an error on another screen. It needs
//! `write`, as typing does. The phone sends `photo {id, op: "chunk", pid, seq, data, last}`: a JPEG or PNG it has made itself (scaled down, with no
//! place or camera in it) in base64 pieces of at most `MAX_CHUNK`, each answered before the next. This computer keeps it as a file of its own under
//! `phone-photos` in its data folder and answers `{text: <path>}`; the phone puts the path in the person's message, which agents open as they do any
//! picture's path. With a `name` in its first piece (API 66) it is any file, kept as it is under that name behind an id of ours: a log, a PDF, a
//! design. Nothing is typed by the daemon. A session on another machine has no use for the path, and is refused.
//!
//! What the phone sends is only ever written, under a name made here: never opened, never shown. Pictures older than `KEEP` go at the next one.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use serde_json::{json, Value};

use super::{refuse, take_device_token, Conn, Permission, Refusal, Verb};

const DIR: &str = "phone-photos";
/// One piece, decoded.
const MAX_CHUNK: usize = 256 * 1024;
/// A picture, whole: the phone scales it to well under this.
const MAX_PHOTO: usize = 6 * 1024 * 1024;
/// Any other file, whole.
const MAX_FILE: usize = 25 * 1024 * 1024;
const KEEP: Duration = Duration::from_secs(14 * 24 * 3600);
/// Pictures one device may send: this many at once, then one every five seconds.
const BURST: f64 = 6.0;
const RATE: f64 = 0.2;

/// A picture coming in on a connection (one at a time; a new one replaces an unfinished one).
pub(super) struct Upload {
    pid: String,
    next: u64,
    bytes: Vec<u8>,
    /// What the file is kept as; a picture's comes from its bytes.
    name: Option<String>,
}

/// The extension of a picture an agent can open, by what the bytes are.
fn extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else {
        None
    }
}

/// A file's own name as it may stand in any folder: letters, digits, `.`, `-` and `_`, no longer than 80, its extension kept.
fn plain_name(name: &str) -> String {
    let clean: Vec<char> = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '-' }).collect();
    let clean: String = clean[clean.len().saturating_sub(80)..].iter().collect();
    let clean = clean.trim_matches(['.', '-']);
    if clean.is_empty() { "file".into() } else { clean.into() }
}

/// Whether a file in `DIR` is one this module named: `photo-<uuid>.jpg` or `.png`, or `file-<uuid>-<name>`.
fn ours(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("file-") {
        return rest.get(..36).is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()) && rest[36..].starts_with('-');
    }
    let stem = name.strip_prefix("photo-").and_then(|n| n.strip_suffix(".jpg").or_else(|| n.strip_suffix(".png")));
    stem.is_some_and(|s| uuid::Uuid::parse_str(s).is_ok())
}

/// A file this module kept, by the path it answered with, and the name it was sent under.
pub(super) fn sent(data_dir: &Path, path: &str) -> Option<(PathBuf, String)> {
    let path = PathBuf::from(path);
    let name = path.file_name()?.to_str()?.to_string();
    if path.parent()? != data_dir.join(DIR) || !ours(&name) {
        return None;
    }
    // `file-<uuid>-<name>`; a picture has no name of its own.
    let own = name.strip_prefix("file-").and_then(|n| n.get(37..)).unwrap_or(&name).to_string();
    Some((path, own))
}

/// Keeps the picture and says where. Old ones go first.
fn keep(data_dir: &Path, bytes: &[u8], named: impl FnOnce(uuid::Uuid) -> String, now: SystemTime) -> std::io::Result<String> {
    let dir = data_dir.join(DIR);
    std::fs::create_dir_all(&dir)?;
    for old in std::fs::read_dir(&dir)?.flatten() {
        let stale = old.metadata().ok().filter(std::fs::Metadata::is_file).and_then(|m| m.modified().ok()).and_then(|at| now.duration_since(at).ok()).is_some_and(|age| age > KEEP);
        if stale && old.file_name().to_str().is_some_and(ours) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    let path = dir.join(named(uuid::Uuid::new_v4()));
    std::fs::write(&path, bytes)?;
    Ok(path.to_string_lossy().into_owned())
}

impl Conn {
    pub(super) async fn photo(&mut self, granted: Permission, req: &Value) -> Result<Option<Value>, Refusal> {
        self.verb_allowed(Verb::Photo, granted, req)?;
        let remote = match self.terminal(req) {
            Ok((_, s)) => s.spec.lock().remote.is_some(),
            Err(_) => self.chat(req)?.1.spec.lock().remote.is_some(),
        };
        if remote {
            return Err(refuse("remote", "This session runs on another machine, which cannot open a picture kept on this computer."));
        }
        let pid = req["pid"].as_str().filter(|v| !v.is_empty() && v.len() <= 40).ok_or_else(|| refuse("bad_request", "missing pid"))?;
        let seq = req["seq"].as_u64().ok_or_else(|| refuse("bad_request", "missing seq"))?;
        let data = req["data"].as_str().filter(|d| d.len() <= MAX_CHUNK / 3 * 4 + 4).ok_or_else(|| refuse("bad_request", "missing or too long data"))?;
        let piece = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| refuse("bad_request", "data is not base64"))?;
        if seq == 0 {
            self.photo = None;
            let name = req["name"].as_str().filter(|n| n.len() <= 1024).map(plain_name);
            if name.is_none() && extension(&piece).is_none() {
                return Err(refuse("not_a_picture", "That is not a JPEG or PNG picture."));
            }
            if !take_device_token(&self.daemon.mobile.photo_rate, &self.device, RATE, BURST) {
                return Err(refuse("rate_limited", "Sending pictures too fast: wait a moment, then try again."));
            }
            self.photo = Some(Upload { pid: pid.to_string(), next: 0, bytes: Vec::new(), name });
        }
        let up = self.photo.as_mut().filter(|u| u.pid == pid && u.next == seq).ok_or_else(|| refuse("bad_request", "that piece of the picture is out of order: send it again"))?;
        if up.bytes.len() + piece.len() > if up.name.is_some() { MAX_FILE } else { MAX_PHOTO } {
            self.photo = None;
            return Err(refuse("too_long", "That is too large to send."));
        }
        up.bytes.extend_from_slice(&piece);
        up.next += 1;
        if req["last"].as_bool() != Some(true) {
            return Ok(None);
        }
        let Some(Upload { bytes, name, .. }) = self.photo.take() else { return Ok(None) };
        let ext = extension(&bytes);
        if name.is_none() && ext.is_none() {
            return Err(refuse("not_a_picture", "That is not a JPEG or PNG picture."));
        }
        let named = move |id: uuid::Uuid| match name {
            Some(name) => format!("file-{id}-{name}"),
            None => format!("photo-{id}.{}", ext.unwrap_or("jpg")),
        };
        self.daemon.mobile.audit(&self.device, "photo", &format!("{}: {} KB", req["id"].as_str().unwrap_or_default(), bytes.len() / 1024));
        let dir = self.daemon.data_dir.clone();
        let path = tokio::task::spawn_blocking(move || keep(&dir, &bytes, named, SystemTime::now()))
            .await
            .map_err(|_| refuse("not_kept", "That did not finish."))?
            .map_err(|e| refuse("not_kept", format!("It could not be kept on the computer: {e}")))?;
        Ok(Some(json!({"type": "ack", "text": path})))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn as_photo(id: uuid::Uuid) -> String {
        format!("photo-{id}.jpg")
    }

    #[test]
    fn a_file_s_name_leads_nowhere_and_keeps_its_extension() {
        assert_eq!(plain_name("../../a b/crash log.txt"), "a-b-crash-log.txt");
        assert_eq!(plain_name("..\\x:y?.pdf"), "x-y-.pdf");
        assert_eq!(plain_name("..."), "file");
        assert!(plain_name(&format!("{}.pdf", "é".repeat(300))).ends_with("é.pdf"));
        assert!(ours(&format!("file-{}-a.txt", uuid::Uuid::new_v4())));
        assert!(!ours("file-mine.txt") && !ours("file-"));
    }

    #[test]
    fn a_picture_is_kept_under_a_name_of_ours_and_old_ones_go_but_nothing_else() {
        let d = std::env::temp_dir().join(format!("kelpie-photo-{}", uuid::Uuid::new_v4()));
        let jpg = [0xff, 0xd8, 0xff, 0xe0, 1, 2];
        let first = keep(&d, &jpg, as_photo, SystemTime::now()).unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), jpg);
        let mine = d.join(DIR).join("photo-holiday.jpg");
        std::fs::write(&mine, "x").unwrap();
        let later = SystemTime::now() + KEEP + Duration::from_secs(60);
        let second = keep(&d, &jpg, as_photo, later).unwrap();
        assert!(!Path::new(&first).exists() && Path::new(&second).exists() && mine.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn only_pictures_are_taken() {
        assert_eq!(extension(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        for other in [&b"MZ\x90"[..], b"<svg", b"GIF89a", b""] {
            assert_eq!(extension(other), None);
        }
    }
}
