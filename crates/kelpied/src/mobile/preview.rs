//! A page a program serves on this computer (`localhost:5173`), opened in the phone's own browser (`manage {op: "preview", port}`).
//!
//! Each such page gets a listener with a port of its own, on the addresses phones reach this computer at: a port of its own is an origin of its own, so
//! the page finds its files at `/` and shares nothing with Kelpie's page. The listener passes bytes to the program and rewrites the head of
//! each request and answer, so that a development server that checks `Host` or `Origin` sees the address it expects, and a redirect to
//! `localhost` leads back here. WebSockets (hot reload) go through as they are.
//!
//! Only a browser that came by the link gets in: the link holds a secret that lasts `LINK_FOR` and is changed for a cookie. The listener goes with
//! phone access, with the phone's pairing or its permission to type, and after `IDLE` without a request.
//!
//! The page goes over the network as Kelpie's own does: with its certificate where it has one, over Tailscale's own encryption by its
//! address there, else in the open. The relay carries Kelpie's sealed messages and no page.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::{listen, refuse, Conn, Generation, Permission, Refusal};
use crate::daemon::Daemon;

const LINK_FOR: Duration = Duration::from_secs(300);
const IDLE: Duration = Duration::from_secs(30 * 60);
const LOOK: Duration = Duration::from_secs(5);
const HEAD_FOR: Duration = Duration::from_secs(20);
const MAX_HEAD: usize = 64 * 1024;
/// At most this many at once: the one used longest ago makes room.
const MAX_OPEN: usize = 8;
const ENTER: &str = "/__kelpie/";
const COOKIE: &str = "kelpie_preview_";

#[derive(Default)]
pub(super) struct Previews {
    open: Mutex<Vec<Arc<Preview>>>,
}

pub(super) struct Preview {
    device: String,
    target: u16,
    /// Where it listens.
    port: u16,
    tls: bool,
    /// What the cookie holds.
    pass: String,
    /// The link's secret, and since when.
    link: Mutex<(String, Instant)>,
    used: Mutex<Instant>,
    stop: Generation,
}

impl Previews {
    fn drop_where(&self, gone: impl Fn(&Preview) -> bool) {
        self.open.lock().retain(|p| {
            let gone = p.stop.is_cancelled() || gone(p);
            if gone {
                p.stop.cancel();
            }
            !gone
        });
    }
}

fn secret() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// The name in an `http(s)://name:port` origin, with an IPv6 address in its brackets.
fn origin_host(origin: &str) -> Option<&str> {
    let rest = origin.strip_prefix("https://").or_else(|| origin.strip_prefix("http://"))?;
    let host = if rest.starts_with('[') { &rest[..rest.find(']')? + 1] } else { rest.split([':', '/']).next()? };
    (!host.is_empty()).then_some(host)
}

