//! A minimal native SFTP v3 server for the upload diagnosis: writes are counted and dropped, reads return
//! `download_size` bytes of a pattern. A request costs one parse and one reply, so what is measured is the
//! client crate and the pipes, not a disk or a Python server. `rtt` delays every reply (a simulated round trip:
//! requests arrive at once, replies leave `rtt` later, in order).

use std::collections::HashMap;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct Cfg {
    pub download_size: u64,
    pub rtt: Duration,
}

#[derive(Default, Debug)]
pub struct Stats {
    pub written: u64,
    pub read: u64,
    pub requests: u64,
}

const INIT: u8 = 1;
const VERSION: u8 = 2;
const OPEN: u8 = 3;
const CLOSE: u8 = 4;
const READ: u8 = 5;
const WRITE: u8 = 6;
const LSTAT: u8 = 7;
const FSTAT: u8 = 8;
const SETSTAT: u8 = 9;
const FSETSTAT: u8 = 10;
const REALPATH: u8 = 16;
const STAT: u8 = 17;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;
const FX_OK: u32 = 0;
const FX_EOF: u32 = 1;
const FX_OP_UNSUPPORTED: u32 = 8;

struct In<'a> {
    b: &'a [u8],
    p: usize,
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "short SFTP packet")
}

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let s = self.b.get(self.p..self.p + n).ok_or_else(bad)?;
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self) -> io::Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
}

struct Out(Vec<u8>);

impl Out {
    fn new(kind: u8) -> Self {
        Out(vec![0, 0, 0, 0, kind])
    }
    fn u32(mut self, x: u32) -> Self {
        self.0.extend_from_slice(&x.to_be_bytes());
        self
    }
    fn u64(mut self, x: u64) -> Self {
        self.0.extend_from_slice(&x.to_be_bytes());
        self
    }
    fn string(mut self, s: &[u8]) -> Self {
        self.0.extend_from_slice(&(s.len() as u32).to_be_bytes());
        self.0.extend_from_slice(s);
        self
    }
    /// SIZE | PERMISSIONS | ACMODTIME.
    fn attrs(self, size: u64, dir: bool) -> Self {
        self.u32(0x1 | 0x4 | 0x8).u64(size).u32(if dir { 0o040755 } else { 0o100644 }).u32(1_700_000_000).u32(1_700_000_000)
    }
    fn done(mut self) -> Vec<u8> {
        let n = (self.0.len() - 4) as u32;
        self.0[..4].copy_from_slice(&n.to_be_bytes());
        self.0
    }
}

fn status(id: u32, code: u32) -> Vec<u8> {
    Out::new(STATUS).u32(id).u32(code).string(b"").string(b"").done()
}

/// Serves one session until the client closes its end.
pub fn serve<R: Read, W: Write + Send + 'static>(r: R, w: W, cfg: Cfg) -> io::Result<Stats> {
    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    let writer = std::thread::spawn(move || -> io::Result<()> {
        let mut w = BufWriter::with_capacity(1 << 20, w);
        while let Ok(first) = rx.recv() {
            let mut next = Some(first);
            while let Some((due, pkt)) = next.take() {
                let now = Instant::now();
                if due > now {
                    w.flush()?;
                    std::thread::sleep(due - now);
                }
                w.write_all(&pkt)?;
                next = rx.try_recv().ok();
            }
            // Nothing more waiting: send what is buffered.
            w.flush()?;
        }
        w.flush()
    });
    let mut r = BufReader::with_capacity(1 << 20, r);
    let mut stats = Stats::default();
    let mut handles: HashMap<Vec<u8>, bool> = HashMap::new();
    let mut next_handle = 0u64;
    let pattern = vec![0x5au8; 256 * 1024 + 64];
    let size = cfg.download_size;
    loop {
        let mut len = [0u8; 4];
        match r.read_exact(&mut len) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        }
        let n = u32::from_be_bytes(len) as usize;
        if n == 0 || n > 1 << 20 {
            return Err(bad());
        }
        let mut body = vec![0u8; n];
        r.read_exact(&mut body)?;
        stats.requests += 1;
        let mut i = In { b: &body, p: 0 };
        let kind = i.u8()?;
        let reply = if kind == INIT {
            Out::new(VERSION).u32(3).done()
        } else {
            let id = i.u32()?;
            match kind {
                OPEN => {
                    let _name = i.string()?;
                    let pflags = i.u32()?;
                    let h = format!("h{next_handle}").into_bytes();
                    next_handle += 1;
                    handles.insert(h.clone(), pflags & 0x1 != 0);
                    Out::new(HANDLE).u32(id).string(&h).done()
                }
                CLOSE => {
                    let h = i.string()?;
                    handles.remove(h);
                    status(id, FX_OK)
                }
                READ => {
                    let _h = i.string()?;
                    let off = i.u64()?;
                    let want = i.u32()? as u64;
                    if off >= size {
                        status(id, FX_EOF)
                    } else {
                        let k = want.min(size - off).min(pattern.len() as u64) as usize;
                        stats.read += k as u64;
                        Out::new(DATA).u32(id).string(&pattern[..k]).done()
                    }
                }
                WRITE => {
                    let _h = i.string()?;
                    let _off = i.u64()?;
                    stats.written += i.string()?.len() as u64;
                    status(id, FX_OK)
                }
                FSTAT => {
                    let h = i.string()?;
                    let readable = handles.get(h).copied().unwrap_or(false);
                    Out::new(ATTRS).u32(id).attrs(if readable { size } else { 0 }, false).done()
                }
                STAT | LSTAT => Out::new(ATTRS).u32(id).attrs(size, false).done(),
                SETSTAT | FSETSTAT => status(id, FX_OK),
                REALPATH => Out::new(NAME).u32(id).u32(1).string(b"/sink").string(b"/sink").attrs(0, true).done(),
                _ => status(id, FX_OP_UNSUPPORTED),
            }
        };
        if tx.send((Instant::now() + cfg.rtt, reply)).is_err() {
            break;
        }
    }
    drop(tx);
    writer.join().map_err(|_| io::Error::other("sink writer panicked"))??;
    Ok(stats)
}
