"""Print the results of a run_matrix.py directory as a Markdown table.

  python report_table.py RESULTS_DIR
"""

import json
import pathlib
import sys

ORDER = {"ws": 0, "ws-own": 1, "wt1": 2, "wt": 3}
LABEL = {
    "ws": "WebSocket (input on video socket)",
    "ws-own": "WebSocket (input on own socket)",
    "wt1": "WebTransport, one stream (HOL)",
    "wt": "WebTransport, stream per frame",
}


def echo_p95(summary: dict, t: str) -> str:
    e = summary.get("echo_rtt_ms") or {}
    if t.startswith("ws"):
        d = e.get("ws_own_socket") or e.get("ws_same_socket") or {}
        return f"{d.get('p95')}"
    s, g = e.get("wt_stream") or {}, e.get("wt_datagram") or {}
    lost = g.get("lost", 0)
    return f"{s.get('p95')} / {g.get('p95')} ({lost} lost)"


def main() -> None:
    d = pathlib.Path(sys.argv[1])
    rows = []
    for f in d.glob("*.json"):
        if f.name.endswith(".proxy.json") or f.name == "pids.json":
            continue
        r = json.loads(f.read_text(encoding="utf-8"))
        c = r["cfg"]
        t = "ws-own" if c["t"] == "ws" and c.get("echo") == "separate" else c["t"]
        proxy_f = d / f"{f.stem}.proxy.json"
        proxy = json.loads(proxy_f.read_text(encoding="utf-8")) if proxy_f.exists() else {}
        loss, rtt = proxy.get("loss_pct"), proxy.get("added_rtt_ms")
        udp = proxy.get("udp") or {}
        sent = (udp.get("up_pkts") or 0) + (udp.get("down_pkts") or 0)
        drops = (udp.get("up_drop") or 0) + (udp.get("down_drop") or 0)
        measured = f"{100 * drops / sent:.2f}" if sent and not t.startswith("ws") else "-"
        rows.append((ORDER.get(t, 9), c["fps"], rtt, loss, t, r, measured))
    rows.sort(key=lambda x: (x[1], x[0], x[2], x[3]))
    # "shown" = decoder output (what the user sees); "ready" = frame complete and next in order
    # (the transport alone, before decode).
    print("| transport | fps | loss % (measured) | +RTT ms | shown interval p50 / p95 / p99 ms | stalls >100 / >300 | "
          "frozen ms | ready interval p95 ms, stalls >100 / >300 | age p95 ms (arrival / shown) | "
          "input RTT p95 ms (reliable / datagram) | fps shown | kbps | decode p95 | QUIC lost pkts |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for _, fps, rtt, loss, t, r, measured in rows:
        s = r.get("summary")
        if not s:
            print(f"| {LABEL.get(t, t)} | {fps} | {loss} | {rtt} | error: {(r.get('error') or '')[:80]} |")
            continue
        pi, ri = s["present_interval_ms"], s["ready_interval_ms"]
        quic = ((r.get("server") or {}).get("quic") or {})
        print(f"| {LABEL.get(t, t)} | {fps} | {loss:g} ({measured}) | {rtt} | {pi['p50']} / {pi['p95']} / {pi['p99']} | "
              f"{pi['over_100ms']} / {pi['over_300ms']} | {pi['frozen_ms']} | "
              f"{ri['p95']}, {ri['over_100ms']} / {ri['over_300ms']} | "
              f"{s['age_at_arrival_ms']['p95']} / {s['age_at_present_ms']['p95']} | "
              f"{echo_p95(s, t)} | {s['delivered_fps']} | {s['received_kbps']} | {s['decode_ms']['p95']} | "
              f"{quic.get('lost_packets', '-')} |")


if __name__ == "__main__":
    main()
