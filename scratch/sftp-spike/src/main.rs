//! Throwaway measurement tool for choosing Kelpie's SFTP engine. Never merged.
//!
//!     sftp-spike <a1|a2> <op> cfg=<ssh config> dest=<alias> [key=value ...]
//!
//! Every op spawns `ssh -F <cfg> ... -s <dest> sftp` exactly as the daemon would, and speaks SFTP over the
//! child's stdio: `a1` with russh-sftp, `a2` with openssh-sftp-client (`Sftp::new` on the same child, no
//! `openssh` feature). Results are one JSON object per line on stdout; `run_spike.py` drives the matrix.
//!
//! Ops:
//!   connect                          realpath "." (auth paths: key, password via askpass, ProxyJump, unknown key)
//!   upload    local= remote=         whole file, truncating
//!   download  remote= local=         whole file
//!   download-par remote= local= par= (a2 only) `par` handle clones reading disjoint 1 MiB chunks
//!   resume-up local= remote= split=  first `split` bytes, close, reopen without truncate, seek, write the rest
//!   resume-down remote= local= split= first `split` bytes, then seek on a new handle and append the rest
//!   ext       dir=                   server extensions; rename over an existing file (plain, posix-rename)
//!   list      remote=                names (and long names for a1) of a folder, with a lossy-name flag
//!   kill      remote= local= after= how=kill|drop   kill the ssh child mid-download, time the error
//!
//! Askpass: when ssh runs this binary as `SSH_ASKPASS`, `KELPIE_SPIKE_ASKPASS` names a file holding the test
//! password. Password prompts get it; any other prompt (an unknown host key) is declined, as Kelpie's
//! askpass does.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const BUF: usize = 1 << 20;

type Res<T> = Result<T, String>;

fn main() {
    // ssh started us as its askpass.
    if let Ok(file) = std::env::var("KELPIE_SPIKE_ASKPASS") {
        let prompt = std::env::args().nth(1).unwrap_or_default().to_lowercase();
        if !file.is_empty() && prompt.contains("password") {
            if let Ok(pw) = std::fs::read_to_string(&file) {
                println!("{}", pw.trim());
                std::process::exit(0);
            }
        }
        std::process::exit(1);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: sftp-spike <a1|a2> <op> cfg=<file> dest=<alias> [key=value ...]");
        std::process::exit(2);
    }
    let kv: BTreeMap<String, String> = args[2..].iter().filter_map(|a| a.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let engine = args[0].clone();
    let op = args[1].clone();
    let started = Instant::now();
    let out = rt.block_on(run(&engine, &op, &kv));
    let mut line = match out {
        Ok(v) => v,
        Err(e) => json!({"ok": false, "error": e}),
    };
    line["engine"] = json!(engine);
    line["op"] = json!(op);
    line["wall_s"] = json!(started.elapsed().as_secs_f64());
    if line.get("ok").is_none() {
        line["ok"] = json!(true);
    }
    println!("{line}");
    // Do not wait for blocking-pool threads (tokio fs) to wind down.
    rt.shutdown_timeout(Duration::from_secs(2));
}

fn get<'a>(kv: &'a BTreeMap<String, String>, k: &str) -> Res<&'a str> {
    kv.get(k).map(String::as_str).ok_or_else(|| format!("missing {k}="))
}

