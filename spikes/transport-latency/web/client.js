"use strict";
// Transport latency spike client. Receives the recorded H.264 clip over WebSocket or
// WebTransport, decodes with WebCodecs (optimizeForLatency), draws each frame as soon as the
// decoder outputs it, and measures frame interval, decode time, age and input echo RTT.
//
// URL parameters:
//   t=ws|wt|wt1    WebSocket, WebTransport one stream per frame, WebTransport one stream for all
//   fps=30|60      clip frame rate          inflight=3  frames sent and not yet acked (0 = no gate)
//   dur=45 warm=3  measured seconds after warm-up seconds          echoHz=20  echo rate
//   echo=same|separate   WebSocket only: echo on the video socket or on its own socket
//   ws=ws://host:port/ws  wt=https://host:port/wt   endpoints (e.g. through the impairment proxies)
//   hw=no-preference|prefer-hardware|prefer-software   name=result-name  auto=1  label=free text

const P = new URLSearchParams(location.search);
const cfg = {
  t: P.get("t") || "ws",
  fps: Number(P.get("fps") || 30),
  inflight: Number(P.get("inflight") ?? 3),
  dur: Number(P.get("dur") || 45),
  warm: Number(P.get("warm") || 3),
  echoHz: Number(P.get("echoHz") || 20),
  echo: P.get("echo") || "same",
  ws: P.get("ws") || `ws://${location.host}/ws`,
  wt: P.get("wt") || `https://${location.hostname}:8741/wt`,
  hw: P.get("hw") || "no-preference",
  name: P.get("name") || "",
  auto: P.get("auto") === "1",
  label: P.get("label") || "",
};

const K = { VIDEO: 1, ECHO_REQ: 2, ECHO_REP: 3, ACK: 4, START: 5, STATS: 6, STATS_REQ: 7 };
const CH = { WT_DATAGRAM: 0, WT_STREAM: 1, WS_SAME: 2, WS_OWN: 3 };
const CH_NAME = ["wt_datagram", "wt_stream", "ws_same_socket", "ws_own_socket"];

const now = () => performance.timeOrigin + performance.now();
const sleep = ms => new Promise(r => setTimeout(r, ms));
const $ = id => document.getElementById(id);
const u32 = (b, at) => new DataView(b.buffer, b.byteOffset, b.byteLength).getUint32(at, true);
const f64 = (b, at) => new DataView(b.buffer, b.byteOffset, b.byteLength).getFloat64(at, true);
const round = (x, d = 1) => (x == null || !isFinite(x) ? null : Math.round(x * 10 ** d) / 10 ** d);

function msg8(kind, value = 0) {
  const b = new Uint8Array(8);
  b[0] = kind;
  new DataView(b.buffer).setUint32(4, value, true);
  return b;
}

function concat(parts, n) {
  const out = new Uint8Array(n);
  let o = 0;
  for (const p of parts) { out.set(p, o); o += p.length; }
  return out;
}

// Bytes from a stream, taken out message by message without re-copying what is buffered.
class ByteQueue {
  constructor() { this.parts = []; this.len = 0; }
  push(u) { this.parts.push(u); this.len += u.length; }
  peek(n) {
    if (this.parts[0].length >= n) return this.parts[0].subarray(0, n);
    const out = new Uint8Array(n);
    let o = 0;
    for (const p of this.parts) {
      const k = Math.min(p.length, n - o);
      out.set(p.subarray(0, k), o);
      o += k;
      if (o === n) break;
    }
    return out;
  }
  take(n) {
    const out = new Uint8Array(n);
    let o = 0;
    while (o < n) {
      const p = this.parts[0];
      const k = Math.min(p.length, n - o);
      out.set(p.subarray(0, k), o);
      o += k;
      if (k === p.length) this.parts.shift(); else this.parts[0] = p.subarray(k);
    }
    this.len -= n;
    return out;
  }
}

const S = {
  info: null, clip: null, transport: null, decoder: null, ctx: null, sized: false,
  frames: [], pending: new Map(), nextSeq: 0,
  echoes: [], echoSent: [],
  decErrors: 0, lastError: "", streamErrors: 0, skippedNoKey: 0, closed: "",
  startT: 0, endT: 0, serverStats: null, statsWaiter: null,
};

// ---- receive path ----

