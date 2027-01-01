#!/usr/bin/env python3
"""Messages between sessions arrive in the background: real Claude Code and Codex, an isolated daemon, no model calls.

    python scripts/e2e/silent_mail.py [--kelpied <path>] [--keep]

Needs `claude` and `codex` on PATH and a debug build of kelpied. The agents run with throw-away configuration folders and talk to
a stand-in for the Anthropic and OpenAI APIs in this process, so nothing is sent out and no sign-in is used. Checked: an idle agent
starts a turn with the message, a half-typed draft stays in its prompt, Claude's view stays where the person scrolled to, several
messages in a row all arrive, and the sizes stay small.
"""
import argparse
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
KEY = "sk-ant-stand-in-000000000000000000000000"
REPLY = "\n".join(f"reply line {i}" for i in range(60)) + "\nEND-OF-REPLY"
requests = []


held = []


class Api(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.0"

    def log_message(self, *a):
        pass

    def head(self, kind):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.end_headers()

    def event(self, name, data):
        self.wfile.write(f"event: {name}\ndata: {json.dumps({'type': name, **data})}\n\n".encode())
        self.wfile.flush()

    def do_GET(self):
        self.head("application/json")
        self.wfile.write(b'{"data":[],"models":[]}')

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length", 0) or 0))
        try:
            body = json.loads(raw)
        except ValueError:
            body = {}
        path = self.path.split("?")[0]
        if path.endswith("/messages") and body.get("stream"):
            said = [m for m in body["messages"] if m["role"] == "user"]
            requests.append(("claude", json.dumps(said[-1], ensure_ascii=False)))
            self.head("text/event-stream")
            usage = {"input_tokens": 1, "output_tokens": 1}
            self.event("message_start", {"message": {"id": f"m{time.time()}", "type": "message", "role": "assistant", "model": body.get("model"), "content": [], "stop_reason": None, "stop_sequence": None, "usage": usage}})
            self.event("content_block_start", {"index": 0, "content_block": {"type": "text", "text": ""}})
            self.event("content_block_delta", {"index": 0, "delta": {"type": "text_delta", "text": REPLY}})
            if "MAIL-SLOW" in requests[-1][1] and not held:
                held.append(1)
                try:
                    for _ in range(60):  # held until the person presses Esc
                        time.sleep(0.5)
                        self.event("ping", {})
                except OSError:
                    return
            self.event("content_block_stop", {"index": 0})
            self.event("message_delta", {"delta": {"stop_reason": "end_turn", "stop_sequence": None}, "usage": {"output_tokens": 5}})
            self.event("message_stop", {})
        elif path.endswith("/responses"):
            requests.append(("codex", json.dumps(body.get("input", [None])[-1], ensure_ascii=False)))
            self.head("text/event-stream")
            rid = f"r{time.time()}"
            item = {"type": "message", "id": "i" + rid, "role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": REPLY, "annotations": []}]}
            usage = {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2, "input_tokens_details": None, "output_tokens_details": None}
            self.event("response.created", {"response": {"id": rid}})
            self.event("response.output_item.done", {"output_index": 0, "item": item})
            self.event("response.completed", {"response": {"id": rid, "output": [item], "usage": usage}})
        else:
            self.head("application/json")
            self.wfile.write(b'{"id":"m","type":"message","role":"assistant","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}')


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--kelpied", default=None)
    ap.add_argument("--keep", action="store_true", help="keep the temporary folder")
    ap.add_argument("--rounds", type=int, default=5, help="bursts of messages to Claude (10 passes its limit on quick wakes)")
    args = ap.parse_args()
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT.parent / ".cargo-target"))
    exe = args.kelpied or str(target / "debug" / ("kelpied.exe" if os.name == "nt" else "kelpied"))
    base = Path(tempfile.mkdtemp(prefix="kelpie-silent-mail-"))
    data, proj, claude, codex = (base / n for n in ("data", "proj", "claude", "codex"))
    for d in (data, proj, claude, codex):
        d.mkdir()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Api)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}"
    trusted = {"hasTrustDialogAccepted": True}
    (claude / ".claude.json").write_text(json.dumps({"hasCompletedOnboarding": True, "theme": "dark", "customApiKeyResponses": {"approved": [KEY[-20:]], "rejected": []}, "projects": {str(proj): trusted, proj.as_posix(): trusted}}))
    (claude / "settings.json").write_text(json.dumps({"tui": "fullscreen"}))
    (codex / "config.toml").write_text(f'''model="stand-in"
model_provider="standin"
check_for_update_on_startup=false
sandbox_mode="danger-full-access"
approval_policy="never"
[model_providers.standin]
name="standin"
base_url="{url}/v1"
wire_api="responses"
env_key="STANDIN_KEY"
[projects.'{proj}']
trust_level="trusted"
''')
    for k in [k for k in os.environ if k.startswith(("CLAUDE", "ANTHROPIC", "CODEX", "OPENAI", "KELPIE"))]:
        del os.environ[k]
    endpoint = f"kelpie-silent-mail-{os.getpid()}"
    if os.name != "nt":
        endpoint = str(base / "d.sock")
    # The gate's Codex hooks would have to be trusted in the throw-away folder first.
    os.environ.update(KELPIE_ENDPOINT=endpoint, KELPIE_DATA_DIR=str(data), KELPIE_COMMAND_GATE="0")
    spec = importlib.util.spec_from_file_location("kelpie_call", ROOT / "scripts" / "kelpie-call.py")
    kc = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(kc)
    daemon = subprocess.Popen([exe, "serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    failed = []

    def check(name, ok, detail=""):
        print(("PASS " if ok else "FAIL ") + name + ("" if ok else f"  {detail}"), flush=True)
        if not ok:
            failed.append(name)

    def until(what, seconds=20.0):
        end = time.time() + seconds
        while time.time() < end:
            got = what()
            if got:
                return got
            time.sleep(0.15)
        return None

    try:
        def connect():
            try:
                return kc.Conn()
            except OSError:
                return None
        c = until(connect)
        row = lambda h: next(s for s in c.call("session.list") if s["handle"] == h)
        # `session.read` gives the end of the text, scrollback included: the screen is its last lines.
        screen = lambda h: c.call("session.read", {"handle": h, "lines": 30})["text"]
        typed = lambda h, text: c.call("session.input", {"handle": h, "data": text})
        heard = lambda who, text: [r for w, r in requests if w == who and text in r]

        def open_agent(kind, env, parent=None):
            params = {"kind": kind, "cwd": str(proj), "cols": 110, "rows": 32, "env": env, "name": f"{kind}-1"}
            return c.call("session.create", params)["handle"]

        cl = open_agent("claude", {"CLAUDE_CONFIG_DIR": str(claude), "ANTHROPIC_BASE_URL": url, "ANTHROPIC_API_KEY": KEY, "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1"})
        cx = open_agent("codex", {"CODEX_HOME": str(codex), "STANDIN_KEY": "x"})
        check("both agents start", until(lambda: "❯" in screen(cl) and "›" in screen(cx), 30), screen(cl)[-300:] + screen(cx)[-300:])
        time.sleep(2)
        for h in (cl, cx):
            typed(h, "hello one")
            until(lambda: "hello one" in screen(h), 10)
            time.sleep(0.6)
            typed(h, "\r")
            # An Enter that came while the program was still starting is lost.
            if not until(lambda: heard("claude" if h == cl else "codex", "hello one"), 8):
                typed(h, "\r")
        check("both finish a first turn", until(lambda: heard("claude", "hello one") and heard("codex", "hello one") and row(cl)["status"] == row(cx)["status"] == "idle" and row(cx).get("agent_session_id"), 40), (row(cl)["status"], row(cx)["status"], row(cx).get("agent_session_id"), [(w, r[:120]) for w, r in requests]))
        time.sleep(1.5)

        # Somebody writes a draft in both, and reads further up in Claude.
        for h in (cl, cx):
            typed(h, "MY HALF DRAFT")
        time.sleep(0.8)
        for _ in range(3):
            typed(cl, "\x1b[5~")
            time.sleep(0.3)
        check("Claude is scrolled up", "(ctrl+end)" in screen(cl).lower(), screen(cl)[-400:])
        lines = lambda: [l.strip() for l in screen(cl).splitlines() if "reply line" in l][:3]

        def settled():
            # A busy computer draws the three pages late: the place counts once it no longer changes.
            a = lines()
            time.sleep(1)
            return a if a and a == lines() else None
        top = until(settled, 15)
        c.call("sub.message", {"to": str(cl), "text": "MAIL-A for claude", "now": True})
        c.call("sub.message", {"to": str(cx), "text": "MAIL-A for codex", "now": True})
        t = time.time()
        check("Claude starts a turn with it", until(lambda: heard("claude", "MAIL-A"), 15))
        check("Codex starts a turn with it", until(lambda: heard("codex", "MAIL-A"), 20))
        print(f"     after {time.time() - t:.1f} s")
        time.sleep(2.5)
        check("Claude's draft is still there", "MY HALF DRAFT" in screen(cl), screen(cl)[-400:])
        check("Codex's draft is still there", "MY HALF DRAFT" in screen(cx), screen(cx)[-400:])
        now = lines()
        check("Claude's view did not move", bool(top) and now == top and "(ctrl+end)" in screen(cl).lower(), (top, now))

        # Bursts, each sent as the turn before ends. Claude stops waking for hooks that end at once, 8 in a row: none may be lost.
        sent = []
        for i in range(args.rounds):
            for part in "ab" if i < 3 else "a":  # a sender may send 20 a minute
                sent.append(f"MAIL-{i}{part}-x")
                c.call("sub.message", {"to": str(cl), "text": sent[-1], "now": True})
            if not until(lambda: heard("claude", sent[-1]), 15):
                break
        check(f"{args.rounds + min(args.rounds, 3)} messages in {args.rounds} bursts arrive, each once", len(sent) == args.rounds + min(args.rounds, 3) and all(len(heard("claude", m)) == 1 for m in sent), [len(heard("claude", m)) for m in sent])
        check("a burst is one turn", len([r for w, r in requests if w == "claude" and "MAIL-" in r and "MAIL-A" not in r]) <= args.rounds + 1)
        # A turn the person stops with Esc tells no hook of its end: the next message must come all the same.
        c.call("sub.message", {"to": str(cl), "text": "MAIL-SLOW", "now": True})
        check("Claude works on a slow turn", until(lambda: held and row(cl)["status"] == "working", 20), row(cl)["status"])
        time.sleep(1)
        typed(cl, "\x1b")
        check("Esc ends it", until(lambda: row(cl)["status"] == "idle", 15), (row(cl)["status"], screen(cl)[-600:]))
        c.call("sub.message", {"to": str(cl), "text": "MAIL-AFTER-ESC", "now": True})
        t = time.time()
        check("a message after Esc arrives", until(lambda: heard("claude", "MAIL-AFTER-ESC"), 30), (row(cl)["status"], screen(cl)[-600:]))
        print(f"     after {time.time() - t:.1f} s")
        time.sleep(2)
        check("the draft outlived them all", "MY HALF DRAFT" in screen(cl), screen(cl)[-400:])
        waiting = lambda: [s for s in c.call("session.list") if s.get("held_mail")]
        check("no mail is left", not waiting(), waiting())

        mail = heard("codex", "MAIL-A")[0] if heard("codex", "MAIL-A") else ""
        check("what an agent reads is short", 0 < len(mail) < 500, len(mail))
        log = (data / "logs" / "kelpied.log").read_text(encoding="utf-8", errors="replace")
        check("no command failed", "mail is typed" not in log, log[-400:])
        check("no message text in the log", "MAIL-A" not in log)
    finally:
        subprocess.run([exe, "stop", "--kill-sessions", "--wait"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
        try:
            daemon.wait(10)
        except subprocess.TimeoutExpired:
            daemon.kill()
        if not args.keep:
            shutil.rmtree(base, ignore_errors=True)
        else:
            print("kept", base)
    print("FAILED: " + ", ".join(failed) if failed else "all passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main())
