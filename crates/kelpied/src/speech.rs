//! Speech to text for phones (the `voice` verb, API 62): a phone records the person, decodes the recording itself to 16 kHz mono PCM and sends
//! it over its link; this computer turns it into text with the same local engine the window's dictation uses, the `kelpie-stt` helper
//! (crates/kelpie-stt), and the text goes back to the phone's box for the person to read before sending. Nothing leaves the computer: the
//! helper runs the model the person installed in Kelpie → Settings → Voice.
//!
//! The daemon runs its own helper (the window may be closed): found next to the daemon, or next to the app a runtime slot names, as the window
//! helper is (`window_agent::helper_candidates`). The model is the one chosen in Settings (the window's `settings.voice` in `app-state.json`,
//! read and never written), or the first one installed when that one is not. The audio is written to a WAV file in a private folder of the
//! data folder for the helper's `transcribe` command and removed as soon as it is read; it is never logged.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

/// The sample rate the phone sends (and the speech models take).
pub const RATE: u32 = 16_000;
/// The longest recording taken, in seconds.
pub const MAX_SECONDS: u32 = 120;
/// The most PCM bytes taken for one recording (16-bit mono at `RATE` for `MAX_SECONDS`).
pub const MAX_BYTES: usize = RATE as usize * 2 * MAX_SECONDS as usize;
/// The most PCM bytes in one message (base64 makes it a third more, well under the link's 1 MiB message).
pub const MAX_CHUNK_BYTES: usize = 384 * 1024;
/// Shorter than this (a quarter of a second) holds no word.
pub const MIN_BYTES: usize = RATE as usize / 2;
/// Transcriptions running or waiting for the helper at once, across phones: more are refused (`busy`).
pub const MAX_WAITING: usize = 2;
/// How long one transcription may take (loading a model and decoding two minutes on a slow machine).
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(300);
const SHORT: Duration = Duration::from_secs(20);
/// The helper exits after this long unused, freeing the model's memory.
const IDLE_EXIT: Duration = Duration::from_secs(600);

/// The helper's file name.
pub const HELPER_NAME: &str = if cfg!(windows) { "kelpie-stt.exe" } else { "kelpie-stt" };

/// Why speech cannot be turned into text here; `code` is what the phone is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    pub code: &'static str,
    pub message: String,
}

fn unavailable(code: &'static str, message: impl Into<String>) -> Unavailable {
    Unavailable { code, message: message.into() }
}

/// What turns speech into text: the helper, or a test's double.
#[async_trait::async_trait]
pub trait Engine: Send + Sync {
    /// The models the helper knows, each `{id, installed, …}` (`kelpie-stt models`).
    async fn models(&self, dir: &Path) -> Result<Vec<Value>>;
    /// The text in the WAV file at `wav`.
    async fn transcribe(&self, dir: &Path, model: &str, language: Option<&str>, wav: &Path) -> Result<String>;
}

/// The model a transcription uses and its language (None: the model's own, or Whisper's detection).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub model: String,
    pub language: Option<String>,
}

pub struct Speech {
    data_dir: PathBuf,
    engine: Mutex<Option<Arc<dyn Engine>>>,
    /// Set by a test: no helper is looked for.
    fixed: Mutex<bool>,
    waiting: AtomicUsize,
}

impl Speech {
    pub fn new(data_dir: &Path) -> Speech {
        Speech { data_dir: data_dir.to_path_buf(), engine: Mutex::new(None), fixed: Mutex::new(false), waiting: AtomicUsize::new(0) }
    }

    /// A test's engine (or none: as a computer without the helper).
    #[cfg(test)]
    pub fn set_engine_for_test(&self, engine: Option<Arc<dyn Engine>>) {
        *self.engine.lock() = engine;
        *self.fixed.lock() = true;
    }

    fn models_dir(&self) -> PathBuf {
        self.data_dir.join("speech-models")
    }

