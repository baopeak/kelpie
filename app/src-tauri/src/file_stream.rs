//! The `kelpie-file` byte stream: the main web view points a `<video>`, `<audio>`, `<iframe>` or `<img>` at a URL of
//! the scheme and the app answers with the file's bytes, ranges included, so big media never goes through base64 IPC.
//! Tokens isolate everything else: the scheme is registered on every webview of the app, so the handler answers only
//! the main webview's label, and each token is bound to the label that minted it. The path policy is the same lexical
//! guard `read_file` uses; symlink confinement is not claimed. Bytes are finite buffers (Tauri responders take a whole
//! body): a range is at most 8 MiB, and a body without a Range only whole images and PDFs under their caps.
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::fs_ops::{err, guard, CmdResult};

const MAX_RANGE: u64 = 8 * 1024 * 1024;
const MAX_IMAGE: u64 = 40 * 1024 * 1024;
const MAX_PDF: u64 = 256 * 1024 * 1024;
const IDLE_TTL: Duration = Duration::from_secs(12 * 3600);

struct Entry {
    abs: PathBuf,
    size: u64,
    mtime: SystemTime,
    label: String,
    touched: u64,
}

pub struct StreamTable {
    entries: Mutex<HashMap<String, Entry>>,
}

/// The one table of the app: the protocol closure is built before the state it would otherwise be managed in.
pub static TABLE: std::sync::LazyLock<StreamTable> = std::sync::LazyLock::new(|| StreamTable { entries: Mutex::new(HashMap::new()) });

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The content types the stream ever answers with, keyed by the file's extension (lowercase, no dot). Anything else is
/// application/octet-stream; svg/html/xml are never served, whatever the extension says.
pub fn mime_for(path: &std::path::Path) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        _ => "application/octet-stream",
    }
}

fn is_image(mime: &str) -> bool {
    mime.starts_with("image/")
}

/// `bytes=a-b`, `bytes=a-`, `bytes=-n` — the first range only, as start and inclusive end. `-n` means the last n bytes.
fn parse_range(header: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.strip_prefix("bytes=") else { return Ok(None) };
    let Some(first) = spec.split(',').next() else { return Ok(None) };
    let Some((a, b)) = first.trim().split_once('-') else { return Err(()) };
    if a.is_empty() {
        let n: u64 = b.trim().parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        let start = size.saturating_sub(n);
        return Ok(Some((start, size.saturating_sub(1))));
    }
    let start: u64 = a.trim().parse().map_err(|_| ())?;
    let end = if b.trim().is_empty() { size.saturating_sub(1) } else { b.trim().parse::<u64>().map_err(|_| ())? };
    // A range that ends before it starts is unsatisfiable (and would underflow the length).
    if !b.trim().is_empty() && end < start {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// The bytes of `abs` at `[start, end]` inclusive, capped at MAX_RANGE, read off the async runtime.
async fn read_range(abs: PathBuf, start: u64, end: u64) -> Result<Vec<u8>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut f = std::fs::File::open(&abs).map_err(err)?;
        f.seek(SeekFrom::Start(start)).map_err(err)?;
        let len = (end - start + 1).min(MAX_RANGE);
        let mut buf = vec![0u8; len as usize];
        let mut read = 0usize;
        while (read as u64) < len {
                let n = f.read(&mut buf[read..]).map_err(err)?;
                if n == 0 {
                    break;
                }
                read += n;
            }
            buf.truncate(read);
            Ok(buf)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn base_headers(mime: &str) -> Vec<(String, String)> {
    let mut h = vec![
        ("Accept-Ranges".into(), "bytes".into()),
        ("X-Content-Type-Options".into(), "nosniff".into()),
        ("Cache-Control".into(), "no-store".into()),
        ("Access-Control-Allow-Origin".into(), app_origin().into()),
        ("Access-Control-Expose-Headers".into(), "Content-Range, Content-Length".into()),
        ("Content-Type".into(), mime.into()),
    ];
    if mime != "application/pdf" {
        h.push(("Content-Security-Policy".into(), "default-src 'none'".into()));
    }
    h
}

/// The origin the webview's fetches come from: the dev server in dev, the scheme host in production.
fn app_origin() -> &'static str {
    if cfg!(dev) {
        "http://localhost:1427"
    } else if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    }
}