fn num(kv: &BTreeMap<String, String>, k: &str, default: u64) -> u64 {
    kv.get(k).and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// `System32\OpenSSH` first on Windows, as the app's `ssh_hosts::program` does.
fn program(name: &str) -> PathBuf {
    if cfg!(windows) {
        let p = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join("OpenSSH").join(format!("{name}.exe"));
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(name)
}

/// The child the daemon will run for one SFTP session.
struct Ssh {
    child: Child,
    stderr: Arc<Mutex<Vec<u8>>>,
    pid: u32,
    /// The write end of a stdin pipe made here (`pipe=<bytes>` or `npipe=<bytes>`), instead of the one `std` makes.
    stdin: Option<Writer>,
}

/// An overlapped named pipe for the child's stdin, as `sftp.exe` gives `ssh.exe`: the child gets an
/// overlapped client handle, this side writes through tokio's IOCP pipe server.
#[cfg(windows)]
fn named_pipe(size: u32) -> Res<(Stdio, tokio::net::windows::named_pipe::NamedPipeServer)> {
    use std::os::windows::fs::OpenOptionsExt;
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let name = format!(r"\\.\pipe\kelpie-sftp-spike-{}-{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let server = tokio::net::windows::named_pipe::ServerOptions::new()
        .access_inbound(false)
        .access_outbound(true)
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .in_buffer_size(size)
        .out_buffer_size(size)
        .create(&name)
        .map_err(|e| format!("named pipe: {e}"))?;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    let client = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OVERLAPPED).open(&name).map_err(|e| format!("pipe client: {e}"))?;
    Ok((Stdio::from(client), server))
}

/// A stdin pipe with a `size`-byte buffer (`std` makes small ones on Windows). The child gets the read end.
#[cfg(windows)]
fn big_pipe(size: u32) -> Res<(Stdio, tokio::fs::File)> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    let (mut r, mut w) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: out-pointers to two handles; no security attributes (not inheritable: std duplicates the child's end).
    if unsafe { windows_sys::Win32::System::Pipes::CreatePipe(&mut r, &mut w, std::ptr::null(), size) } == 0 {
        return Err(format!("CreatePipe: {}", io::Error::last_os_error()));
    }
    // SAFETY: both handles were just created and are owned here.
    let (r, w) = unsafe { (OwnedHandle::from_raw_handle(r as _), OwnedHandle::from_raw_handle(w as _)) };
    Ok((Stdio::from(r), tokio::fs::File::from_std(std::fs::File::from(w))))
}

async fn spawn_ssh(kv: &BTreeMap<String, String>) -> Res<Ssh> {
    let cfg = get(kv, "cfg")?;
    let dest = get(kv, "dest")?;
    let mut cmd = Command::new(program("ssh"));
    cmd.args(["-F", cfg])
        .args(["-o", "NumberOfPasswordPrompts=1", "-o", "ConnectTimeout=15", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3", "-o", "LogLevel=ERROR"])
        .args(["-s", dest, "sftp"])
        .env("SSH_ASKPASS", std::env::current_exe().map_err(|e| e.to_string())?)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("KELPIE_SPIKE_ASKPASS", std::env::var("SPIKE_PASSWORD_FILE").unwrap_or_default())
        .env("DISPLAY", ":0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut own_stdin = None;
    #[cfg(windows)]
    let mut pipe_server = None;
    match (num(kv, "pipe", 0), num(kv, "npipe", 0)) {
        #[cfg(windows)]
        (_, n) if n > 0 => {
            let (child_end, server) = named_pipe(n as u32)?;
            cmd.stdin(child_end);
            pipe_server = Some(server);
        }
        #[cfg(windows)]
        (n, _) if n > 0 => {
            let (child_end, ours) = big_pipe(n as u32)?;
            cmd.stdin(child_end);
            own_stdin = Some(Box::new(ours) as Writer);
        }
        _ => {
            cmd.stdin(Stdio::piped());
        }
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn ssh: {e}"))?;
    #[cfg(windows)]
    if let Some(server) = pipe_server {
        // The client end is already open, so this completes at once.
        server.connect().await.map_err(|e| format!("pipe connect: {e}"))?;
        own_stdin = Some(Box::new(server) as Writer);
    }
    let pid = child.id().unwrap_or(0);
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let mut err = child.stderr.take().unwrap();
    let keep = stderr.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok(n) = err.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let mut k = keep.lock().unwrap();
            let room = (16 * 1024usize).saturating_sub(k.len());
            k.extend_from_slice(&buf[..n.min(room)]);
        }
    });
    eprintln!("{}", json!({"event": "ssh", "pid": pid}));
    Ok(Ssh { child, stderr, pid, stdin: own_stdin })
}

type Writer = Box<dyn AsyncWrite + Send + Unpin>;

impl Ssh {
    fn stdio(&mut self) -> (Writer, ChildStdout) {
        let w: Writer = match self.stdin.take() {
            Some(w) => w,
            None => Box::new(self.child.stdin.take().unwrap()),
        };
        (w, self.child.stdout.take().unwrap())
    }
    fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).trim().to_string()
    }
}

/// The child's stdout and stdin as one stream (what russh-sftp wants).
struct Duplex {
    r: ChildStdout,
    w: Box<dyn AsyncWrite + Send + Unpin>,
}

impl Duplex {
    /// `bufw=<bytes>` puts a write buffer before the pipe (fewer, larger pipe writes).
    fn new(r: ChildStdout, w: Writer, kv: &BTreeMap<String, String>) -> Self {
        let cap = num(kv, "bufw", 0) as usize;
        let w: Writer = if cap > 0 { Box::new(tokio::io::BufWriter::with_capacity(cap, w)) } else { w };
        Self { r, w }
    }
}

impl AsyncRead for Duplex {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().r).poll_read(cx, buf)
    }
}

