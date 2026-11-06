//! HTTP (page, clip info, results, WebSocket) and WebTransport listeners.

use crate::clip::Clip;
use crate::Args;
use anyhow::{bail, Context, Result};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use wtransport::quinn::congestion;
use wtransport::{Endpoint, Identity, ServerConfig};

pub struct App {
    pub clips: HashMap<u32, Arc<Clip>>,
    /// SHA-256 of the self-signed certificate, for `serverCertificateHashes`. None with a loaded cert.
    pub cert_hash: Option<[u8; 32]>,
    pub web: PathBuf,
    pub results: PathBuf,
    pub cc: String,
}

/// Per-session options from the query string.
pub struct SessionOpts {
    pub clip: Arc<Clip>,
    pub inflight: u32,
}

impl SessionOpts {
    pub fn from_query(q: &HashMap<String, String>, app: &App) -> Result<Self> {
        let fps: u32 = q.get("fps").map(|v| v.parse()).transpose()?.unwrap_or(30);
        let clip = app.clips.get(&fps).cloned().with_context(|| format!("no clip for {fps} fps"))?;
        let inflight: u32 = q.get("inflight").map(|v| v.parse()).transpose()?.unwrap_or(3);
        Ok(SessionOpts { clip, inflight })
    }
}

pub fn parse_query(path: &str) -> HashMap<String, String> {
    path.split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

pub async fn run(a: Args) -> Result<()> {
    let http_addr: SocketAddr = a.get("--http").unwrap_or("127.0.0.1:8740").parse()?;
    let wt_addr: SocketAddr = a.get("--wt").unwrap_or("127.0.0.1:8741").parse()?;
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let web = a.get("--web").map(PathBuf::from).unwrap_or_else(|| here.join("web"));
    let results = a.get("--results").map(PathBuf::from).unwrap_or_else(|| here.join("results"));
    std::fs::create_dir_all(&results)?;

    let mut clips = HashMap::new();
    for spec in a.all("--clip") {
        let (fps, path) = spec.split_once('=').context("--clip FPS=PATH")?;
        let fps: u32 = fps.parse()?;
        let clip = Clip::load(Path::new(path), fps)?;
        println!("clip {}", clip.info());
        clips.insert(fps, Arc::new(clip));
    }
    if clips.is_empty() {
        bail!("give at least one --clip FPS=PATH");
    }

    let (identity, cert_hash) = match (a.get("--wt-cert"), a.get("--wt-key")) {
        (Some(cert), Some(key)) => (Identity::load_pemfiles(cert, key).await?, None),
        _ => {
            let mut sans = vec!["localhost".to_string(), "127.0.0.1".into(), "::1".into()];
            sans.extend(a.all("--san").into_iter().map(String::from));
            // serverCertificateHashes needs ECDSA P-256 and a validity under 14 days.
            let identity = Identity::self_signed_builder()
                .subject_alt_names(&sans)
                .from_now_utc()
                .validity_days(10)
                .build()?;
            let hash = *identity.certificate_chain().as_slice()[0].hash().as_ref();
            (identity, Some(hash))
        }
    };

    let cc = a.get("--cc").unwrap_or("cubic").to_string();
    let mut transport = wtransport::quinn::TransportConfig::default();
    // Tailscale's tunnel MTU is 1280: keep QUIC packets at 1232 bytes, no path MTU probing,
    // so a dropped datagram means what it would on that path.
    transport.initial_mtu(1232);
    transport.mtu_discovery_config(None);
    transport.max_idle_timeout(Some(Duration::from_secs(20).try_into()?));
    match cc.as_str() {
        "bbr" => transport.congestion_controller_factory(Arc::new(congestion::BbrConfig::default())),
        "newreno" => transport.congestion_controller_factory(Arc::new(congestion::NewRenoConfig::default())),
        "cubic" => transport.congestion_controller_factory(Arc::new(congestion::CubicConfig::default())),
        other => bail!("--cc {other}: cubic, bbr or newreno"),
    };
    let config = ServerConfig::builder()
        .with_bind_address(wt_addr)
        .with_custom_transport(identity, transport)
        .keep_alive_interval(Some(Duration::from_secs(2)))
        .build();
    let endpoint = Endpoint::server(config)?;

    println!("http and websocket on tcp {http_addr}, webtransport on udp {wt_addr}, quic cc {cc}");
    let app = Arc::new(App { clips, cert_hash, web, results, cc });
    tokio::spawn(crate::wt::accept_loop(endpoint, app.clone()));

    if a.flag("--exit-on-stdin-eof") {
        crate::exit_on_stdin_eof(|| println!("server exit"));
    }

    let router = Router::new()
        .route("/", get(|s: State<Arc<App>>| static_file(s, "index.html")))
        .route("/client.js", get(|s: State<Arc<App>>| static_file(s, "client.js")))
        .route("/info", get(info))
        .route("/result", post(save_result))
        .route("/ws", get(crate::ws::handler))
        .layer(DefaultBodyLimit::max(64 << 20))
        .with_state(app);
    use axum::serve::ListenerExt;
    let listener = tokio::net::TcpListener::bind(http_addr).await?.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });
    axum::serve(listener, router).await?;
    Ok(())
}

async fn static_file(State(app): State<Arc<App>>, name: &'static str) -> Response {
    let ctype = if name.ends_with(".js") { "text/javascript; charset=utf-8" } else { "text/html; charset=utf-8" };
    match tokio::fs::read(app.web.join(name)).await {
        Ok(body) => ([(header::CONTENT_TYPE, ctype), (header::CACHE_CONTROL, "no-store")], body).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn info(State(app): State<Arc<App>>) -> Response {
    let clips: serde_json::Map<String, serde_json::Value> =
        app.clips.iter().map(|(fps, c)| (fps.to_string(), c.info())).collect();
    let body = serde_json::json!({
        "cert_hash": app.cert_hash.map(|h| h.to_vec()),
        "clips": clips,
        "quic_cc": app.cc,
        "quic_mtu": 1232,
    });
    ([(header::CACHE_CONTROL, "no-store")], axum::Json(body)).into_response()
}

async fn save_result(
    State(app): State<Arc<App>>,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> StatusCode {
    let name = q.get("name").map(String::as_str).unwrap_or("");
    let ok = !name.is_empty()
        && name.len() <= 120
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        && !name.starts_with('.');
    if !ok {
        return StatusCode::BAD_REQUEST;
    }
    let path = app.results.join(format!("{name}.json"));
    match tokio::fs::write(&path, &body).await {
        Ok(()) => {
            println!("result saved {}", path.display());
            StatusCode::NO_CONTENT
        }
        Err(e) => {
            eprintln!("result {}: {e}", path.display());
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}
