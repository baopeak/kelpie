use super::*;

// ---------- HTTP ----------

// The phone client (app/phone, built by `pnpm build:phone`), embedded by build.rs as `PHONE_ASSETS`.
include!(concat!(env!("OUT_DIR"), "/phone_assets.rs"));

/// The embedded file for a request path: `/` is the page; anything else must be a file of the bundle.
pub(super) fn phone_asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    let path = if path == "/" { "/index.html" } else { path };
    PHONE_ASSETS.iter().find(|(p, _, _)| *p == path).map(|(_, ty, body)| (*ty, *body))
}

/// `relay`: what the page may connect to besides itself, the relay while it is on (`Mobile::relay_connect_src`) and nothing else.
pub(super) fn secure_headers(mut r: Response, relay: Option<&str>) -> Response {
    const ONLY_SELF: &str = "default-src 'self'; connect-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; style-src 'self'; script-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
    let h = r.headers_mut();
    let csp = relay.and_then(|relay| HeaderValue::from_str(&ONLY_SELF.replace("connect-src 'self'", &format!("connect-src 'self' {relay}"))).ok());
    h.insert(header::CONTENT_SECURITY_POLICY, csp.unwrap_or(HeaderValue::from_static(ONLY_SELF)));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    r
}

pub(super) async fn page(State(daemon): State<Arc<Daemon>>, method: axum::http::Method, uri: axum::http::Uri) -> Response {
    let relay = daemon.mobile.relay_connect_src();
    if method != axum::http::Method::GET && method != axum::http::Method::HEAD {
        return secure_headers(StatusCode::METHOD_NOT_ALLOWED.into_response(), relay.as_deref());
    }
    let Some((ty, body)) = phone_asset(uri.path()) else {
        return secure_headers(StatusCode::NOT_FOUND.into_response(), relay.as_deref());
    };
    let mut r = secure_headers(([(header::CONTENT_TYPE, ty)], body).into_response(), relay.as_deref());
    // Files under /assets/ carry a hash of their content in their name: the browser may keep them. The page,
    // the service worker and the manifest are asked for again every time.
    if uri.path().starts_with("/assets/") {
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    }
    r
}

/// WebSockets only from the page itself (no cross-site socket hijacking).
pub(super) fn same_origin(headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    match headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()) {
        Some(origin) => origin.split_once("://").is_some_and(|(_, rest)| rest == host),
        None => true, // non-browser clients send no Origin
    }
}

/// `/link`: kelpie-link over a WebSocket (see `link`). A connection whose upgrade carries an `Origin` is a page in a browser.
pub(super) async fn link_socket(State(daemon): State<Arc<Daemon>>, axum::Extension(generation): axum::Extension<Arc<Generation>>, axum::Extension(peer): axum::Extension<Peer>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if generation.is_cancelled() || !daemon.mobile.config.lock().enabled {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ts_origin = daemon.mobile.tailscale_origin();
    let peer = peer.with_headers(&headers, ts_origin.as_deref());
    if !daemon.mobile.upgrade_admitted(&peer) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let browser = headers.contains_key(header::ORIGIN);
    // One Noise message per WebSocket message.
    ws.max_message_size(kelpie_link::MAX_NOISE_MESSAGE + 16).max_frame_size(kelpie_link::MAX_NOISE_MESSAGE + 16).on_upgrade(move |s| link::accept(daemon, link::Carrier::Socket(s), generation, peer, browser))
}

pub(super) fn sessions(daemon: &Daemon) -> Value {
    let priorities = daemon.effective_map();
    json!(daemon
        .list()
        .into_iter()
        .filter(|s| !s.spec.side)
        .map(|s| {
            // The person's boost of it: until when (null: until its turn ends), so the phone shows and ends it.
            let boost = priorities.get(&s.spec.id).filter(|e| e.boosted);
            json!({
                "id": s.spec.id, "name": s.spec.name, "kind": s.spec.kind, "title": s.title, "task": s.spec.task,
                // What a sub-session last said of itself (`needs_user`, `blocked`…): the desktop shows a quiet one that needs the person so.
                "reported": s.spec.report.as_ref().map(|r| r.status.as_str()),
                "status": s.status, "unread": s.unread, "alive": s.alive, "chat": s.chat,
                "project_id": s.spec.project_id, "cwd": s.spec.cwd, "host": s.spec.remote.as_ref().map(|r| r.dest.as_str()), "last_activity": s.last_activity,
                "waiting_since": s.waiting_since, "boosted": boost.is_some(), "boost_until": boost.and_then(|e| e.boost_until),
            })
        })
        .collect::<Vec<_>>())
}

/// Close codes: 4401 the device is not paired (in a session it follows the sealed `{type: "revoked"}`, which is what makes a
/// phone forget its pairing: a close frame proves nothing, anyone on the path can send one); 4408 the connection must
/// be made again, the device stays paired (its permission changed, it fell too far behind, or phone access was turned off);
/// 4409 another connection of this device took over (the page waits until it is looked at again
/// instead of fighting for the slot); 4410 the phone stopped answering heartbeats; 4411 it cannot
/// take what is sent (`slow_consumer`). The last two are for reconnecting. Before a session exists:
/// 4401 this computer does not know the key (the phone keeps it until the person forgets it), 4402 it knows the key and cannot
/// confirm the record now, 4403 the pairing code is not valid, 4429 too many attempts, 4503 the computer is busy (`link`).
pub(super) const NOT_PAIRED: u16 = 4401;
pub(super) const UNCONFIRMED: u16 = 4402;
pub(super) const RECONNECT: u16 = 4408;
pub(super) const REPLACED: u16 = 4409;
pub(super) const SILENT: u16 = 4410;
pub(super) const SLOW_CONSUMER: u16 = 4411;

/// How long a close frame may take to leave: a peer that stopped reading must not keep its
/// connection (and what hangs on it) alive.
pub(super) const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether `fut` finished within `limit`.
#[cfg(test)]
pub(super) async fn within<F: std::future::Future>(limit: Duration, fut: F) -> bool {
    tokio::time::timeout(limit, fut).await.is_ok()
}