fn respond(status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> tauri::http::Response<Vec<u8>> {
    let mut r = tauri::http::Response::builder().status(status);
    for (k, v) in headers {
        r = r.header(k, v);
    }
    r.body(body).unwrap()
}

fn denied(text: &str) -> tauri::http::Response<Vec<u8>> {
    respond(403, vec![], text.as_bytes().to_vec())
}

/// The asynchronous protocol: only the main webview, only a token it minted itself, only bytes the guard let it name.
pub async fn handle(label: &str, request: tauri::http::Request<Vec<u8>>) -> tauri::http::Response<Vec<u8>> {
    if label != "main" {
        return denied("the stream is the main window's");
    }
    let token = request.uri().path().trim_start_matches('/');
    let entry = {
        let entries = TABLE.entries.lock().unwrap();
        match entries.get(token) {
            Some(e) if e.label == label => Some((e.abs.clone(), e.size, e.mtime)),
            _ => None,
        }
    };
    let Some((abs, size, mtime)) = entry else { return denied("no such stream") };
    {
        let mut entries = TABLE.entries.lock().unwrap();
        if let Some(e) = entries.get_mut(token) {
            e.touched = now_secs();
        }
    }
    let mime = mime_for(&abs);
    let headers = base_headers(mime);
    let head = request.method() == tauri::http::Method::HEAD;
    let range_header = request.headers().get("range").and_then(|v| v.to_str().ok()).map(str::to_string);
    // A file that changed since the token was minted is not the stream the viewer opened.
    let changed = std::fs::metadata(&abs).and_then(|m| m.modified()).ok().is_some_and(|m| m != mtime);
    if changed {
        return respond(409, headers, b"the file changed".to_vec());
    }
    if let Some(range) = range_header {
        return match parse_range(&range, size) {
            Ok(Some((start, end))) if start < size => {
                // At most MAX_RANGE in one answer: the end the body really runs to.
                let end = end.min(size - 1).min(start + MAX_RANGE - 1);
                let body = if head { Vec::new() } else { match read_range(abs, start, end).await { Ok(b) => b, Err(e) => return respond(500, headers, e.into_bytes()) } };
                let mut h = headers;
                let len = if head { (end - start + 1) as usize } else { body.len() };
                h.push(("Content-Range".into(), format!("bytes {}-{}/{}", start, start + len as u64 - 1, size)));
                h.push(("Content-Length".into(), len.to_string()));
                respond(206, h, body)
            }
            _ => {
                let mut h = headers;
                h.push(("Content-Range".into(), format!("bytes */{size}")));
                respond(416, h, Vec::new())
            }
        };
    }
    let cap = if mime == "application/pdf" {
        MAX_PDF
    } else if is_image(mime) {
        MAX_IMAGE
    } else {
        0
    };
    if size > cap {
        return respond(413, headers, b"the file is too big to serve whole; ask for a range".to_vec());
    }
    let body = if head {
        Vec::new()
    } else {
        match tauri::async_runtime::spawn_blocking(move || std::fs::read(&abs).map_err(err)).await {
            Ok(Ok(b)) => b,
            Ok(Err(e)) => return respond(500, headers, e.into_bytes()),
            Err(e) => return respond(500, headers, e.to_string().into_bytes()),
        }
    };
    let mut h = headers;
    h.push(("Content-Length".into(), size.to_string()));
    respond(200, h, body)
}

#[derive(Serialize)]
pub struct Opened {
    token: String,
    size: u64,
    mime: String,
}

/// Mints a stream token for a project-relative file, bound to the calling webview's label.
#[tauri::command]
pub fn file_stream_open(webview: tauri::WebviewWindow, root: &str, rel: &str) -> CmdResult<Opened> {
    let abs = guard(root, rel)?;
    let meta = std::fs::metadata(&abs).map_err(err)?;
    if meta.is_dir() {
        return Err("a folder is not a stream".into());
    }
    let size = meta.len();
    let mtime = meta.modified().map_err(err)?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    {
        let mut entries = TABLE.entries.lock().unwrap();
        // Housekeeping while the table is in hand: anything idle for 12 h goes.
        let now = now_secs();
        entries.retain(|_, e| now.saturating_sub(e.touched) < IDLE_TTL.as_secs());
        entries.insert(token.clone(), Entry { abs: abs.clone(), size, mtime, label: webview.label().to_string(), touched: now });
    }
    Ok(Opened { token, size, mime: mime_for(&abs).to_string() })
}

/// Drops the token (the viewer closing or switching files); unknown tokens are fine.
#[tauri::command]
pub fn file_stream_close(token: &str) -> CmdResult<()> {
    TABLE.entries.lock().unwrap().remove(token);
    Ok(())
}

/// "Open with default app" for a project-relative media file, with the same path guard as everything else here.
#[tauri::command]
pub fn file_open_default(root: &str, rel: &str) -> CmdResult<()> {
    let abs = guard(root, rel)?;
    // Only what the player shows: never a program, a script or a document that runs macros.
    if !mime_for(&abs).starts_with("video/") && !mime_for(&abs).starts_with("audio/") {
        return Err("only a video or audio file opens in its default app from here".into());
    }
    tauri_plugin_opener::open_path(abs, None::<&str>).map_err(|e| format!("could not open the file: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_parse_the_three_spellings_and_the_first_of_several() {
        assert_eq!(parse_range("bytes=0-", 100), Ok(Some((0, 99))));
        assert_eq!(parse_range("bytes=10-19", 100), Ok(Some((10, 19))));
        assert_eq!(parse_range("bytes=-20", 100), Ok(Some((80, 99))));
        assert_eq!(parse_range("bytes=10-19,30-39", 100), Ok(Some((10, 19))), "the first of several");
        assert_eq!(parse_range("bytes=200-", 100), Ok(Some((200, 99))), "past the end is for the answer to refuse");
        assert_eq!(parse_range("other", 100), Ok(None));
        assert_eq!(parse_range("bytes=-0", 100), Err(()));
        assert_eq!(parse_range("bytes=50-10", 100), Err(()), "an end before the start");
        assert_eq!(parse_range("bytes=x-y", 100), Err(()));
    }

    #[test]
    fn the_mime_allowlist_never_serves_markup() {
        assert_eq!(mime_for(std::path::Path::new("a.mp4")), "video/mp4");
        assert_eq!(mime_for(std::path::Path::new("a.mkv")), "video/x-matroska");
        assert_eq!(mime_for(std::path::Path::new("a.flac")), "audio/flac");
        assert_eq!(mime_for(std::path::Path::new("a.pdf")), "application/pdf");
        for markup in ["a.svg", "a.html", "a.xml", "a.exe", "a"] {
            assert_eq!(mime_for(std::path::Path::new(markup)), "application/octet-stream", "{markup}");
        }
    }

    #[test]
    fn the_headers_carry_the_policy() {
        let h = base_headers("video/mp4");
        let get = |k: &str| h.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("Accept-Ranges"), Some("bytes"));
        assert_eq!(get("X-Content-Type-Options"), Some("nosniff"));
        assert_eq!(get("Cache-Control"), Some("no-store"));
        assert_eq!(get("Content-Security-Policy"), Some("default-src 'none'"));
        assert!(get("Access-Control-Allow-Origin").is_some());
        assert_eq!(get("Access-Control-Expose-Headers"), Some("Content-Range, Content-Length"));
        assert!(!base_headers("application/pdf").iter().any(|(k, _)| k == "Content-Security-Policy"), "pdf keeps its viewer");
    }

    #[test]
    fn the_token_guard_is_the_readers_guard() {
        let dir = std::env::temp_dir().join(format!("kelpie-stream-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.mp4"), b"0123456789").unwrap();
        let root = dir.to_string_lossy().into_owned();
        assert!(guard(&root, "a.mp4").is_ok());
        assert!(guard(&root, "../a.mp4").is_err(), "no escape");
        assert!(guard(&root, if cfg!(windows) { "C:/Windows/win.ini" } else { "/etc/passwd" }).is_err(), "no absolute");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_token_expires_after_twelve_hours_idle() {
        assert_eq!(IDLE_TTL, Duration::from_secs(12 * 3600));
    }

    /// A file of `len` bytes in a temp dir with a token in the table; the token and the path it serves.
    fn minted(len: usize, name: &str, label: &str) -> (String, PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("kelpie-stream-handle-{}-{}", std::process::id(), name));
        std::fs::create_dir_all(&dir).unwrap();
        let abs = dir.join(name);
        std::fs::write(&abs, vec![7u8; len]).unwrap();
        let mtime = std::fs::metadata(&abs).unwrap().modified().unwrap();
        let token = format!("test-{}-{}", std::process::id(), name.replace('.', "-"));
        TABLE.entries.lock().unwrap().insert(
            token.clone(),
            Entry { abs: abs.clone(), size: len as u64, mtime, label: label.into(), touched: now_secs() },
        );
        (token, abs, dir)
    }

    fn get(token: &str, range: Option<&str>) -> tauri::http::Request<Vec<u8>> {
        let mut b = tauri::http::Request::builder().method("GET").uri(format!("http://kelpie-file.localhost/{token}"));
        if let Some(r) = range {
            b = b.header("range", r);
        }
        b.body(Vec::new()).unwrap()
    }

    fn head(token: &str, range: &str) -> tauri::http::Request<Vec<u8>> {
        tauri::http::Request::builder().method("HEAD").uri(format!("http://kelpie-file.localhost/{token}")).header("range", range).body(Vec::new()).unwrap()
    }

    #[tokio::test]
    async fn a_range_answers_206_capped_and_the_end_refuses() {
        let (token, _abs, dir) = minted(100, "vid-range.mp4", "main");
        let r = handle("main", get(&token, Some("bytes=10-19"))).await;
        assert_eq!(r.status(), 206);
        assert_eq!(r.headers().get("content-range").unwrap(), "bytes 10-19/100");
        assert_eq!(r.body().len(), 10);
        let r = handle("main", get(&token, Some("bytes=500-"))).await;
        assert_eq!(r.status(), 416, "past the end");
        assert_eq!(r.headers().get("content-range").unwrap(), "bytes */100");
        let r = handle("main", get(&token, Some("bytes=0-"))).await;
        assert_eq!(r.status(), 206);
        assert_eq!(r.body().len(), 100, "smaller than the cap: the whole rest");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn without_a_range_only_capped_types_serve_whole() {
        let (token, _abs, dir) = minted(100, "vid-cap.mp4", "main");
        let r = handle("main", get(&token, None)).await;
        assert_eq!(r.status(), 413, "video never serves whole");
        let _ = std::fs::remove_dir_all(&dir);

        let (token, _abs, dir) = minted(100, "doc.pdf", "main");
        let r = handle("main", get(&token, None)).await;
        assert_eq!(r.status(), 200, "a small pdf serves whole");
        assert_eq!(r.body().len(), 100);
        assert_eq!(r.headers().get("content-length").unwrap(), "100");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn head_carries_the_length_without_the_body() {
        let (token, _abs, dir) = minted(100, "vid-head.mp4", "main");
        let r = handle("main", head(&token, "bytes=0-9")).await;
        assert_eq!(r.status(), 206);
        assert_eq!(r.headers().get("content-length").unwrap(), "10");
        assert!(r.body().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn only_the_main_webview_and_its_own_tokens_answer() {
        let (token, _abs, dir) = minted(100, "vid-label.mp4", "main");
        let r = handle("browser-1", get(&token, Some("bytes=0-3"))).await;
        assert_eq!(r.status(), 403, "another webview is refused outright");
        let r = handle("main", get("no-such-token", Some("bytes=0-3"))).await;
        assert_eq!(r.status(), 403, "an unknown token is refused");
        let (_, _, dir2) = (String::new(), PathBuf::new(), std::env::temp_dir().join("never"));
        let _ = dir2;
        // A token minted for a different label does not answer in main either.
        let (foreign, _a, dir3) = minted(100, "foreign.mp4", "browser-1");
        let r = handle("main", get(&foreign, Some("bytes=0-3"))).await;
        assert_eq!(r.status(), 403, "a token is its minting webview's");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir3);
    }

    #[tokio::test]
    async fn a_changed_file_conflicts() {
        let (token, abs, dir) = minted(100, "vid-change.mp4", "main");
        std::fs::write(&abs, vec![9u8; 100]).unwrap();
        // The mtime resolution of the filesystem can be coarse: write until it moves.
        for _ in 0..50 {
            std::fs::write(&abs, vec![9u8; 100]).unwrap();
            let now = std::fs::metadata(&abs).unwrap().modified().unwrap();
            let minted_at = TABLE.entries.lock().unwrap().get(&token).unwrap().mtime;
            if now != minted_at {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let r = handle("main", get(&token, Some("bytes=0-3"))).await;
        assert_eq!(r.status(), 409, "the file changed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