impl Conn {
    /// Opens the way to a page, or finds the one this phone has; answers with the link.
    pub(super) async fn preview(daemon: Arc<Daemon>, device: String, route: &'static str, origin: Option<String>, req: Value) -> Result<Value, Refusal> {
        let target = req["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0).ok_or_else(|| refuse("bad_request", "missing port"))?;
        let there = || refuse("no_way", "This phone reaches the computer through the relay, which carries no web pages. On the same Wi-Fi or with Tailscale the page opens here.");
        let origin = origin.filter(|_| route != "relay").ok_or_else(there)?;
        connect(target).await.map_err(|_| refuse("not_running", format!("Nothing answers on port {target} of the computer.")))?;
        let (mut ips, tls, all) = {
            let running = daemon.mobile.running.lock();
            let r = running.as_ref().ok_or_else(there)?;
            (r.listeners.addrs().iter().map(|a| a.ip()).collect::<Vec<_>>(), r.tls, r.stop.clone())
        };
        // Through Tailscale Serve the page is at a name whose certificate is Serve's. The address behind that name is reached by the same phone, and
        // Tailscale encrypts what goes there.
        let own = listen::addresses().into_iter().map(|(ip, _)| ip).find(|ip| ip.is_ipv4() && listen::tailscale(*ip)).filter(|_| route == "tailscale" && origin.starts_with("https://") && !tls);
        let host = match own {
            Some(ip) => {
                if !ips.contains(&ip) {
                    ips.push(ip);
                }
                ip.to_string()
            }
            None if origin.starts_with("https://") && !tls => return Err(there()),
            None => origin_host(&origin).ok_or_else(there)?.to_string(),
        };
        let previews = &daemon.mobile.previews;
        let known = previews.open.lock().iter().find(|p| p.device == device && p.target == target && !p.stop.is_cancelled()).cloned();
        let p = match known {
            Some(p) => p,
            None => open(&daemon, device, target, &ips, tls, all).await?,
        };
        let code = secret();
        *p.link.lock() = (code.clone(), Instant::now());
        *p.used.lock() = Instant::now();
        Ok(json!({"url": format!("{}://{host}:{}{ENTER}{code}", if p.tls { "https" } else { "http" }, p.port), "open": !p.tls && route == "lan"}))
    }
}

async fn open(daemon: &Arc<Daemon>, device: String, target: u16, ips: &[IpAddr], tls: bool, all: Arc<Generation>) -> Result<Arc<Preview>, Refusal> {
    let failed = |e: String| refuse("failed", format!("The page could not be passed on: {e}"));
    let acceptor = if tls {
        let (cert, key) = {
            let c = daemon.mobile.config.lock();
            (c.cert.clone().unwrap_or_default(), c.key.clone().unwrap_or_default())
        };
        Some(super::tls_acceptor(&cert, &key).map_err(|e| failed(format!("{e:#}")))?)
    } else {
        None
    };
    // One port on every address: the first says which.
    let mut listeners: Vec<TcpListener> = Vec::new();
    let mut port = 0;
    let mut why = "this computer has no address".to_string();
    for ip in ips {
        match TcpListener::bind(SocketAddr::new(*ip, port)).await {
            Ok(l) => {
                port = l.local_addr().map(|a| a.port()).unwrap_or(port);
                listeners.push(l);
            }
            Err(e) => why = e.to_string(),
        }
    }
    if listeners.is_empty() {
        return Err(failed(why));
    }
    let p = Arc::new(Preview { device, target, port, tls, pass: secret(), link: Mutex::new((String::new(), Instant::now())), used: Mutex::new(Instant::now()), stop: Generation::new() });
    let oldest = {
        let mut open = daemon.mobile.previews.open.lock();
        open.push(p.clone());
        (open.len() > MAX_OPEN).then(|| open.iter().min_by_key(|p| *p.used.lock()).map(|p| p.port)).flatten()
    };
    daemon.mobile.previews.drop_where(|p| Some(p.port) == oldest);
    for l in listeners {
        tokio::spawn(serve(l, acceptor.clone(), p.clone(), all.clone()));
    }
    let (watched, owner) = (p.clone(), Arc::downgrade(daemon));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = all.cancelled() => break,
                _ = watched.stop.cancelled() => break,
                _ = tokio::time::sleep(LOOK) => {}
            }
            let Some(d) = owner.upgrade() else { break };
            // As long as the phone may type, whether or not its page is open.
            let may = d.mobile.permission(&watched.device).is_some_and(|p| p >= Permission::Write);
            if !may || watched.used.lock().elapsed() > IDLE {
                break;
            }
        }
        watched.stop.cancel();
        if let Some(d) = owner.upgrade() {
            d.mobile.previews.drop_where(|_| false);
        }
    });
    Ok(p)
}

/// The program, on whichever loopback it listens.
async fn connect(port: u16) -> std::io::Result<TcpStream> {
    let one = |ip: IpAddr| async move { tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(SocketAddr::new(ip, port))).await.unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into())) };
    match one(IpAddr::V4(Ipv4Addr::LOCALHOST)).await {
        Ok(s) => Ok(s),
        Err(_) => one(IpAddr::V6(Ipv6Addr::LOCALHOST)).await,
    }
}

async fn serve(listener: TcpListener, tls: Option<tokio_rustls::TlsAcceptor>, p: Arc<Preview>, all: Arc<Generation>) {
    loop {
        let accepted = tokio::select! {
            biased;
            _ = all.cancelled() => return,
            _ = p.stop.cancelled() => return,
            a = listener.accept() => a,
        };
        let Ok((tcp, _)) = accepted else { continue };
        let _ = tcp.set_nodelay(true);
        let (tls, p, all) = (tls.clone(), p.clone(), all.clone());
        tokio::spawn(async move {
            let pass = async {
                match tls {
                    Some(a) => match a.accept(tcp).await {
                        Ok(s) => pass_on(s, &p).await,
                        Err(_) => Ok(()),
                    },
                    None => pass_on(tcp, &p).await,
                }
            };
            tokio::select! {
                _ = all.cancelled() => {}
                _ = p.stop.cancelled() => {}
                _ = pass => {}
            }
        });
    }
}