impl AsyncWrite for Duplex {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().w).poll_write(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().w).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().w).poll_shutdown(cx)
    }
}

fn rate(bytes: u64, secs: f64) -> Value {
    json!({"bytes": bytes, "secs": secs, "mbps": if secs > 0.0 { bytes as f64 / secs / 1e6 } else { 0.0 }})
}

fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(a), Value::Object(b)) = (a.as_object_mut(), b) {
        a.extend(b);
    }
    a
}

/// Copies `from` into `to` with 1 MiB reads, counting bytes; stops after `limit` bytes when given.
async fn pump<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(from: &mut R, to: &mut W, limit: Option<u64>) -> io::Result<u64> {
    let mut buf = vec![0u8; BUF];
    let mut total = 0u64;
    loop {
        let want = match limit {
            Some(l) if l - total < BUF as u64 => (l - total) as usize,
            _ => BUF,
        };
        if want == 0 {
            break;
        }
        let n = from.read(&mut buf[..want]).await?;
        if n == 0 {
            break;
        }
        to.write_all(&buf[..n]).await?;
        total += n as u64;
    }
    to.flush().await?;
    Ok(total)
}

async fn run(engine: &str, op: &str, kv: &BTreeMap<String, String>) -> Res<Value> {
    match engine {
        #[cfg(feature = "a1")]
        "a1" => a1::run(op, kv).await,
        #[cfg(feature = "a2")]
        "a2" => a2::run(op, kv).await,
        _ => Err(format!("engine {engine} not built in")),
    }
}

/// Wraps an SFTP error with ssh's own stderr (auth failures, host keys).
fn ssh_err(ssh: &Ssh, what: &str, e: impl std::fmt::Debug) -> String {
    let stderr = ssh.stderr_text();
    if stderr.is_empty() {
        format!("{what}: {e:?}")
    } else {
        format!("{what}: {e:?} | ssh: {stderr}")
    }
}

#[cfg(feature = "a1")]
mod a1 {
    use super::*;
    use russh_sftp::client::{Config, RawSftpSession, SftpSession};
    use russh_sftp::protocol::OpenFlags;

    fn config(kv: &BTreeMap<String, String>) -> Config {
        let n = num(kv, "requests", 64) as usize;
        let mut c = Config { max_concurrent_reads: n, max_concurrent_writes: n, request_timeout_secs: num(kv, "timeout", 30), ..Default::default() };
        // `wpkt=<bytes>`: data per write request (the crate's default is 32 KiB; OpenSSH servers take up to 256 KiB messages).
        if let Some(w) = kv.get("wpkt").and_then(|v| v.parse().ok()) {
            c.max_write_packet_len = w;
        }
        c
    }

