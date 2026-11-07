# Spike: WebSocket (TCP) vs WebTransport (QUIC) for phone screen streaming

Date: matrix run 2026-11-08 01:19–02:28. Branch `spike/webtransport-latency` (worktree `D:\kelpie-wt-spike`), code in `spikes/transport-latency/`. Plan context: research report `researcher-261107-0050-crd-remote-speed-techniques.md` §5, phase 8 (`261024-1205-phone-remote-control/phase-08-desktop-screen-windows.md`).

## 1. Verdict (plain)

**Per the §5.3 decision rule: inconclusive. We need WebSocket measured under real TCP packet loss, which this machine cannot do without installing something** (WSL is not installed, and the owner declined installing it; no Hyper-V or Docker). What these numbers do settle:

1. **QUIC streams did not buy what we expected.** One stream per frame (the planned design) was no better than all frames on one stream: p95 differed by up to ±20 ms in either direction, within run-to-run noise. The single stream has TCP's head-of-line blocking. Per-frame streams can't help because the decoder must take frames in order, so a frame stuck in retransmission holds every later one anyway.
2. **At the rule's test point (1 % loss, +50 ms RTT), WebTransport is under 120 ms p95:** 65 ms at 30 fps and 71 ms at 60 fps. The single-stream variant, our lower bound for WebSocket under loss, is 85 / 65 ms p95, with p99 at 120 / 110 ms. That is far below the 250 ms that would trigger the 6–10 day transport change. Real TCP can only be worse than this lower bound, mainly through Windows' ~300 ms retransmission timeout. How much worse is the unmeasured part.
3. **At 3 % loss and +100 ms, everything stalls: QUIC too, by 210–375 ms p95.** The cause is congestion control (throughput), not head-of-line blocking. The QUIC connection carried only 440–570 kbps against a 1.0–2.4 Mbps clip. The rule's second branch applies here ("if WebTransport is also > 250 ms, the problem is queueing, not HOL: fix the controller").
4. **The biggest measured cost is our own flow-control rule, and it is transport-independent.** "At most 3 frames sent and not yet acknowledged" caps delivery at **22.4 fps (30 fps clip) and 25.6 fps (60 fps clip) at +100 ms RTT, with no loss, on every transport**. At +50 ms it caps the 60 fps clip at 44.5 fps. With the limit removed, WebSocket at +100 ms delivers the full 30 fps (p95 35 ms instead of 68 ms). The limit must scale with RTT × fps. That is cheap, and worth more than the transport change on long links.
5. **Recommendation:** do not start the 6–10 day WebTransport change on HOL grounds. First fix the flow-control limit (scale it with RTT), then do the faithful TCP-loss run (§9). The remaining case for WebTransport is *dropping* late frames rather than waiting for them: unreliable or reset streams plus a recovery keyframe/LTR. That needs the real encoder, and this spike cannot measure it.

## 2. Method

- **Clip** (`make_clip.py`, local ffmpeg 8.1.2 / libx264, nothing downloaded): 1920×1080 dark "IDE" page with a sidebar, two layers of source text, a frame counter and a moving block. The text scrolls at 90 px/s for 8 s, stands still for 5 s, then scrolls at 300 px/s. 20 s, looped. `-tune zerolatency`, High profile, no B-frames, `ref=1`, CRF 20 capped at 1.5 Mbps (30 fps) / 3 Mbps (60 fps), 1 s VBV, one IDR per loop, AUD before every frame. The SPS has `max_num_reorder_frames = 0` (checked with `trace_headers`).
  - 30 fps: 1,030 kbps average, IDR 65 KB, mean delta frame 4.2 KB.
  - 60 fps: 2,414 kbps average, IDR 94 KB.
  - Both IDRs are below the research's 100–300 KB estimate for MF-encoded IDE screens, so this test is gentler on TCP than the real thing.