/// The head of an HTTP message and what came after it; `None` when there is none in time.
async fn head(from: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Option<(String, Vec<u8>)>> {
    let mut buf = Vec::with_capacity(4096);
    loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(at + 4);
            buf.truncate(at);
            // Latin-1 as HTTP has it: every byte comes out as it went in (`bytes`).
            return Ok(Some((buf.iter().map(|b| *b as char).collect(), rest)));
        }
        if buf.len() > MAX_HEAD || from.read_buf(&mut buf).await? == 0 {
            return Ok(None);
        }
    }
}

fn bytes(head: &str) -> Vec<u8> {
    head.chars().map(|c| c as u8).collect()
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.split("\r\n").skip(1).filter_map(|l| l.split_once(':')).find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

enum Way {
    /// Came by the link: gets the cookie, and goes on to this path.
    Enter(String),
    Pass,
    Stop,
}

fn way(head: &str, p: &Preview) -> Way {
    let path = head.split("\r\n").next().and_then(|l| l.split(' ').nth(1)).unwrap_or_default();
    if let Some(rest) = path.strip_prefix(ENTER) {
        let (code, to) = rest.split_once('/').unwrap_or((rest, ""));
        let link = p.link.lock();
        return if !link.0.is_empty() && link.1.elapsed() < LINK_FOR && same(code, &link.0) { Way::Enter(format!("/{}", to.trim_start_matches(['/', '\\']))) } else { Way::Stop };
    }
    let name = format!("{COOKIE}{}", p.port);
    let ok = header(head, "cookie").is_some_and(|c| c.split(';').filter_map(|c| c.trim().split_once('=')).any(|(n, v)| n == name && same(v, &p.pass)));
    if ok { Way::Pass } else { Way::Stop }
}

/// The request as the program expects it: at `localhost`, without our cookies, and closed after its answer unless it becomes a WebSocket.
fn asked(head: &str, target: u16) -> String {
    let mut lines = head.split("\r\n");
    let mut out = vec![lines.next().unwrap_or_default().to_string()];
    let upgrade = header(head, "upgrade").is_some();
    let here = format!("localhost:{target}");
    // An address of this page, seen from the program.
    let host = header(head, "host").unwrap_or_default().to_string();
    let inward = |v: &str| {
        let rest = v.strip_prefix("https://").or_else(|| v.strip_prefix("http://")).and_then(|r| r.strip_prefix(host.as_str())).filter(|r| r.is_empty() || r.starts_with('/'));
        rest.map_or_else(|| v.to_string(), |rest| format!("http://{here}{rest}"))
    };
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "host" => out.push(format!("Host: {here}")),
            "origin" | "referer" => out.push(format!("{name}: {}", inward(value))),
            "cookie" => {
                let kept: Vec<&str> = value.split(';').map(str::trim).filter(|c| !c.starts_with(COOKIE)).collect();
                if !kept.is_empty() {
                    out.push(format!("{name}: {}", kept.join("; ")));
                }
            }
            "connection" | "keep-alive" if !upgrade => {}
            _ => out.push(line.to_string()),
        }
    }
    if !upgrade {
        out.push("Connection: close".into());
    }
    out.join("\r\n") + "\r\n\r\n"
}

/// The answer as the phone needs it: a redirect to the program's own address leads to this one, and a cookie is not for `localhost`.
fn answered(head: &str, target: u16) -> String {
    let mut lines = head.split("\r\n");
    let mut out = vec![lines.next().unwrap_or_default().to_string()];
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "location" => {
                let local = ["localhost", "127.0.0.1", "[::1]"].iter().find_map(|h| value.strip_prefix(&format!("http://{h}:{target}"))).filter(|r| r.is_empty() || r.starts_with(['/', '?']));
                out.push(format!("{name}: {}", local.map_or(value.to_string(), |r| if r.starts_with('/') { r.to_string() } else { format!("/{r}") })));
            }
            "set-cookie" => out.push(format!("{name}: {}", value.split(';').filter(|a| !a.trim().to_ascii_lowercase().starts_with("domain=")).collect::<Vec<_>>().join(";"))),
            _ => out.push(line.to_string()),
        }
    }
    out.join("\r\n") + "\r\n\r\n"
}