    fn engine(&self) -> Option<Arc<dyn Engine>> {
        let mut slot = self.engine.lock();
        if slot.is_none() && !*self.fixed.lock() {
            *slot = find_helper().map(|exe| Arc::new(Helper::new(exe)) as Arc<dyn Engine>);
        }
        slot.clone()
    }

    /// The model to use now, or why there is none.
    pub async fn chosen(&self) -> Result<Chosen, Unavailable> {
        let engine = self.engine().ok_or_else(|| unavailable("no_speech_engine", "This computer's Kelpie has no speech engine (kelpie-stt). Install Kelpie again to add it."))?;
        let models = engine.models(&self.models_dir()).await.map_err(|e| unavailable("speech_failed", format!("The speech engine did not answer: {e:#}")))?;
        let installed: Vec<&str> = models.iter().filter(|m| m["installed"].as_bool() == Some(true)).filter_map(|m| m["id"].as_str()).collect();
        choose(&installed, &read_voice_setting(&self.data_dir)).ok_or_else(|| unavailable("no_model", "No speech model is installed on the computer. Install one in Kelpie → Settings → Voice on the computer."))
    }

    /// The text spoken in `pcm` (16-bit little-endian mono at `RATE`), with the model chosen now.
    pub async fn transcribe(&self, pcm: &[u8]) -> Result<String, Unavailable> {
        if self.waiting.fetch_add(1, Ordering::SeqCst) >= MAX_WAITING {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
            return Err(unavailable("busy", "The computer is turning other speech into text: try again in a moment."));
        }
        let _done = Waiting(&self.waiting);
        let chosen = self.chosen().await?;
        let engine = self.engine().ok_or_else(|| unavailable("no_speech_engine", "This computer's Kelpie has no speech engine (kelpie-stt)."))?;
        let file = TempWav::write(&self.data_dir, pcm).map_err(|e| unavailable("speech_failed", format!("Could not keep the recording for the speech engine: {e:#}")))?;
        let dir = self.models_dir();
        match tokio::time::timeout(TRANSCRIBE_TIMEOUT, engine.transcribe(&dir, &chosen.model, chosen.language.as_deref(), &file.0)).await {
            Ok(Ok(text)) => Ok(text),
            Ok(Err(e)) => Err(unavailable("speech_failed", format!("The speech engine could not read it: {e:#}"))),
            Err(_) => Err(unavailable("speech_failed", "The speech engine took too long.")),
        }
    }
}

struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The window's voice setting (`settings.voice {model, language}` in `app-state.json`): read only, and a file that cannot be read is no choice.
pub fn read_voice_setting(data_dir: &Path) -> Chosen {
    let v: Value = std::fs::read(data_dir.join("app-state.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let voice = &v["settings"]["voice"];
    Chosen {
        model: voice["model"].as_str().unwrap_or_default().to_string(),
        language: voice["language"].as_str().filter(|l| !l.is_empty() && *l != "auto").map(str::to_string),
    }
}

/// The model chosen in Settings when it is installed (with its language), else the first installed one (with the model's own language).
pub fn choose(installed: &[&str], setting: &Chosen) -> Option<Chosen> {
    if installed.contains(&setting.model.as_str()) {
        return Some(setting.clone());
    }
    installed.first().map(|m| Chosen { model: m.to_string(), language: None })
}

/// A 16-bit mono PCM WAV file of `pcm` at `RATE`.
pub fn wav_bytes(pcm: &[u8]) -> Vec<u8> {
    let data = pcm.len() as u32;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// The recording, for as long as the helper reads it: removed when dropped.
struct TempWav(PathBuf);

impl TempWav {
    fn write(data_dir: &Path, pcm: &[u8]) -> Result<TempWav> {
        let dir = data_dir.join("voice-tmp");
        kelpie_proto::ensure_private_dir(&dir).with_context(|| format!("create {}", dir.display()))?;
        let path = dir.join(format!("{}.wav", uuid::Uuid::new_v4()));
        std::fs::write(&path, wav_bytes(pcm)).with_context(|| format!("write {}", path.display()))?;
        Ok(TempWav(path))
    }
}

impl Drop for TempWav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Where the helper may be, in the order looked at: `KELPIE_STT_PATH` in a debug build, next to the daemon, next to the app (a runtime slot's
/// `source.txt`), and a development build's `release` folder last.
pub fn helper_candidates(own_dir: Option<&Path>, source: Option<&str>, env_path: Option<&str>, debug: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if debug {
        out.extend(env_path.filter(|p| !p.is_empty()).map(PathBuf::from));
    }
    if let Some(dir) = own_dir {
        out.push(dir.join(HELPER_NAME));
    }
    if let Some(source) = source.map(str::trim).filter(|s| !s.is_empty()) {
        out.push(Path::new(source).join(HELPER_NAME));
    }
    if debug {
        out.extend(own_dir.and_then(Path::parent).map(|p| p.join("release").join(HELPER_NAME)));
    }
    out
}

fn find_helper() -> Option<PathBuf> {
    let own = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    let source = own.as_deref().and_then(|d| std::fs::read_to_string(d.join(crate::peer_identity::SLOT_SOURCE)).ok());
    let env_path = std::env::var("KELPIE_STT_PATH").ok();
    helper_candidates(own.as_deref(), source.as_deref(), env_path.as_deref(), cfg!(debug_assertions)).into_iter().find(|p| p.is_file())
}

type Pending = Arc<Mutex<std::collections::HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// The running helper: one process, started on first use, gone after `IDLE_EXIT` unused or when it stops (started again next time).
struct Running {
    stdin: tokio::sync::Mutex<tokio::process::ChildStdin>,
    pending: Pending,
    last_use: Mutex<Instant>,
}

struct Helper {
    exe: PathBuf,
    running: Arc<Mutex<Option<Arc<Running>>>>,
    next: AtomicU64,
}

impl Helper {
    fn new(exe: PathBuf) -> Helper {
        Helper { exe, running: Arc::default(), next: AtomicU64::new(1) }
    }

    fn running(&self) -> Result<Arc<Running>> {
        let mut slot = self.running.lock();
        if let Some(r) = slot.as_ref() {
            return Ok(r.clone());
        }
        let mut cmd = tokio::process::Command::new(&self.exe);
        cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        {
            use kelpie_proto::command::CREATE_NO_WINDOW;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().with_context(|| format!("start {}", self.exe.display()))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("the speech helper has no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("the speech helper has no stdout"))?;
        let running = Arc::new(Running { stdin: tokio::sync::Mutex::new(stdin), pending: Pending::default(), last_use: Mutex::new(Instant::now()) });
        let pending = running.pending.clone();
        let me = Arc::downgrade(&running);
        let slot_of = self.running.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut idle = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    line = lines.next_line() => {
                        let Ok(Some(line)) = line else { break };
                        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                        let Some(id) = msg["id"].as_u64() else { continue };
                        if let Some(tx) = pending.lock().remove(&id) {
                            let _ = tx.send(match msg.get("err") {
                                Some(e) => Err(e.as_str().unwrap_or("speech helper error").to_string()),
                                None => Ok(msg["ok"].clone()),
                            });
                        }
                    }
                    _ = idle.tick() => {
                        let Some(r) = me.upgrade() else { break };
                        if r.pending.lock().is_empty() && r.last_use.lock().elapsed() > IDLE_EXIT {
                            break;
                        }
                    }
                }
            }
            // Gone, idle or crashed: what waited fails now, and the next use starts a fresh one.
            {
                let mut slot = slot_of.lock();
                if slot.as_ref().is_some_and(|r| me.upgrade().is_some_and(|m| Arc::ptr_eq(r, &m))) {
                    *slot = None;
                }
            }
            for (_, tx) in pending.lock().drain() {
                let _ = tx.send(Err("the speech helper stopped".into()));
            }
            drop(child);
        });
        *slot = Some(running.clone());
        Ok(running)
    }

    async fn call(&self, cmd: &str, mut args: Value, dir: &Path, timeout: Duration) -> Result<Value> {
        let r = self.running()?;
        *r.last_use.lock() = Instant::now();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        args["id"] = json!(id);
        args["cmd"] = json!(cmd);
        args["dir"] = json!(dir);
        let (tx, rx) = oneshot::channel();
        r.pending.lock().insert(id, tx);
        let sent = {
            let mut stdin = r.stdin.lock().await;
            match stdin.write_all(format!("{args}\n").as_bytes()).await {
                Ok(()) => stdin.flush().await,
                Err(e) => Err(e),
            }
        };
        if let Err(e) = sent {
            r.pending.lock().remove(&id);
            // A helper that cannot be written to has stopped: the next call starts another.
            self.running.lock().take();
            bail!("the speech helper stopped: {e}");
        }
        let out = tokio::time::timeout(timeout, rx).await;
        *r.last_use.lock() = Instant::now();
        let answer = match out {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err("the speech helper stopped".to_string()),
            Err(_) => {
                r.pending.lock().remove(&id);
                Err(format!("the speech helper did not answer {cmd} in time"))
            }
        };
        if answer.as_ref().is_err_and(|e| e == "the speech helper stopped") {
            let mut slot = self.running.lock();
            if slot.as_ref().is_some_and(|x| Arc::ptr_eq(x, &r)) {
                *slot = None;
            }
        }
        answer.map_err(|e| anyhow!(e))
    }
}

#[async_trait::async_trait]
impl Engine for Helper {
    async fn models(&self, dir: &Path) -> Result<Vec<Value>> {
        let v = self.call("models", json!({}), dir, SHORT).await?;
        v.as_array().cloned().ok_or_else(|| anyhow!("the speech helper's model list is not a list"))
    }

    async fn transcribe(&self, dir: &Path, model: &str, language: Option<&str>, wav: &Path) -> Result<String> {
        let v = self.call("transcribe", json!({"model": model, "language": language, "path": wav}), dir, TRANSCRIBE_TIMEOUT).await?;
        Ok(v["text"].as_str().unwrap_or_default().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_header_says_16_khz_16_bit_mono() {
        let wav = wav_bytes(&[1, 0, 2, 0]);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 36 + 4);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1, "mono");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16, "bits");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 4);
        assert_eq!(&wav[44..], &[1, 0, 2, 0]);
    }

    #[test]
    fn the_model_chosen_in_settings_when_installed_else_the_first_installed() {
        let dir = std::env::temp_dir().join(format!("kelpie-speech-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(read_voice_setting(&dir), Chosen { model: String::new(), language: None }, "no file: no choice");
        std::fs::write(dir.join("app-state.json"), r#"{"settings": {"voice": {"model": "whisper-base", "language": "vi", "device": null}}}"#).unwrap();
        let setting = read_voice_setting(&dir);
        assert_eq!(setting, Chosen { model: "whisper-base".into(), language: Some("vi".into()) });
        assert_eq!(choose(&["whisper-tiny", "whisper-base"], &setting), Some(setting.clone()));
        assert_eq!(choose(&["vi-zipformer"], &setting), Some(Chosen { model: "vi-zipformer".into(), language: None }), "its language goes with it");
        assert_eq!(choose(&[], &setting), None);
        std::fs::write(dir.join("app-state.json"), r#"{"settings": {"voice": {"model": null, "language": "auto"}}}"#).unwrap();
        assert_eq!(read_voice_setting(&dir).language, None, "auto is the model's own");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_helper_is_looked_for_beside_the_daemon_and_the_app() {
        let own = Path::new("/k/daemon/a");
        let found = helper_candidates(Some(own), Some(" /opt/kelpie \n"), Some("/x/stt"), false);
        assert_eq!(found, [own.join(HELPER_NAME), Path::new("/opt/kelpie").join(HELPER_NAME)], "a release build takes no other path");
        let debug = helper_candidates(Some(Path::new("/repo/target/debug")), None, Some("/x/stt"), true);
        assert_eq!(debug, [PathBuf::from("/x/stt"), Path::new("/repo/target/debug").join(HELPER_NAME), Path::new("/repo/target").join("release").join(HELPER_NAME)]);
    }
}
