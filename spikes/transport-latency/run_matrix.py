"""Run the transport matrix on this machine: server, impairment proxies and a private headless
Chrome per run, all started and stopped by this script (by PID) and nothing else.

  python run_matrix.py [--exe PATH] [--chrome PATH] [--dur 45] [--fps 30,60] [--only wt,wt1,ws,ws-own]
                       [--loss 0,1,3] [--rtt 0,50,100] [--headed] [--out DIR]

Loss is applied by the UDP proxy to QUIC only. The TCP proxy adds delay only: a relay cannot
drop segments of an end-to-end TCP connection, so WebSocket runs exist only at 0 % loss.
Ports: http 8740, QUIC 8741, TCP proxy 8750, UDP proxy 8751, all on 127.0.0.1.
"""

import argparse
import datetime
import json
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
DEFAULT_EXE = pathlib.Path(r"D:\kelpie-wt-spike-target\release\transport-latency-spike.exe")
DEFAULT_CHROME = pathlib.Path(r"C:\Program Files\Google\Chrome\Application\chrome.exe")
HTTP, WT, TCP_PROXY, UDP_PROXY = 8740, 8741, 8750, 8751


def port_free(port: int, kind: int) -> bool:
    s = socket.socket(socket.AF_INET, kind)
    try:
        s.bind(("127.0.0.1", port))
        return True
    except OSError:
        return False
    finally:
        s.close()


class Proc:
    """A child process stopped by closing its stdin (clean exit), then by PID if it ignores that."""

    def __init__(self, cmd: list[str], log: pathlib.Path):
        self.log = log
        self.fh = open(log, "w", encoding="utf-8")
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=self.fh, stderr=subprocess.STDOUT)

    def stop(self) -> None:
        if self.p.poll() is None:
            try:
                self.p.stdin.close()
            except OSError:
                pass
            try:
                self.p.wait(5)
            except subprocess.TimeoutExpired:
                self.p.terminate()
                self.p.wait(5)
        self.fh.close()

    def last_json(self, prefix: str):
        for line in reversed(self.log.read_text(encoding="utf-8", errors="replace").splitlines()):
            if line.startswith(prefix):
                try:
                    return json.loads(line[len(prefix):].strip())
                except ValueError:
                    return None
        return None


def stop_chrome(p: subprocess.Popen) -> None:
    """Stop our own Chrome by PID: politely, then forcibly. A slow exit never aborts the matrix."""
    for force in (False, True):
        if p.poll() is not None:
            return
        subprocess.run(["taskkill", "/PID", str(p.pid), "/T"] + (["/F"] if force else []), capture_output=True)
        try:
            p.wait(15)
            return
        except subprocess.TimeoutExpired:
            pass
    print(f"  chrome {p.pid} still exiting", flush=True)


def wait_http(url: str, timeout: float) -> None:
    end = time.time() + timeout
    while time.time() < end:
        try:
            urllib.request.urlopen(url, timeout=1).read()
            return
        except OSError:
            time.sleep(0.2)
    sys.exit(f"server did not answer {url}")