fn plain(status: &str, extra: &str, text: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n{extra}\r\n{text}", text.len()).into_bytes()
}

async fn pass_on(mut phone: impl AsyncRead + AsyncWrite + Unpin, p: &Preview) -> std::io::Result<()> {
    let Ok(Ok(Some((req, rest)))) = tokio::time::timeout(HEAD_FOR, head(&mut phone)).await else { return Ok(()) };
    match way(&req, p) {
        Way::Enter(to) => {
            let secure = if p.tls { "; Secure" } else { "" };
            let cookie = format!("Location: {to}\r\nSet-Cookie: {COOKIE}{}={}; Path=/; HttpOnly; SameSite=Lax{secure}\r\n", p.port, p.pass);
            phone.write_all(&plain("302 Found", &cookie, "")).await?;
            return phone.shutdown().await;
        }
        Way::Stop => {
            phone.write_all(&plain("403 Forbidden", "", "Open this page from Kelpie on your phone: the link is used up or too old.\n")).await?;
            return phone.shutdown().await;
        }
        Way::Pass => {}
    }
    *p.used.lock() = Instant::now();
    let Ok(mut program) = connect(p.target).await else {
        phone.write_all(&plain("502 Bad Gateway", "", &format!("Nothing answers on port {} of the computer any more.\n", p.target))).await?;
        return phone.shutdown().await;
    };
    let _ = program.set_nodelay(true);
    program.write_all(&bytes(&asked(&req, p.target))).await?;
    program.write_all(&rest).await?;
    let (mut from_phone, mut to_phone) = tokio::io::split(phone);
    let (mut from_program, mut to_program) = program.split();
    let up = async {
        // The phone's body, or its side of a WebSocket. A browser keeps its side open after a request: that ends nothing.
        let _ = tokio::io::copy(&mut from_phone, &mut to_program).await;
        std::future::pending::<()>().await
    };
    let down = async {
        // `100 Continue` and the like come before the answer.
        while let Some((res, rest)) = head(&mut from_program).await? {
            let status = res.split(' ').nth(1).unwrap_or_default().to_string();
            to_phone.write_all(&bytes(&answered(&res, p.target))).await?;
            to_phone.write_all(&rest).await?;
            if !status.starts_with('1') || status == "101" {
                break;
            }
        }
        let mut buf = vec![0; 32 * 1024];
        loop {
            let n = from_program.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            // A page with a live connection is in use.
            *p.used.lock() = Instant::now();
            to_phone.write_all(&buf[..n]).await?;
        }
        to_phone.shutdown().await
    };
    tokio::select! {
        _ = up => Ok(()),
        r = down => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(port: u16, target: u16) -> Arc<Preview> {
        Arc::new(Preview { device: "d".into(), target, port, tls: false, pass: "pass".into(), link: Mutex::new(("code".into(), Instant::now())), used: Mutex::new(Instant::now()), stop: Generation::new() })
    }

    #[test]
    fn a_program_sees_its_own_address_and_none_of_our_cookies() {
        let req = "POST /api HTTP/1.1\r\nHost: 192.168.1.2:4000\r\nOrigin: http://192.168.1.2:4000\r\nReferer: http://192.168.1.2:4000/a?b\r\nCookie: x=1; kelpie_preview_4000=pass; y=2\r\nConnection: keep-alive\r\nContent-Length: 2";
        let out = asked(req, 5173);
        assert_eq!(out, "POST /api HTTP/1.1\r\nHost: localhost:5173\r\nOrigin: http://localhost:5173\r\nReferer: http://localhost:5173/a?b\r\nCookie: x=1; y=2\r\nContent-Length: 2\r\nConnection: close\r\n\r\n");
        let ws = asked("GET / HTTP/1.1\r\nHost: h:1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nOrigin: http://other", 5173);
        assert!(ws.contains("Connection: Upgrade\r\n") && ws.contains("Origin: http://other\r\n") && !ws.contains("close"), "{ws}");
    }

    #[test]
    fn a_redirect_to_the_program_s_address_leads_back_here() {
        let to = |l: &str| header(answered(&format!("HTTP/1.1 302 Found\r\nLocation: {l}"), 5173).trim_end(), "location").unwrap().to_string();
        assert_eq!((to("http://localhost:5173/in?x=1"), to("http://127.0.0.1:5173")), ("/in?x=1".into(), "/".into()));
        assert_eq!((to("/a"), to("http://localhost:51730/a"), to("https://example.com/")), ("/a".into(), "http://localhost:51730/a".into(), "https://example.com/".into()));
        assert!(answered("HTTP/1.1 200 OK\r\nSet-Cookie: s=1; Domain=localhost; Path=/", 1).contains("Set-Cookie: s=1; Path=/\r\n"));
        assert_eq!(origin_host("http://[fd7a::1]:4817"), Some("[fd7a::1]"));
        assert_eq!(origin_host("https://desk.local:4817"), Some("desk.local"));
    }

    #[test]
    fn only_the_link_or_its_cookie_gets_in() {
        let p = preview(4000, 5173);
        let go = |head: &str| match way(head, &p) {
            Way::Enter(to) => to,
            Way::Pass => "pass".into(),
            Way::Stop => "stop".into(),
        };
        assert_eq!(go("GET /__kelpie/code HTTP/1.1"), "/");
        assert_eq!((go("GET /__kelpie/code/a/b?c=1 HTTP/1.1"), go("GET /__kelpie/code//evil.example HTTP/1.1")), ("/a/b?c=1".into(), "/evil.example".into()));
        assert_eq!(go("GET /__kelpie/other HTTP/1.1"), "stop");
        assert_eq!(go("GET / HTTP/1.1\r\nHost: x"), "stop");
        assert_eq!(go("GET / HTTP/1.1\r\nCookie: a=b; kelpie_preview_4000=pass"), "pass");
        assert_eq!(go("GET / HTTP/1.1\r\nCookie: kelpie_preview_4001=pass"), "stop");
        p.link.lock().1 = Instant::now().checked_sub(LINK_FOR + Duration::from_secs(1)).unwrap();
        assert_eq!(go("GET /__kelpie/code HTTP/1.1"), "stop", "too old");
        *p.link.lock() = (String::new(), Instant::now());
        assert_eq!(go("GET /__kelpie/ HTTP/1.1"), "stop");
    }

    #[tokio::test]
    async fn a_page_and_a_live_connection_go_through() {
        let program = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = program.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = program.accept().await.unwrap();
                tokio::spawn(async move {
                    let (req, _) = head(&mut s).await.unwrap().unwrap();
                    if header(&req, "upgrade").is_some() {
                        s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n").await.unwrap();
                        let mut b = [0; 4];
                        s.read_exact(&mut b).await.unwrap();
                        s.write_all(&b).await.unwrap();
                    } else {
                        let host = header(&req, "host").unwrap().to_string();
                        s.write_all(format!("HTTP/1.1 200 OK\r\n\r\n{host}").as_bytes()).await.unwrap();
                    }
                });
            }
        });
        let ours = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = ours.local_addr().unwrap().port();
        let p = preview(port, target);
        tokio::spawn(serve(ours, None, p.clone(), Arc::new(Generation::new())));
        let ask = |req: String| async move {
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(req.as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        };
        assert!(ask("GET / HTTP/1.1\r\nHost: a\r\n\r\n".into()).await.starts_with("HTTP/1.1 403"));
        assert!(ask("GET /__kelpie/code HTTP/1.1\r\nHost: a\r\n\r\n".into()).await.contains(&format!("Set-Cookie: kelpie_preview_{port}=pass; Path=/; HttpOnly")));
        let page = ask(format!("GET / HTTP/1.1\r\nHost: a\r\nCookie: kelpie_preview_{port}=pass\r\n\r\n")).await;
        assert!(page.ends_with(&format!("localhost:{target}")), "{page}");
        let mut ws = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        ws.write_all(format!("GET / HTTP/1.1\r\nHost: a\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nCookie: kelpie_preview_{port}=pass\r\n\r\n").as_bytes()).await.unwrap();
        assert!(head(&mut ws).await.unwrap().unwrap().0.starts_with("HTTP/1.1 101"));
        ws.write_all(b"ping").await.unwrap();
        let mut b = [0; 4];
        ws.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
        p.stop.cancel();
        assert_eq!(ws.read(&mut b).await.unwrap_or(0), 0, "it ends with the way in");
    }
}