function onFrame(m, arr) {
  const seq = u32(m, 4);
  const rec = { seq, key: (m[1] & 1) === 1, size: m.length, send: f64(m, 8), arr, ready: 0, dec: 0, out: 0 };
  S.frames[seq] = rec;
  S.pending.set(seq, m.subarray(16));
  // Decode strictly in order: with one stream per frame, a later frame can complete first.
  while (S.pending.has(S.nextSeq)) {
    const s = S.nextSeq++;
    const data = S.pending.get(s);
    S.pending.delete(s);
    S.frames[s].ready = now();
    decode(S.frames[s], data);
  }
}

function makeDecoder() {
  S.decoder = new VideoDecoder({
    output: onOutput,
    error: e => { S.decErrors++; S.lastError = String(e); },
  });
  S.decoder.configure({ codec: S.clip.codec, optimizeForLatency: true, hardwareAcceleration: cfg.hw });
}

function decode(rec, data) {
  if (!S.decoder || S.decoder.state === "closed") {
    if (!rec.key) {
      // A failed decoder waits for the next keyframe; the skipped frame is still acknowledged.
      S.skippedNoKey++;
      S.transport.ack(rec.seq);
      return;
    }
    makeDecoder();
  }
  rec.dec = now();
  S.decoder.decode(new EncodedVideoChunk({ type: rec.key ? "key" : "delta", timestamp: rec.seq * 1000, data }));
}

function onOutput(frame) {
  const t = now();
  const seq = Math.round(frame.timestamp / 1000);
  const canvas = $("screen");
  if (!S.sized) {
    canvas.width = frame.displayWidth;
    canvas.height = frame.displayHeight;
    S.sized = true;
  }
  S.ctx.drawImage(frame, 0, 0);
  frame.close();
  const rec = S.frames[seq];
  if (rec) rec.out = t;
  S.transport.ack(seq);
}

function onEcho(m, t1) {
  S.echoes.push({ chan: m[1], id: u32(m, 4), t0: f64(m, 8), srv: f64(m, 16), t1 });
}

function onStats(m) {
  const n = u32(m, 4);
  try { S.serverStats = JSON.parse(new TextDecoder().decode(m.subarray(8, 8 + n))); } catch { S.serverStats = null; }
  if (S.statsWaiter) S.statsWaiter();
}

function sendEcho(chan, id, send) {
  const b = new Uint8Array(16);
  const d = new DataView(b.buffer);
  const t0 = now();
  b[0] = K.ECHO_REQ;
  b[1] = chan;
  d.setUint32(4, id, true);
  d.setFloat64(8, t0, true);
  S.echoSent.push([chan, id, t0]);
  send(b);
}

// ---- WebSocket ----

function openWS(url) {
  const ws = new WebSocket(url);
  ws.binaryType = "arraybuffer";
  return new Promise((resolve, reject) => {
    ws.onopen = () => resolve(ws);
    ws.onerror = () => reject(new Error("websocket failed: " + url));
  });
}

async function connectWS() {
  const q = `fps=${cfg.fps}&inflight=${cfg.inflight}`;
  const own = cfg.echo === "separate";
  const ws = await openWS(`${cfg.ws}?${q}`);
  const ews = own ? await openWS(`${cfg.ws}?${q}&role=echo`) : ws;
  const onmessage = e => {
    const t = now();
    const m = new Uint8Array(e.data);
    if (m[0] === K.VIDEO) onFrame(m, t);
    else if (m[0] === K.ECHO_REP) onEcho(m, t);
    else if (m[0] === K.STATS) onStats(m);
  };
  ws.onmessage = onmessage;
  if (own) ews.onmessage = onmessage;
  ws.onclose = () => { S.closed = S.closed || "websocket closed"; };
  const chan = own ? CH.WS_OWN : CH.WS_SAME;
  return {
    ack: seq => ws.send(msg8(K.ACK, seq)),
    echo: id => sendEcho(chan, id, m => ews.send(m)),
    start: () => ws.send(msg8(K.START)),
    stats: () => ws.send(msg8(K.STATS_REQ)),
    close: () => { ws.close(); if (own) ews.close(); },
  };
}

// ---- WebTransport ----