    async fn session(kv: &BTreeMap<String, String>) -> Res<(Ssh, SftpSession, f64)> {
        let mut ssh = spawn_ssh(kv).await?;
        let (w, r) = ssh.stdio();
        let t = Instant::now();
        match tokio::time::timeout(Duration::from_secs(40), SftpSession::new_with_config(Duplex::new(r, w, kv), config(kv))).await {
            Ok(Ok(s)) => Ok((ssh, s, t.elapsed().as_secs_f64())),
            Ok(Err(e)) => Err(ssh_err(&ssh, "sftp init", e)),
            Err(_) => Err(ssh_err(&ssh, "sftp init", "timed out after 40 s")),
        }
    }

    pub async fn run(op: &str, kv: &BTreeMap<String, String>) -> Res<Value> {
        match op {
            "connect" => {
                let (ssh, s, init) = session(kv).await?;
                let home = s.canonicalize(".").await.map_err(|e| ssh_err(&ssh, "realpath", e))?;
                let _ = s.close().await;
                Ok(json!({"home": home, "init_s": init, "requests": config(kv).max_concurrent_reads}))
            }
            "upload" => {
                let (ssh, s, init) = session(kv).await?;
                let mut local = tokio::fs::File::open(get(kv, "local")?).await.map_err(|e| e.to_string())?;
                let t = Instant::now();
                let mut f = s.open_with_flags(get(kv, "remote")?, OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE).await.map_err(|e| ssh_err(&ssh, "open", e))?;
                let n = pump(&mut local, &mut f, None).await.map_err(|e| ssh_err(&ssh, "write", e))?;
                f.close().await.map_err(|e| ssh_err(&ssh, "close", e))?;
                let secs = t.elapsed().as_secs_f64();
                let _ = s.close().await;
                Ok(merge(rate(n, secs), json!({"init_s": init})))
            }
            "download" => {
                let (ssh, s, init) = session(kv).await?;
                let mut local = tokio::fs::File::create(get(kv, "local")?).await.map_err(|e| e.to_string())?;
                let t = Instant::now();
                let mut f = s.open(get(kv, "remote")?).await.map_err(|e| ssh_err(&ssh, "open", e))?;
                let n = pump(&mut f, &mut local, None).await.map_err(|e| ssh_err(&ssh, "read", e))?;
                f.close().await.map_err(|e| ssh_err(&ssh, "close", e))?;
                let secs = t.elapsed().as_secs_f64();
                let _ = s.close().await;
                Ok(merge(rate(n, secs), json!({"init_s": init})))
            }
            "resume-up" => {
                let split = num(kv, "split", 0);
                let (ssh, s, _) = session(kv).await?;
                let remote = get(kv, "remote")?;
                let mut local = tokio::fs::File::open(get(kv, "local")?).await.map_err(|e| e.to_string())?;
                let mut f = s.open_with_flags(remote, OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE).await.map_err(|e| ssh_err(&ssh, "open", e))?;
                let first = pump(&mut local, &mut f, Some(split)).await.map_err(|e| ssh_err(&ssh, "write", e))?;
                f.close().await.map_err(|e| ssh_err(&ssh, "close", e))?;
                let partial = s.metadata(remote).await.map_err(|e| ssh_err(&ssh, "stat", e))?.size;
                // Reopen as a resume does: write, no truncate, seek to the partial's size.
                let mut f = s.open_with_flags(remote, OpenFlags::WRITE).await.map_err(|e| ssh_err(&ssh, "reopen", e))?;
                let at = f.seek(io::SeekFrom::Start(split)).await.map_err(|e| ssh_err(&ssh, "seek", e))?;
                let rest = pump(&mut local, &mut f, None).await.map_err(|e| ssh_err(&ssh, "write rest", e))?;
                f.close().await.map_err(|e| ssh_err(&ssh, "close", e))?;
                let size = s.metadata(remote).await.map_err(|e| ssh_err(&ssh, "stat", e))?.size;
                let _ = s.close().await;
                Ok(json!({"first": first, "partial_size": partial, "seek_at": at, "rest": rest, "final_size": size}))
            }
            "resume-down" => {
                let split = num(kv, "split", 0);
                let (ssh, s, _) = session(kv).await?;
                let remote = get(kv, "remote")?;
                let path = get(kv, "local")?;
                let mut local = tokio::fs::File::create(path).await.map_err(|e| e.to_string())?;
                let mut f = s.open(remote).await.map_err(|e| ssh_err(&ssh, "open", e))?;
                let first = pump(&mut f, &mut local, Some(split)).await.map_err(|e| ssh_err(&ssh, "read", e))?;
                f.close().await.map_err(|e| ssh_err(&ssh, "close", e))?;
                drop(local);
                let mut local = tokio::fs::OpenOptions::new().append(true).open(path).await.map_err(|e| e.to_string())?;
                let mut f = s.open(remote).await.map_err(|e| ssh_err(&ssh, "reopen", e))?;
                let at = f.seek(io::SeekFrom::Start(split)).await.map_err(|e| ssh_err(&ssh, "seek", e))?;
                let rest = pump(&mut f, &mut local, None).await.map_err(|e| ssh_err(&ssh, "read rest", e))?;
                f.close().await.map_err(|e| ssh_err(&ssh, "close", e))?;
                let _ = s.close().await;
                Ok(json!({"first": first, "seek_at": at, "rest": rest}))
            }
            "ext" => {
                let dir = get(kv, "dir")?.trim_end_matches('/').to_string();
                let (a, b) = (format!("{dir}/rename-a.txt"), format!("{dir}/rename-b.txt"));
                // The raw session is the only way to see the server's VERSION packet.
                let mut raw_ssh = spawn_ssh(kv).await?;
                let (w, r) = raw_ssh.stdio();
                let raw = RawSftpSession::new(Duplex::new(r, w, kv));
                let version = raw.init().await.map_err(|e| ssh_err(&raw_ssh, "init", e))?;
                let (ssh, s, _) = session(kv).await?;
                let make = |p: String, body: &'static [u8]| {
                    let s = &s;
                    async move {
                        let mut f = s.create(p).await.map_err(|e| format!("{e:?}"))?;
                        f.write_all(body).await.map_err(|e| format!("{e:?}"))?;
                        f.close().await.map_err(|e| format!("{e:?}"))
                    }
                };
                make(a.clone(), b"new").await?;
                make(b.clone(), b"old").await?;
                let plain = s.rename(a.clone(), b.clone()).await;
                let plain_ok = plain.is_ok();
                if plain_ok {
                    make(a.clone(), b"new").await?;
                    make(b.clone(), b"old").await?;
                }
                let mut data = Vec::new();
                for p in [&a, &b] {
                    data.extend_from_slice(&(p.len() as u32).to_be_bytes());
                    data.extend_from_slice(p.as_bytes());
                }
                let posix = raw.extended("posix-rename@openssh.com", data).await;
                let after = s.read(b.clone()).await.map(|v| String::from_utf8_lossy(&v).into_owned());
                let statvfs = s.fs_info(dir.clone()).await;
                let _ = s.remove_file(a).await;
                let _ = s.remove_file(b).await;
                let _ = s.close().await;
                drop(ssh);
                Ok(json!({
                    "version": version.version,
                    "extensions": version.extensions,
                    "plain_rename_over_existing": format!("{plain:?}"),
                    "posix_rename": format!("{posix:?}"),
                    "target_after_posix_rename": format!("{after:?}"),
                    "statvfs": format!("{statvfs:?}"),
                }))
            }
            "list" => {
                let dir = get(kv, "remote")?;
                let mut raw_ssh = spawn_ssh(kv).await?;
                let (w, r) = raw_ssh.stdio();
                let raw = RawSftpSession::new(Duplex::new(r, w, kv));
                raw.init().await.map_err(|e| ssh_err(&raw_ssh, "init", e))?;
                let h = raw.opendir(dir).await.map_err(|e| ssh_err(&raw_ssh, "opendir", e))?;
                let mut names = Vec::new();
                loop {
                    match raw.readdir(h.handle.clone()).await {
                        Ok(batch) => {
                            for f in batch.files {
                                names.push(json!({"name": f.filename, "lossy": f.filename.contains('\u{FFFD}'), "longname": f.longname, "perm": f.attrs.permissions, "size": f.attrs.size}));
                            }
                        }
                        Err(_) => break, // EOF ends the listing
                    }
                }
                let _ = raw.close(h.handle).await;
                Ok(json!({"entries": names}))
            }
            "kill" => {
                let after = num(kv, "after", 64 << 20);
                let how = kv.get("how").map(String::as_str).unwrap_or("kill").to_string();
                let (mut ssh, s, _) = session(kv).await?;
                let mut f = s.open(get(kv, "remote")?).await.map_err(|e| ssh_err(&ssh, "open", e))?;
                let mut local = tokio::fs::File::create(get(kv, "local")?).await.map_err(|e| e.to_string())?;
                pump(&mut f, &mut local, Some(after)).await.map_err(|e| e.to_string())?;
                // Let the driver record ssh's process tree (ProxyJump starts a second ssh).
                eprintln!("{}", json!({"event": "ready-to-kill", "pid": ssh.pid}));
                tokio::time::sleep(Duration::from_secs(3)).await;
                let t = Instant::now();
                let pid = ssh.pid;
                if how == "drop" {
                    drop(ssh); // kill_on_drop
                } else {
                    let _ = ssh.child.start_kill();
                }
                let mut buf = vec![0u8; BUF];
                let mut seen = 0u64;
                let outcome = loop {
                    match tokio::time::timeout(Duration::from_secs(60), f.read(&mut buf)).await {
                        Ok(Ok(0)) => break "eof".to_string(),
                        Ok(Ok(n)) => seen += n as u64,
                        Ok(Err(e)) => break format!("error: {e}"),
                        Err(_) => break "no error within 60 s".to_string(),
                    }
                };
                Ok(json!({"pid": pid, "how": how, "detect_s": t.elapsed().as_secs_f64(), "outcome": outcome, "bytes_after_kill": seen}))
            }
            _ => Err(format!("a1: unknown op {op}")),
        }
    }
}