def runs(args):
    for fps in args.fps:
        for rtt in args.rtt:
            for loss in args.loss:
                for t in args.only:
                    if t.startswith("ws") and loss:
                        continue
                    yield t, fps, loss, rtt


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--exe", type=pathlib.Path, default=DEFAULT_EXE)
    ap.add_argument("--chrome", type=pathlib.Path, default=DEFAULT_CHROME)
    ap.add_argument("--dur", type=int, default=45)
    ap.add_argument("--warm", type=int, default=3)
    ap.add_argument("--fps", type=lambda s: [int(x) for x in s.split(",")], default=[30, 60])
    ap.add_argument("--loss", type=lambda s: [float(x) for x in s.split(",")], default=[0, 1, 3])
    ap.add_argument("--rtt", type=lambda s: [int(x) for x in s.split(",")], default=[0, 50, 100])
    ap.add_argument("--only", type=lambda s: s.split(","), default=["wt", "wt1", "ws", "ws-own"])
    ap.add_argument("--inflight", type=int, default=3)
    ap.add_argument("--cc", default="cubic")
    ap.add_argument("--headed", action="store_true")
    ap.add_argument("--out", type=pathlib.Path)
    args = ap.parse_args()

    for path in (args.exe, args.chrome):
        if not path.exists():
            sys.exit(f"missing {path}")
    clips = [HERE / "clips" / f"screen-{fps}.h264" for fps in args.fps]
    for c in clips:
        if not c.exists():
            sys.exit(f"missing {c}: run make_clip.py")
    busy = [p for p, k in ((HTTP, socket.SOCK_STREAM), (TCP_PROXY, socket.SOCK_STREAM),
                           (WT, socket.SOCK_DGRAM), (UDP_PROXY, socket.SOCK_DGRAM)) if not port_free(p, k)]
    if busy:
        sys.exit(f"ports in use (not stopping their owners): {busy}")

    out = args.out or HERE / "results" / datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    out.mkdir(parents=True, exist_ok=True)
    exe = str(args.exe)
    server_cmd = [exe, "serve", "--http", f"127.0.0.1:{HTTP}", "--wt", f"127.0.0.1:{WT}",
                  "--results", str(out), "--cc", args.cc, "--exit-on-stdin-eof"]
    for fps, c in zip(args.fps, clips):
        server_cmd += ["--clip", f"{fps}={c}"]
    server = Proc(server_cmd, out / "server.log")
    pids = {"server": server.p.pid}
    (out / "pids.json").write_text(json.dumps(pids))
    try:
        wait_http(f"http://127.0.0.1:{HTTP}/info", 15)
        plan = list(runs(args))
        print(f"{len(plan)} runs, about {len(plan) * (args.dur + args.warm + 8) / 60:.0f} min, results in {out}")
        for i, (t, fps, loss, rtt) in enumerate(plan, 1):
            name = f"{t}-{fps}fps-loss{loss:g}-rtt{rtt}"
            if (out / f"{name}.json").exists():
                continue
            one_way = rtt / 2
            tcp = Proc([exe, "tcp-proxy", "--listen", f"127.0.0.1:{TCP_PROXY}", "--upstream", f"127.0.0.1:{HTTP}",
                        "--delay-ms", str(one_way), "--exit-on-stdin-eof"], out / f"{name}.tcp.log")
            udp = Proc([exe, "udp-proxy", "--listen", f"127.0.0.1:{UDP_PROXY}", "--upstream", f"127.0.0.1:{WT}",
                        "--loss", str(loss), "--delay-ms", str(one_way), "--seed", str(1000 + i),
                        "--exit-on-stdin-eof"], out / f"{name}.udp.log")
            transport = "ws" if t.startswith("ws") else t
            url = (f"http://127.0.0.1:{HTTP}/?t={transport}&fps={fps}&dur={args.dur}&warm={args.warm}"
                   f"&inflight={args.inflight}&ws=ws://127.0.0.1:{TCP_PROXY}/ws&wt=https://127.0.0.1:{UDP_PROXY}/wt"
                   f"&echo={'separate' if t == 'ws-own' else 'same'}&name={name}&auto=1")
            profile = tempfile.mkdtemp(prefix="spike-chrome-")
            flags = [f"--user-data-dir={profile}", "--no-first-run", "--no-default-browser-check",
                     "--disable-extensions", "--disable-sync", "--disable-component-update",
                     "--disable-background-networking", "--disable-background-timer-throttling",
                     "--disable-renderer-backgrounding", "--disable-backgrounding-occluded-windows",
                     "--window-size=1280,900"]
            if not args.headed:
                flags.append("--headless")
            time.sleep(0.5)
            chrome = subprocess.Popen([str(args.chrome), *flags, url],
                                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            pids.update(chrome=chrome.pid, tcp=tcp.p.pid, udp=udp.p.pid)
            (out / "pids.json").write_text(json.dumps(pids))
            print(f"[{i}/{len(plan)}] {name}", flush=True)
            result = out / f"{name}.json"
            try:
                deadline = time.time() + args.warm + args.dur + 40
                while time.time() < deadline and not result.exists():
                    time.sleep(1)
                time.sleep(1)
            finally:
                stop_chrome(chrome)
                tcp.stop()
                udp.stop()
            proxy = {"udp": udp.last_json("udp final"), "tcp": tcp.last_json("tcp final"),
                     "loss_pct": loss, "added_rtt_ms": rtt}
            (out / f"{name}.proxy.json").write_text(json.dumps(proxy))
            for _ in range(5):  # Chrome's helpers can hold the profile for a few seconds after exit
                shutil.rmtree(profile, ignore_errors=True)
                if not os.path.exists(profile):
                    break
                time.sleep(2)
            if not result.exists():
                print(f"  no result for {name}", flush=True)
            else:
                r = json.loads(result.read_text(encoding="utf-8"))
                s = r.get("summary") or {}
                pi = s.get("present_interval_ms") or {}
                print(f"  p95 {pi.get('p95')} ms, >100 {pi.get('over_100ms')}, >300 {pi.get('over_300ms')}, "
                      f"fps {s.get('delivered_fps')}, error {r.get('error')}", flush=True)
    finally:
        server.stop()
        (out / "pids.json").unlink(missing_ok=True)
    print(f"done: python {HERE / 'report_table.py'} {out}")


if __name__ == "__main__":
    main()