async function readFramed(readable, lenOf, onMsg) {
  const r = readable.getReader();
  const q = new ByteQueue();
  try {
    for (;;) {
      const { value, done } = await r.read();
      if (done) break;
      const t = now();
      q.push(value);
      for (;;) {
        const n = lenOf(q);
        if (n < 0 || q.len < n) break;
        onMsg(q.take(n), t);
      }
    }
  } catch (e) {
    S.closed = S.closed || "stream ended: " + e;
  }
}

function ctlLen(q) {
  if (q.len < 1) return -1;
  const kind = q.peek(1)[0];
  if (kind === K.ECHO_REP) return 24;
  if (kind === K.STATS) return q.len < 8 ? -1 : 8 + u32(q.peek(8), 4);
  throw new Error("unknown control message " + kind);
}

const singleLen = q => (q.len < 4 ? -1 : 4 + u32(q.peek(4), 0));

async function readWhole(stream) {
  const r = stream.getReader();
  const parts = [];
  let n = 0;
  try {
    for (;;) {
      const { value, done } = await r.read();
      if (done) break;
      parts.push(value);
      n += value.length;
    }
  } catch {
    S.streamErrors++;
    return;
  }
  onFrame(concat(parts, n), now());
}

async function readStreams(incoming, single) {
  const r = incoming.getReader();
  for (;;) {
    let stream;
    try {
      const x = await r.read();
      if (x.done) return;
      stream = x.value;
    } catch {
      return;
    }
    if (single) readFramed(stream, singleLen, (m, t) => onFrame(m.subarray(4), t));
    else readWhole(stream);
  }
}

async function readDatagrams(readable) {
  const r = readable.getReader();
  try {
    for (;;) {
      const { value, done } = await r.read();
      if (done) return;
      if (value[0] === K.ECHO_REP) onEcho(value, now());
    }
  } catch { /* session closed */ }
}

async function connectWT(single) {
  const opts = {};
  if (S.info.cert_hash) {
    opts.serverCertificateHashes = [{ algorithm: "sha-256", value: new Uint8Array(S.info.cert_hash) }];
  }
  const wt = new WebTransport(`${cfg.wt}?fps=${cfg.fps}&inflight=${cfg.inflight}&mode=${single ? "single" : "streams"}`, opts);
  await wt.ready;
  wt.closed.then(() => { S.closed = S.closed || "webtransport closed"; }, e => { S.closed = S.closed || "webtransport closed: " + e; });
  const bidi = await wt.createBidirectionalStream();
  const bw = bidi.writable.getWriter();
  const dw = wt.datagrams.writable.getWriter();
  readFramed(bidi.readable, ctlLen, (m, t) => {
    if (m[0] === K.ECHO_REP) onEcho(m, t);
    else if (m[0] === K.STATS) onStats(m);
  });
  readDatagrams(wt.datagrams.readable);
  readStreams(wt.incomingUnidirectionalStreams, single);
  const ignore = () => {};
  return {
    ack: seq => { dw.write(msg8(K.ACK, seq)).catch(ignore); },
    echo: id => {
      sendEcho(CH.WT_DATAGRAM, id, m => dw.write(m).catch(ignore));
      sendEcho(CH.WT_STREAM, id, m => bw.write(m).catch(ignore));
    },
    start: () => { bw.write(msg8(K.START)).catch(ignore); },
    stats: () => { bw.write(msg8(K.STATS_REQ)).catch(ignore); },
    close: () => { try { wt.close(); } catch { /* already closed */ } },
  };
}

// ---- statistics ----

function pct(sorted, p) {
  if (!sorted.length) return null;
  return sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1))];
}

function dist(a) {
  const s = [...a].sort((x, y) => x - y);
  return { n: s.length, p50: round(pct(s, 50)), p95: round(pct(s, 95)), p99: round(pct(s, 99)), max: round(s[s.length - 1]) };
}

// Intervals covering the whole window, including the gaps before the first and after the last event.
function intervals(times, w0, w1) {
  const t = times.filter(x => x >= w0 && x <= w1).sort((a, b) => a - b);
  if (!t.length) return [w1 - w0];
  const out = [t[0] - w0];
  for (let i = 1; i < t.length; i++) out.push(t[i] - t[i - 1]);
  out.push(w1 - t[t.length - 1]);
  return out;
}

function stalls(iv) {
  return {
    over_100ms: iv.filter(x => x > 100).length,
    over_300ms: iv.filter(x => x > 300).length,
    frozen_ms: round(iv.filter(x => x > 100).reduce((a, b) => a + b, 0), 0),
  };
}