- **Server** (Rust: axum 0.8 WebSocket, wtransport 0.7.2 on quinn with ring; release build):
  - Pacing: one access unit per tick at 30 or 60 fps, with Kelpie's rule of at most 3 frames sent and not acknowledged as decoded. A tick that can't send is skipped, like dropping a capture.
  - Framing: every frame carries the sequence number and the server send time.
  - Modes:
    - **WS:** video, acks and echo share one socket (Kelpie today). Variant: echo on its own socket.
    - **WT, stream per frame:** one unidirectional stream per frame, older frames first.
    - **WT, one stream:** all frames length-prefixed on one stream. This is TCP-like head-of-line blocking with QUIC loss recovery, used as the lower bound for WebSocket under loss.
    - WT control and echo run on a client bidirectional stream (reliable echo) and on datagrams (unreliable echo plus cumulative acks).
  - QUIC: CUBIC, packets capped at 1232 bytes with no MTU probing (Tailscale's 1280 MTU).
  - Certificate: self-signed ECDSA P-256 valid 10 days, passed via `serverCertificateHashes`. Nothing was installed in the certificate store.
- **Client page** (`web/client.js`):
  - WebCodecs `VideoDecoder` with `optimizeForLatency: true`, Annex B input, in-order decode, each frame drawn in the output callback on a `desynchronized` 2D canvas (confirmed via `getContextAttributes`).
  - Logged per frame: arrival, ready (complete and next in order), decode call, output.
  - Clock offset comes from the minimum-RTT echo sample.
  - Input echo at 20 Hz while video flows.
  - Window: 3 s warm-up then 45 s measured.
  - Frame interval covers the whole window, gaps at both ends included.
- **Impairment** (userspace, no drivers, no system changes): `udp-proxy` drops each datagram with probability p **in each direction** and delays the rest by RTT/2 each way. Measured drop rates were 0.89–1.20 % and 2.70–3.35 %. `tcp-proxy` adds delay only; a relay cannot drop segments of an end-to-end TCP connection. **So WebSocket was run at 0 % loss only.**
- **Browser:** the installed Chrome 156.0.8078.81 in headless mode, launched per run by path with a fresh temporary profile, and stopped by PID. Decode check first: p95 1.5 ms (30 fps) and 1.8 ms (60 fps) headless with software decode on the idle machine, so a visible window and hardware decode were not needed. At the earlier smoke run, with a game loading the machine, decode p95 was 170–280 ms. That run was discarded.
- **Machine:** Windows 10 19045, 4 cores, 8 GB, Intel HD Graphics 530. Load at start (01:19): busiest processes about 11 % CPU, GPU 3D 35 % (single counter sample), no game, no cargo. At the end of the main matrix (02:17): CPU 2.7 %, GPU 3D 4.9 %. At the very end (02:28): CPU 2.1 %, GPU 3D 4.9 %.
- **Matrix:** {WS, WS + own echo socket, WT one stream, WT stream per frame} × {0, 1, 3 % loss (WT only above 0)} × {+0, +50, +100 ms RTT} × {30, 60 fps}: 48 runs, all completed. Plus a separately reported no-frame-limit set (9 runs).

## 3. Results

"Frame interval" is the time between frames shown on screen. "Age" is shown time minus server send time. "Input RTT" is the 20 Hz echo while video flows: for WT, the reliable stream and the datagram channel. The full table (ready interval, arrival age, kbps, decode, QUIC lost packets) comes from `python report_table.py results/matrix-261108`.

### 3.1 30 fps (clip 1.03 Mbps), Kelpie's 3-frame limit

| transport | loss % | +RTT ms | frame interval p50 / p95 / p99 ms | stalls >100 / >300 ms | age p95 ms | input RTT p95 ms | fps shown |
|---|---|---|---|---|---|---|---|
| WS, input on video socket | 0 | 0 | 33.3 / 35.8 / 41.3 | 6 / 0 | 5.9 | 9.6 | 29.69 |
| WS, input on own socket | 0 | 0 | 33.3 / 37.1 / 73.3 | 8 / 1 | 8.7 | 18.2 | 29.31 |
| WT, one stream (WS lower bound) | 0 | 0 | 33.3 / 35.8 / 41.1 | 3 / 0 | 5.1 | 10.4 stream / 10.4 dgram | 29.71 |
| WT, stream per frame | 0 | 0 | 33.3 / 35.8 / 46.9 | 0 / 0 | 5.9 | 9.8 stream / 9.6 dgram | 29.91 |
| WS, input on video socket | 0 | 50 | 33.3 / 36.1 / 44.8 | 2 / 0 | 31.2 | 58.6 | 29.82 |
| WS, input on own socket | 0 | 50 | 33.3 / 35.6 / 39 | 0 / 0 | 29.7 | 56.3 | 29.93 |
| WT, one stream (WS lower bound) | 0 | 50 | 33.3 / 36.8 / 41.4 | 0 / 0 | 31.1 | 59.3 stream / 59 dgram | 29.93 |
| WT, stream per frame | 0 | 50 | 33.4 / 36.5 / 62.9 | 8 / 0 | 32.5 | 62.1 stream / 61.3 dgram | 29.44 |
| WS, input on video socket | 0 | 100 | 34.1 / 67.9 / 69.2 | 0 / 0 | 53.8 | 105.7 | 22.44 |
| WS, input on own socket | 0 | 100 | 34 / 67.8 / 68.9 | 1 / 0 | 54.2 | 106.5 | 22.46 |
| WT, one stream (WS lower bound) | 0 | 100 | 34.2 / 68 / 69 | 0 / 0 | 54.1 | 106 stream / 106 dgram | 22.44 |
| WT, stream per frame | 0 | 100 | 34.2 / 68.1 / 71 | 0 / 0 | 55 | 106.5 stream / 106.3 dgram | 22.44 |
| WT, one stream (WS lower bound) | 1 | 0 | 33.3 / 46.8 / 118.5 | 17 / 4 | 18.2 | 362.3 stream / 399.2 dgram ¹ | 26.71 |
| WT, stream per frame | 1 | 0 | 33.2 / 39.5 / 70.3 | 10 / 0 | 13.1 | 28.6 stream / 20.6 dgram | 29.17 |
| **WT, one stream (WS lower bound)** | **1** | **50** | **33.4 / 84.9 / 120** | **35 / 2** | 99.7 | 95.2 stream / 84.9 dgram | 26.64 |
| **WT, stream per frame** | **1** | **50** | **33.4 / 64.9 / 117.2** | **20 / 1** | 90.2 | 88.6 stream / 81.2 dgram | 27.53 |
| WT, one stream (WS lower bound) | 1 | 100 | 37.7 / 121.3 / 228 | 99 / 4 | 198 | 181 stream / 150.5 dgram | 18.29 |
| WT, stream per frame | 1 | 100 | 37.8 / 121.3 / 221.1 | 108 / 3 | 201.6 | 206.2 stream / 157.1 dgram | 18 |
| WT, one stream (WS lower bound) | 3 | 0 | 33.4 / 48.3 / 71.7 | 3 / 0 | 22.5 | 29.5 stream / 14.8 dgram | 29.57 |
| WT, stream per frame | 3 | 0 | 33.2 / 43.9 / 69.9 | 5 / 0 | 18.6 | 22.3 stream / 12.8 dgram | 29.62 |
| WT, one stream (WS lower bound) | 3 | 50 | 34.5 / 115.8 / 169.4 | 84 / 1 | 171.6 | 138 stream / 100.8 dgram | 22.42 |
| WT, stream per frame | 3 | 50 | 33.9 / 116.8 / 160.6 | 71 / 1 | 147.8 | 128.3 stream / 100.5 dgram | 23.11 |
| WT, one stream (WS lower bound) | 3 | 100 | 65.9 / 212.6 / 313.5 | 191 / 7 | 329.2 | 253.1 stream / 179 dgram | 13.02 |
| WT, stream per frame | 3 | 100 | 58.3 / 232.1 / 313.7 | 199 / 7 | 335.8 | 257.5 stream / 183.4 dgram | 13.06 |

¹ One whole-connection pause about 17 s into the run: both echo channels took 1.5–1.9 s at once. Not head-of-line blocking (the datagrams were stuck too). Unexplained; see §10.

### 3.2 60 fps (clip 2.41 Mbps), Kelpie's 3-frame limit

| transport | loss % | +RTT ms | frame interval p50 / p95 / p99 ms | stalls >100 / >300 ms | age p95 ms | input RTT p95 ms | fps shown |
|---|---|---|---|---|---|---|---|
| WS, input on video socket | 0 | 0 | 16.7 / 18.7 / 19.8 | 1 / 0 | 4.7 | 6.6 | 59.62 |
| WS, input on own socket | 0 | 0 | 16.7 / 18.6 / 19.8 | 0 / 0 | 4 | 7.6 | 59.68 |
| WT, one stream (WS lower bound) | 0 | 0 | 16.7 / 18.7 / 20.2 | 0 / 0 | 3.8 | 8.3 stream / 8.2 dgram | 59.75 |
| WT, stream per frame | 0 | 0 | 16.7 / 18.5 / 19.6 | 0 / 0 | 4.3 | 8.4 stream / 8.5 dgram | 59.59 |
| WS, input on video socket | 0 | 50 | 17.6 / 34.9 / 38.7 | 1 / 1 | 29.6 | 56.9 | 43.9 |
| WS, input on own socket | 0 | 50 | 17.5 / 34.6 / 35.5 | 0 / 0 | 28.7 | 55.5 | 44.88 |
| WT, one stream (WS lower bound) | 0 | 50 | 17.7 / 35 / 36.8 | 0 / 0 | 29.6 | 57.7 stream / 57.6 dgram | 44.66 |
| WT, stream per frame | 0 | 50 | 17.6 / 34.8 / 37 | 1 / 0 | 30.7 | 58.1 stream / 57.8 dgram | 44.53 |
| WS, input on video socket | 0 | 100 | 48.9 / 82.8 / 84.6 | 1 / 0 | 53.6 | 105.2 | 25.67 |
| WS, input on own socket | 0 | 100 | 49 / 82.7 / 84.5 | 0 / 0 | 54.1 | 105.5 | 25.67 |
| WT, one stream (WS lower bound) | 0 | 100 | 33.4 / 67.8 / 69.1 | 2 / 0 | 53.8 | 105.6 stream / 105.5 dgram | 25.62 |
| WT, stream per frame | 0 | 100 | 33.5 / 67.5 / 69 | 1 / 0 | 54.4 | 105.6 stream / 105.5 dgram | 25.62 |
| WT, one stream (WS lower bound) | 1 | 0 | 16.7 / 21 / 34.4 | 0 / 0 | 8.8 | 11.9 stream / 9.9 dgram | 59.68 |
| WT, stream per frame | 1 | 0 | 16.7 / 20.3 / 34.1 | 0 / 0 | 8 | 10.4 stream / 9.2 dgram | 59.55 |
| **WT, one stream (WS lower bound)** | **1** | **50** | **23.5 / 64.8 / 109.5** | **31 / 0** | 106.4 | 93.6 stream / 81.8 dgram | 34.31 |
| **WT, stream per frame** | **1** | **50** | **23.9 / 71.2 / 122** | **43 / 1** | 111.4 | 94.9 stream / 86.9 dgram | 33.33 |
| WT, one stream (WS lower bound) | 1 | 100 | 32 / 108.2 / 209.2 | 87 / 2 | 173.8 | 177.1 stream / 155.2 dgram | 20.47 |
| WT, stream per frame | 1 | 100 | 35.8 / 110.5 / 196.5 | 93 / 0 | 169.5 | 177.7 stream / 159.6 dgram | 20.31 |
| WT, one stream (WS lower bound) | 3 | 0 | 16.5 / 29.4 / 38 | 0 / 0 | 19.4 | 18.7 stream / 10.2 dgram | 59.53 |
| WT, stream per frame | 3 | 0 | 16.6 / 29.8 / 39.9 | 3 / 0 | 21.8 | 19.5 stream / 10.1 dgram | 59.03 |
| WT, one stream (WS lower bound) | 3 | 50 | 33.8 / 111.8 / 178 | 106 / 0 | 194.4 | 143.3 stream / 106.1 dgram | 24.18 |
| WT, stream per frame | 3 | 50 | 32.8 / 109.5 / 160.2 | 99 / 0 | 180.1 | 135.2 stream / 103.7 dgram | 25.49 |
| WT, one stream (WS lower bound) | 3 | 100 | 100.1 / 234.7 / 335.1 | 247 / 9 | 476.5 | 301.2 stream / 200.7 dgram | 10.93 |
| WT, stream per frame | 3 | 100 | 97.4 / 375.6 / 480.1 | 210 / 35 | 551.8 | 254.7 stream / 200.8 dgram | 9.67 ² |

² This run also had a decoder p95 of 283 ms, against 1–3 ms in every other run, so part of its tail is decoder-side.

### 3.3 Separate set: no frame limit (`inflight=0`), 30 fps

Shows what the 3-frame limit costs and what it protects against. **Not Kelpie's design; read apart from §3.1.**

| transport | loss % | +RTT ms | frame interval p50 / p95 / p99 ms | stalls >100 / >300 ms | age p95 ms | input RTT p95 ms | fps shown |
|---|---|---|---|---|---|---|---|
| WS, input on video socket | 0 | 100 | 33.3 / 35.3 / 36.3 | 0 / 0 | 53.6 | 105.3 | 30 |
| WT, one stream (WS lower bound) | 1 | 50 | 33.2 / 56.6 / 112.1 | 27 / 2 | 329.9 | 101.8 stream / 92.8 dgram | 30.07 |
| WT, stream per frame | 1 | 50 | 33 / 56.7 / 119.1 | 31 / 0 | 274.4 | 101.6 stream / 90.6 dgram | 30 |
| WT, one stream (WS lower bound) | 1 | 100 | 26.1 / 105.1 / 215.3 | 131 / 4 | 3091 | 206.3 stream / 187.8 dgram | 27.91 |
| WT, stream per frame | 1 | 100 | 4.4 / 104.9 / 303.3 | 143 / 12 | 12699.5 | 223.1 stream / 194.7 dgram | 25.78 |
| WT, one stream (WS lower bound) | 3 | 50 | 29.1 / 108.9 / 173.9 | 119 / 2 | 4453.9 | 160 stream / 110 dgram | 28.84 |
| WT, stream per frame | 3 | 50 | 23.4 / 112.1 / 203.5 | 110 / 2 | 4169.6 | 145.8 stream / 109.3 dgram | 28.42 |
| WT, one stream (WS lower bound) | 3 | 100 | 25.9 / 221.3 / 332.8 | 263 / 8 | 20648.8 | 294.1 stream / 207.7 dgram | 15.46 |
| WT, stream per frame | 3 | 100 | 63.2 / 246.5 / 14639.8 | 42 / 3 | 7324.8 | 255.9 stream / 199.4 dgram | 2.62 |

- With no loss, removing the limit restores 30 fps at +100 ms; the limit alone cost 7.5 fps there.
- Under loss, an unlimited sender queues: age grows to 0.3 s at 1 %/+50 ms and to 3–20 s at 1 %/+100 ms and 3 %. So the frame interval looks fine while the picture is seconds old. The limit is right in kind and wrong in size.
- With no limit, hundreds of concurrent per-frame streams starved the frame the decoder needed next: 2.6 fps shown at 3 %/+100 ms, against 15.5 fps on one stream. Per-frame streams need a bounded number in flight, or a reset of stale frames.

## 4. What is emulated and what is real

- **Real:** Chrome 156's own QUIC/WebTransport and WebSocket stacks, its WebCodecs decoder and canvas path; quinn's QUIC loss recovery and CUBIC; the Windows TCP stack (WebSocket runs); real timers and threads on this PC.
- **Emulated:** all network conditions. Everything ran over loopback on one PC.
  - QUIC loss and delay are faithful: real datagrams were dropped and delayed by a userspace relay, and QUIC runs in user space at both ends. Loss is random (Bernoulli) and independent per direction. There is no burst loss, no bandwidth cap and no reordering.
  - TCP has delay only, through a relay that terminates TCP on both sides. Each hop's TCP sees loopback RTT, so congestion-window dynamics over a real 100 ms path are not reproduced. With no loss and no bandwidth limit, that matters little.
  - **WebSocket under loss: not measured.** The one-QUIC-stream variant stands in as a lower bound: the same head-of-line blocking, but QUIC's faster loss recovery (RTT-based probe timeout, no ~300 ms minimum RTO).
- **No real phone, real Wi-Fi, cellular or Tailscale numbers.** Real-phone runs need the owner (§8).
- The decoder is Chrome's software H.264 decoder in headless mode on a desktop CPU (decode p95 ≤ 3 ms). A phone's hardware decoder and display path will differ.

## 5. Findings in detail

1. **No loss: all four transports are the same**, within 1–2 ms p95, at +0 and +50 ms. Sharing the video socket did not delay the echo: the 3-frame limit keeps the send queue tiny. The input-on-own-socket variant was no better. At +100 ms all four deliver the same fps, the frame limit's cap. One exception: at 60 fps WebSocket's frame interval p95 is 83 ms against WebTransport's 68 ms, because WebSocket frames arrive in bursts of three per round trip (p50 49 vs 33 ms).
2. **Per-frame streams vs one stream:** no consistent winner. Differences went both ways:
   - 30 fps, 1 %/+50 ms: per-frame 65 vs one stream 85 ms p95.
   - 60 fps, 1 %/+50 ms: 71 vs 65.
   - 3 %: within ±3 ms, except the 60 fps 3 %/+100 ms outlier (²).

   Reason: H.264 decodes in order, so a lost packet in frame n holds frames n+1… whichever stream they came on. The 3-frame limit then stops the sender, because acknowledgements come only after decoding. Per-frame streams pay only if late frames are *dropped*: stream reset, then a recovery IDR, LTR reference or intra refresh. That is a design change with an encoder in the loop.
3. **Loss plus RTT is a throughput problem first.**
   - At 3 % loss the connection fell below the clip bitrate on both QUIC variants: 745–960 kbps at +50 ms and 440–570 kbps at +100 ms, against 1,030 / 2,414 kbps.
   - This matches the Mathis-type ceiling the research predicted for TCP: loss-based CUBIC has it too. WebTransport does not remove it.
   - The research model predicted ~85–120 ms stalls at 1 %/+50 ms for TCP with fast retransmit. The one-stream measurement (85 ms p95, p99 120 ms) sits at the bottom of that range.
4. **Input RTT under load ≈ added RTT + 5–10 ms with no loss.** Under loss it rises to RTT + 30–100 ms on the reliable stream. The datagram echo is 7–100 ms faster at p95 than the reliable-stream echo (most at 3 % loss) but loses ~2p of messages. That favours datagrams for pointer *moves* (latest wins) and a reliable lane for clicks and keys, as planned.
5. **Frame-limit cap:** fps shown ≈ 3 / (RTT + one frame + decode). At +50 ms the 60 fps clip was capped at 44.5 fps; at +100 ms, 22.4 / 25.6 fps. This hits LAN-to-cellular links regardless of transport.
6. **The 0 %-loss runs still show a few 100–200 ms gaps on loopback.** Examples: WS 6 at +0 ms, WT per-frame 8 at +50 ms. The server sent on time and decode was fast; the frames reached the page late. Most likely the renderer's main thread pausing (headless Chrome, all processes on 4 cores). Treat ±5 such stalls per 45 s run as the noise floor.

## 6. §5.3 decision rule

| Clause | Measured | Result |
|---|---|---|
| WS p95 frame interval at 1 % / +40–50 ms > 250 ms | Not measured; lower bound 85 ms (30 fps) / 65 ms (60 fps), p99 120 / 110 ms | Unknown: true TCP ≥ lower bound |
| …or WS p99 gaps > 500 ms | Lower bound p99 120 / 110 ms; max gap in those runs < 500 ms | Unknown, likely not |
| …or WS throughput < bitrate at 3 % | QUIC itself is below bitrate at 3 % with +50/+100 ms (745 / 440 kbps vs 1,030) | Yes for QUIC as well, so not a TCP-only reason |
| …while WebTransport < 120 ms p95 (1 %) | 65 ms (30 fps) / 71 ms (60 fps) | Yes |
| If WebTransport also > 250 ms: queueing, fix the controller first | 3 %/+100 ms: 232 ms (30 fps), 376 ms (60 fps) | Yes at 3 %/+100 ms: controller/throughput problem |
| If WS < 120 ms p95 at 1 % on real networks: structural change optional | Needs the faithful WS run and the owner's networks | Open |

**Verdict: inconclusive. We need WebSocket p95 at 1 % / +40–50 ms under real TCP loss, plus the owner's real loss/RTT.** Measured so far, head-of-line blocking accounts for ≤ 20 ms p95 at 1 %, and WebTransport with reliable per-frame streams did not beat a single stream. Nothing here justifies the 6–10 day change on HOL grounds. The frame-limit fix is justified now, on any transport.

## 7. Browser support

Source: MDN browser-compat-data, caniuse, MDN `WebTransport()` page, checked 2026-11-07. [V] means read in a primary source; [U] means unverified.
- **Chrome Android:** WebTransport since 97 (BCD lists it as mirroring desktop), `serverCertificateHashes` since 100. caniuse's "157" for Chrome Android appears to be a data error; check it on a device [U]. The `congestionControl` constructor hint is not shipped in Chrome (BCD false, chromestatus "Proposed", target 159) [V]. Chrome's "Local network access restrictions for WebTransport" (chromestatus, target 147) may prompt for LAN or loopback targets on newer versions [U for its effect]. This test was same-machine loopback and saw no prompt.
- **iOS / Safari:** WebTransport, `serverCertificateHashes` and datagrams from **26.4** per BCD and caniuse [V there]. No Apple release note confirming it was found [U]. WebCodecs `VideoDecoder` from 16.4 (BCD). Below 26.4, iOS has no WebTransport, so a WebSocket fallback stays mandatory.
- **`serverCertificateHashes` rules** (MDN): X.509v3, ECDSA P-256, `sha-256`, validity under 2 weeks and current. The spike's 10-day P-256 certificate worked against `127.0.0.1` in Chrome 156 [V, this run].

## 8. Real-phone run (needs the owner; no credentials involved)

1. On the PC, from `D:\kelpie-wt-spike\spikes\transport-latency`:
   ```
   D:\kelpie-wt-spike-target\release\transport-latency-spike.exe serve --clip 30=clips\screen-30.h264 --clip 60=clips\screen-60.h264 --http 0.0.0.0:8740 --wt 0.0.0.0:8741 --san <PC LAN or Tailscale IP>
   ```
   On first start Windows Firewall may ask to allow the program on private networks. That is the owner's decision; the spike never changed firewall rules.
2. On the Android phone in Chrome, open `chrome://flags/#unsafely-treat-insecure-origin-as-secure`, add `http://<IP>:8740`, and relaunch. WebCodecs and WebTransport need a secure context. Remove the flag afterwards.
3. Open `http://<IP>:8740/?t=wt&fps=30&dur=60&label=wifi`, then the same URL with `t=ws`, then `t=wt1`. Alternate them on the same network a few times. Run once on home Wi-Fi, once on 4G/5G over Tailscale (`<IP>` = the PC's 100.x address), and ideally on the worst real network. Results are saved on the PC under `results/` and can be exported from the page.
4. To add controlled loss on top of a real link, run `udp-proxy --listen 0.0.0.0:8751 --upstream 127.0.0.1:8741 --loss 1 --delay-ms 0` and pass `&wt=https://<IP>:8751/wt`. This affects QUIC only.
5. **iOS 26.4+:** there is no insecure-origin flag, so the page must be HTTPS. Two options:
   - Serve the page through the existing `tailscale serve --https` for port 8740.
   - Run `tailscale cert --cert-file … --key-file …` into the spike folder, pass `--wt-cert/--wt-key`, and use `wt=https://<machine>.<tailnet>.ts.net:8741/wt`.

   Not done in this spike; a real-phone run needs the owner present.

## 9. What the daemon would need for WebTransport

- **QUIC listener in `kelpied`** next to the existing WebSocket listener: wtransport (or quinn plus h3). Pure Rust with ring: **it built on this MSVC machine with no cmake and no NASM** (release build from scratch: 27m 51s with `CARGO_BUILD_JOBS=1`). It binds UDP on the tailnet or LAN address. Keep packets at about 1232 bytes for Tailscale's 1280 MTU.
- **Certificate options:**
  - **Self-signed plus `serverCertificateHashes`:** rotate a P-256 certificate every ≤ 13 days and send its hash over the already-authenticated Noise link. This needs no public certificate and works for LAN IPs and tailnet IPs alike. It's the best fit for Kelpie, since the hash arrives over a channel the phone already trusts.
  - **`tailscale cert`:** writes an ordinary Let's Encrypt cert and key (PEM, 90 days) for `<machine>.<tailnet>.ts.net`, usable by any TLS server including our own HTTP/3 listener (Tailscale docs and `tailscale cert --help` [V]; not run here). Caveats: files written by `tailscale cert` are not renewed by tailscaled, so the daemon must re-run it (`--min-validity`); certificates appear in public CT logs (already accepted by the owner); and it works only on the tailnet name, not LAN IPs.
- **`tailscale serve` cannot front it:** its flags are `--http`, `--https`, `--tcp` and `--tls-terminated-tcp` only [V, `tailscale serve --help` on 1.98.10, and Tailscale docs]. It has no UDP and no HTTP/3, so the daemon must bind UDP itself.
- **Protocol work:** keep the existing framing, acks and Noise inside. Negotiate by capability, with WebSocket as the fallback (iOS < 26.4, UDP blocked). Bound streams in flight. Drop or reset stale frames only together with a recovery keyframe/LTR (§5 item 2).

## 10. Reproduce

```
cd D:\kelpie-wt-spike\spikes\transport-latency
python make_clip.py
set CARGO_BUILD_JOBS=1 & set CARGO_INCREMENTAL=0 & set CARGO_TARGET_DIR=D:\kelpie-wt-spike-target
cargo build --release
python run_matrix.py --dur 45                      # 48 runs, ~50 min, headless Chrome, ports 8740/8741/8750/8751
python run_matrix.py --inflight 0 --fps 30 --loss 1,3 --rtt 50,100 --only wt,wt1 --out results\nogate
python report_table.py results\<dir>
```
Results of this run: `D:\kelpie-wt-spike\spikes\transport-latency\results\matrix-261108` and `...\matrix-261108-nogate` (per-run JSON with raw per-frame and per-echo samples, proxy counters, server and QUIC stats; not committed).

## Unresolved questions

1. **WebSocket under real TCP loss at 1 %/+40–50 ms:** needs a Linux `tc netem` path (a Linux box as gateway, or WSL with the owner's approval) or a same-network phone A/B on the owner's lossy networks. This is the one number that decides §5.3.
2. **The owner's real networks:** loss %, RTT, burstiness (Wi-Fi roaming, 4G handover). The matrix used random loss, which understates bursts.
3. **Flow control:** what limit should replace "3 frames"? Candidates: a time budget (bytes in flight ≤ rate × (RTT + ~50 ms)) or frames ≥ ceil(fps × RTT) + 2, with the bandwidth controller still bounding age. Needs a run with the real controller.
4. **Is dropping late frames worth it?** Stream reset plus a recovery keyframe/LTR on QUIC, the only place per-frame streams could pay off. Needs the MF encoder and LTR support per GPU vendor.
5. **Unexplained pauses:** what caused the one 1.5–1.9 s whole-connection pause (§3.1 ¹), the 60 fps decoder outlier (²), and the 100–200 ms main-thread gaps on loopback? A headed or phone run would show whether they are headless-Chrome artefacts.
6. **Windows 10 19045 TCP behaviour:** TLP/RACK and the effective minimum RTO for the daemon's sockets. This sets how far real WebSocket sits above the one-stream lower bound.
7. Chrome Android's real WebTransport version and Local Network Access prompt behaviour for LAN and tailnet IPs; Safari 26.4 `serverCertificateHashes` on a device.
8. BBR (quinn `--cc bbr`) vs CUBIC at 3 % loss: not run. It might lift the throughput ceiling that dominated the 3 % cells.