#[cfg(feature = "a2")]
mod a2 {
    use super::*;
    use openssh_sftp_client::file::TokioCompatFile;
    use openssh_sftp_client::{Sftp, SftpOptions};
    use std::num::NonZeroUsize;

    async fn session(kv: &BTreeMap<String, String>) -> Res<(Ssh, Sftp, f64)> {
        let mut ssh = spawn_ssh(kv).await?;
        let (w, r) = ssh.stdio();
        let t = Instant::now();
        match tokio::time::timeout(Duration::from_secs(40), Sftp::new(w, r, SftpOptions::new())).await {
            Ok(Ok(s)) => Ok((ssh, s, t.elapsed().as_secs_f64())),
            Ok(Err(e)) => Err(ssh_err(&ssh, "sftp init", e)),
            Err(_) => Err(ssh_err(&ssh, "sftp init", "timed out after 40 s")),
        }
    }

    fn compat(f: openssh_sftp_client::file::File) -> Pin<Box<TokioCompatFile>> {
        Box::pin(TokioCompatFile::with_capacity(f, NonZeroUsize::new(BUF).unwrap()))
    }

    pub async fn run(op: &str, kv: &BTreeMap<String, String>) -> Res<Value> {
        match op {
            "connect" => {
                let (ssh, s, init) = session(kv).await?;
                let home = s.fs().canonicalize(".").await.map_err(|e| ssh_err(&ssh, "realpath", e))?;
                let _ = s.close().await;
                Ok(json!({"home": home.to_string_lossy(), "init_s": init}))
            }
            "upload" => {
                let (ssh, s, init) = session(kv).await?;
                let mut local = tokio::fs::File::open(get(kv, "local")?).await.map_err(|e| e.to_string())?;
                let t = Instant::now();
                let file = s.options().write(true).create(true).truncate(true).open(get(kv, "remote")?).await.map_err(|e| ssh_err(&ssh, "open", e))?;
                let mut f = compat(file);
                let n = pump(&mut local, &mut f, None).await.map_err(|e| ssh_err(&ssh, "write", e))?;
                f.shutdown().await.map_err(|e| ssh_err(&ssh, "close", e))?;
                drop(f);
                let secs = t.elapsed().as_secs_f64();
                let _ = s.close().await;
                Ok(merge(rate(n, secs), json!({"init_s": init})))
            }
            "download" => {
                let (ssh, s, init) = session(kv).await?;
                let mut local = tokio::fs::File::create(get(kv, "local")?).await.map_err(|e| e.to_string())?;
                let t = Instant::now();
                let file = s.open(get(kv, "remote")?).await.map_err(|e| ssh_err(&ssh, "open", e))?;
                let mut f = compat(file);
                let n = pump(&mut f, &mut local, None).await.map_err(|e| ssh_err(&ssh, "read", e))?;
                drop(f);
                let secs = t.elapsed().as_secs_f64();
                let _ = s.close().await;
                Ok(merge(rate(n, secs), json!({"init_s": init})))
            }
            "download-par" => {
                // Disjoint 1 MiB chunks over `par` clones of one handle, written at their offsets.
                let par = num(kv, "par", 16) as usize;
                let (ssh, s, init) = session(kv).await?;
                let path = get(kv, "local")?.to_string();
                let mut file = s.open(get(kv, "remote")?).await.map_err(|e| ssh_err(&ssh, "open", e))?;
                let size = file.metadata().await.map_err(|e| ssh_err(&ssh, "fstat", e))?.len().ok_or("no size")?;
                std::fs::File::create(&path).and_then(|f| f.set_len(size)).map_err(|e| e.to_string())?;
                let base = TokioCompatFile::with_capacity(file, NonZeroUsize::new(BUF).unwrap());
                let chunks = size.div_ceil(BUF as u64);
                let t = Instant::now();
                let mut set = tokio::task::JoinSet::new();
                for k in 0..par as u64 {
                    let mut f = Box::pin(base.clone());
                    let path = path.clone();
                    set.spawn(async move {
                        let mut out = std::fs::OpenOptions::new().write(true).open(&path).map_err(|e| e.to_string())?;
                        let mut buf = vec![0u8; BUF];
                        let mut i = k;
                        let mut got = 0u64;
                        while i < chunks {
                            let off = i * BUF as u64;
                            let len = (size - off).min(BUF as u64) as usize;
                            f.as_mut().seek(io::SeekFrom::Start(off)).await.map_err(|e| e.to_string())?;
                            f.as_mut().read_exact(&mut buf[..len]).await.map_err(|e| e.to_string())?;
                            use std::io::{Seek, Write};
                            out.seek(io::SeekFrom::Start(off)).and_then(|_| out.write_all(&buf[..len])).map_err(|e| e.to_string())?;
                            got += len as u64;
                            i += par as u64;
                        }
                        Ok::<u64, String>(got)
                    });
                }
                let mut n = 0u64;
                while let Some(r) = set.join_next().await {
                    n += r.map_err(|e| e.to_string())??;
                }
                drop(base);
                let secs = t.elapsed().as_secs_f64();
                let _ = s.close().await;
                Ok(merge(rate(n, secs), json!({"init_s": init, "par": par})))
            }
            "resume-up" => {
                let split = num(kv, "split", 0);
                let (ssh, s, _) = session(kv).await?;
                let remote = get(kv, "remote")?;
                let mut local = tokio::fs::File::open(get(kv, "local")?).await.map_err(|e| e.to_string())?;
                let file = s.options().write(true).create(true).truncate(true).open(remote).await.map_err(|e| ssh_err(&ssh, "open", e))?;
                let mut f = compat(file);
                let first = pump(&mut local, &mut f, Some(split)).await.map_err(|e| ssh_err(&ssh, "write", e))?;
                f.shutdown().await.map_err(|e| ssh_err(&ssh, "close", e))?;
                drop(f);
                let file = s.options().write(true).open(remote).await.map_err(|e| ssh_err(&ssh, "reopen", e))?;
                let mut f = compat(file);
                let at = f.as_mut().seek(io::SeekFrom::Start(split)).await.map_err(|e| ssh_err(&ssh, "seek", e))?;
                let rest = pump(&mut local, &mut f, None).await.map_err(|e| ssh_err(&ssh, "write rest", e))?;
                f.shutdown().await.map_err(|e| ssh_err(&ssh, "close", e))?;
                drop(f);
                let size = s.fs().metadata(remote).await.map_err(|e| ssh_err(&ssh, "stat", e))?.len();
                let _ = s.close().await;
                Ok(json!({"first": first, "seek_at": at, "rest": rest, "final_size": size}))
            }
            "resume-down" => {
                let split = num(kv, "split", 0);
                let (ssh, s, _) = session(kv).await?;
                let remote = get(kv, "remote")?;
                let path = get(kv, "local")?;
                let mut local = tokio::fs::File::create(path).await.map_err(|e| e.to_string())?;
                let mut f = compat(s.open(remote).await.map_err(|e| ssh_err(&ssh, "open", e))?);
                let first = pump(&mut f, &mut local, Some(split)).await.map_err(|e| ssh_err(&ssh, "read", e))?;
                drop(f);
                drop(local);
                let mut local = tokio::fs::OpenOptions::new().append(true).open(path).await.map_err(|e| e.to_string())?;
                let mut f = compat(s.open(remote).await.map_err(|e| ssh_err(&ssh, "reopen", e))?);
                let at = f.as_mut().seek(io::SeekFrom::Start(split)).await.map_err(|e| ssh_err(&ssh, "seek", e))?;
                let rest = pump(&mut f, &mut local, None).await.map_err(|e| ssh_err(&ssh, "read rest", e))?;
                drop(f);
                let _ = s.close().await;
                Ok(json!({"first": first, "seek_at": at, "rest": rest}))
            }
            "ext" => {
                let (_ssh, s, _) = session(kv).await?;
                let v = json!({
                    "posix_rename": s.support_posix_rename(),
                    "fsync": s.support_fsync(),
                    "statvfs": s.support_statvfs(),
                    "hardlink": s.support_hardlink(),
                    "expand_path": s.support_expand_path(),
                    "copy_data": s.support_copy(),
                });
                let _ = s.close().await;
                Ok(json!({"supports": v}))
            }
            "kill" => {
                let after = num(kv, "after", 64 << 20);
                let how = kv.get("how").map(String::as_str).unwrap_or("kill").to_string();
                let (mut ssh, s, _) = session(kv).await?;
                let mut f = compat(s.open(get(kv, "remote")?).await.map_err(|e| ssh_err(&ssh, "open", e))?);
                let mut local = tokio::fs::File::create(get(kv, "local")?).await.map_err(|e| e.to_string())?;
                pump(&mut f, &mut local, Some(after)).await.map_err(|e| e.to_string())?;
                eprintln!("{}", json!({"event": "ready-to-kill", "pid": ssh.pid}));
                tokio::time::sleep(Duration::from_secs(3)).await;
                let t = Instant::now();
                let pid = ssh.pid;
                if how == "drop" {
                    drop(ssh);
                } else {
                    let _ = ssh.child.start_kill();
                }
                let mut buf = vec![0u8; BUF];
                let mut seen = 0u64;
                let outcome = loop {
                    match tokio::time::timeout(Duration::from_secs(60), f.read(&mut buf)).await {
                        Ok(Ok(0)) => break "eof".to_string(),
                        Ok(Ok(n)) => seen += n as u64,
                        Ok(Err(e)) => break format!("error: {e}"),
                        Err(_) => break "no error within 60 s".to_string(),
                    }
                };
                drop(f);
                drop(s);
                Ok(json!({"pid": pid, "how": how, "detect_s": t.elapsed().as_secs_f64(), "outcome": outcome, "bytes_after_kill": seen}))
            }
            _ => Err(format!("a2: unknown op {op}")),
        }
    }
}