function summarize() {
  const w0 = S.startT + cfg.warm * 1000;
  const w1 = S.endT;
  const secs = (w1 - w0) / 1000;
  // Clock offset (server - client) from the echo with the smallest round trip.
  let best = null;
  for (const e of S.echoes) if (!best || e.t1 - e.t0 < best.t1 - best.t0) best = e;
  const offset = best ? best.srv - (best.t0 + best.t1) / 2 : 0;
  const frames = S.frames.filter(Boolean);
  const shown = frames.filter(f => f.out >= w0 && f.out <= w1);
  const arrived = frames.filter(f => f.arr >= w0 && f.arr <= w1);
  const present = intervals(frames.map(f => f.out).filter(Boolean), w0, w1);
  const ready = intervals(frames.map(f => f.ready).filter(Boolean), w0, w1);
  const echo = {};
  for (let c = 0; c < CH_NAME.length; c++) {
    const sent = S.echoSent.filter(([ch, , t0]) => ch === c && t0 >= w0 && t0 <= w1).length;
    if (!sent) continue;
    const got = S.echoes.filter(e => e.chan === c && e.t0 >= w0 && e.t0 <= w1);
    echo[CH_NAME[c]] = { ...dist(got.map(e => e.t1 - e.t0)), sent, lost: sent - got.length };
  }
  return {
    window_s: round(secs, 2),
    clock_offset_ms: round(offset, 2),
    clock_min_rtt_ms: best ? round(best.t1 - best.t0, 2) : null,
    target_fps: cfg.fps,
    delivered_fps: round(shown.length / secs, 2),
    received_kbps: round(arrived.reduce((a, f) => a + f.size, 0) * 8 / secs / 1000, 0),
    present_interval_ms: { ...dist(present), ...stalls(present) },
    ready_interval_ms: { ...dist(ready), ...stalls(ready) },
    decode_ms: dist(shown.filter(f => f.dec).map(f => f.out - f.dec)),
    age_at_arrival_ms: dist(arrived.map(f => f.arr + offset - f.send)),
    age_at_present_ms: dist(shown.map(f => f.out + offset - f.send)),
    echo_rtt_ms: echo,
    decoder_errors: S.decErrors,
    skipped_waiting_for_key: S.skippedNoKey,
    stream_errors: S.streamErrors,
  };
}

function buildResult(error) {
  const t0 = S.startT;
  const rel = x => (x ? round(x - t0, 2) : null);
  return {
    name: resultName(),
    when: new Date().toISOString(),
    cfg,
    ua: navigator.userAgent,
    error: error ? String(error.stack || error) : null,
    closed: S.closed,
    last_decoder_error: S.lastError,
    canvas: S.ctx && S.ctx.getContextAttributes ? S.ctx.getContextAttributes() : null,
    clip: S.clip,
    quic: S.info ? { cc: S.info.quic_cc, mtu: S.info.quic_mtu } : null,
    server: S.serverStats,
    summary: S.endT ? summarize() : null,
    // Times in ms relative to START on the client clock; send is on the server clock, as sent.
    raw_frames_columns: ["seq", "key", "bytes", "send_server_ms", "arrival", "ready", "decode_call", "output"],
    raw_frames: S.frames.filter(Boolean).map(f => [f.seq, f.key ? 1 : 0, f.size, round(f.send, 2), rel(f.arr), rel(f.ready), rel(f.dec), rel(f.out)]),
    raw_echo_columns: ["chan", "id", "sent", "server_ms", "received"],
    raw_echo: S.echoes.map(e => [e.chan, e.id, rel(e.t0), round(e.srv, 2), rel(e.t1)]),
    raw_echo_sent: S.echoSent.map(([c, id, t]) => [c, id, rel(t)]),
  };
}

function resultName() {
  return cfg.name || `${cfg.t}-${cfg.fps}fps${cfg.label ? "-" + cfg.label.replace(/[^A-Za-z0-9_-]/g, "") : ""}-${Date.now()}`;
}

// ---- UI ----

function showStatus() {
  const el = (now() - S.startT) / 1000;
  const shown = S.frames.filter(f => f && f.out).length;
  const last = S.echoes[S.echoes.length - 1];
  $("status").textContent =
    `t=${el.toFixed(1)}s  frames shown ${shown}  next seq ${S.nextSeq}  waiting ${S.pending.size}  ` +
    `decode queue ${S.decoder ? S.decoder.decodeQueueSize : "-"}  last echo ${last ? (last.t1 - last.t0).toFixed(1) : "-"} ms  ` +
    `decoder errors ${S.decErrors}${S.closed ? "  [" + S.closed + "]" : ""}`;
}

function renderSummary(r) {
  const s = r.summary;
  if (!s) { $("summary").textContent = r.error || "no data"; return; }
  const row = (name, d, extra = "") =>
    `<tr><td>${name}</td><td>${d.p50}</td><td>${d.p95}</td><td>${d.p99}</td><td>${d.max}</td><td>${d.n}</td><td>${extra}</td></tr>`;
  const pi = s.present_interval_ms;
  let html = `<table><tr><th>metric (ms)</th><th>p50</th><th>p95</th><th>p99</th><th>max</th><th>n</th><th></th></tr>`;
  html += row("frame interval (shown)", pi, `stalls &gt;100: ${pi.over_100ms}, &gt;300: ${pi.over_300ms}, frozen ${pi.frozen_ms} ms`);
  html += row("frame interval (ready)", s.ready_interval_ms, `&gt;100: ${s.ready_interval_ms.over_100ms}`);
  html += row("decode", s.decode_ms);
  html += row("age at arrival", s.age_at_arrival_ms);
  html += row("age at present", s.age_at_present_ms);
  for (const [k, d] of Object.entries(s.echo_rtt_ms)) html += row(`input echo RTT, ${k}`, d, `lost ${d.lost}/${d.sent}`);
  html += `</table><p>${s.delivered_fps} fps of ${s.target_fps}, ${s.received_kbps} kbps, clock offset ${s.clock_offset_ms} ms ` +
    `(min RTT ${s.clock_min_rtt_ms} ms), decoder errors ${s.decoder_errors}</p>`;
  $("summary").innerHTML = html;
}

async function save(r) {
  const body = JSON.stringify(r);
  $("export").disabled = false;
  $("export").onclick = () => {
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([body], { type: "application/json" }));
    a.download = r.name + ".json";
    a.click();
  };
  try {
    await fetch(`/result?name=${encodeURIComponent(r.name)}`, { method: "POST", body });
  } catch { /* export button still works */ }
}

async function run() {
  $("start").disabled = true;
  try {
    S.info = await (await fetch("/info", { cache: "no-store" })).json();
    S.clip = S.info.clips[String(cfg.fps)];
    if (!S.clip) throw new Error(`no ${cfg.fps} fps clip on the server`);
    if (typeof VideoDecoder === "undefined") throw new Error("WebCodecs VideoDecoder is not available (needs a secure context)");
    const sup = await VideoDecoder.isConfigSupported({ codec: S.clip.codec, optimizeForLatency: true, hardwareAcceleration: cfg.hw });
    if (!sup.supported) throw new Error("H.264 decoder not supported for " + S.clip.codec);
    if (cfg.t !== "ws" && typeof WebTransport === "undefined") throw new Error("WebTransport is not available");
    S.ctx = $("screen").getContext("2d", { desynchronized: true, alpha: false });
    S.transport = cfg.t === "ws" ? await connectWS() : await connectWT(cfg.t === "wt1");
    let id = 0;
    const echoTimer = setInterval(() => S.transport.echo(++id), 1000 / cfg.echoHz);
    await sleep(1000); // idle echoes first: the clock offset comes from the least-loaded sample
    S.startT = now();
    S.transport.start();
    const statusTimer = setInterval(showStatus, 500);
    await sleep((cfg.warm + cfg.dur) * 1000);
    S.endT = now();
    clearInterval(echoTimer);
    await new Promise(resolve => {
      S.statsWaiter = resolve;
      S.transport.stats();
      setTimeout(resolve, 2000);
    });
    await sleep(1000); // late echo replies still count; after this they are lost
    clearInterval(statusTimer);
    showStatus();
    S.transport.close();
    const r = buildResult();
    renderSummary(r);
    await save(r);
    $("status").textContent += "\ndone: " + r.name;
  } catch (e) {
    const r = buildResult(e);
    $("status").textContent = "error: " + (e && e.message ? e.message : e);
    await save(r);
  }
}

$("cfg").textContent = JSON.stringify(cfg);
$("start").onclick = run;
if (cfg.auto) run();
