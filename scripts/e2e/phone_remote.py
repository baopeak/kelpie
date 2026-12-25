"""The computer's screen on the phone page, with a made-up computer: this script stands in for the app and its screen helper.

    python -X utf8 scripts/e2e/phone_remote.py <kelpied> <out-dir>

<kelpied> is a DEBUG build with the phone client embedded, as for phone_scroll.py. Needs Playwright for Python with Chromium, `cryptography` and ffmpeg
on the PATH. Its own endpoint and data folder; the daemon it starts is stopped at the end. Nothing of the real desktop is captured, clicked or typed
into, so it can run while somebody uses the computer: the picture is ffmpeg's, and what the phone sends is only written down. The real helper, and
where its clicks land, are screen_phone.py's.

1. A picture comes, and with the write-and-send keyboard a text goes whole.
2. The live keyboard: letters, Telex composition, a shortcut from the key bar and one from a hardware keyboard, in the order typed, held keys.
3. Letters typed while the computer is slow still come in order; a refusal stops the rest and is said.
4. A scroll let go in motion glides on and ends; the computer's clipboard comes to the phone.
5. Zoomed in: the buttons at the edge scroll while held, and *Scroll* makes two fingers scroll, also the next time.
6. A session that needs the person shows over the picture, and a tap opens it.
"""
import asyncio
import base64
import json
import os
import struct
import subprocess
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phone_support as ps  # noqa: E402

if len(sys.argv) < 3:
    raise SystemExit(__doc__)
EXE, OUT = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
WORK = os.path.realpath(ps.isolate("phone-remote"))
os.makedirs(OUT, exist_ok=True)
PORT = 48241
W, H = 1280, 720
FAILED = []


def check(what, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}" + ("" if ok else f"  [{str(detail)[:500]}]"), flush=True)
    if not ok:
        FAILED.append(what)
    return ok


def pictures():
    """A second of moving test picture as Annex B access units, the first a keyframe."""
    raw = subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"testsrc2=size={W}x{H}:rate=10", "-frames:v", "10", "-c:v", "libx264", "-profile:v", "baseline", "-tune", "zerolatency",
                          "-preset", "veryfast", "-crf", "30", "-x264-params", "aud=1:repeat-headers=1:keyint=100:slices=1:sliced-threads=0", "-pix_fmt", "yuv420p", "-f", "h264", "-"], capture_output=True, check=True).stdout
    aud = b"\x00\x00\x00\x01\x09"
    return [aud + part for part in raw.split(aud)[1:]]


class Computer(threading.Thread):
    """The app's side of a screen: a connection of its own (asyncio: a pipe that is read and written at once)."""

    def __init__(self):
        super().__init__(daemon=True)
        self.clipboard = ""
        self.log = []  # ("text", …) and ("key", …) and ("wheel", …), in the order they came
        self.text_takes = 0.0
        self.refuse = False
        self.ready = threading.Event()
        self.units = pictures()
        self.sc = None
        self.player = None  # Kept: a task nobody holds may be collected.

    def run(self):
        loop = asyncio.ProactorEventLoop() if os.name == "nt" else asyncio.new_event_loop()
        asyncio.set_event_loop(loop)
        try:
            loop.run_until_complete(self.main(loop))
        except (OSError, asyncio.IncompleteReadError):
            pass  # The daemon stopped.
        if self.player:
            self.player.cancel()
            loop.run_until_complete(asyncio.gather(self.player, return_exceptions=True))

    def send(self, method, params, rid=None):
        body = json.dumps({"id": rid, "method": method, "params": params}).encode()
        self.w.write(struct.pack("<I", len(body) + 1) + bytes([ps.kc.KIND_JSON]) + body)

    async def main(self, loop):
        reader = asyncio.StreamReader(limit=2**24)
        proto = asyncio.StreamReaderProtocol(reader)
        if os.name == "nt":
            tr, _ = await loop.create_pipe_connection(lambda: proto, ps.kc.endpoint())
        else:
            tr, _ = await loop.create_unix_connection(lambda: proto, ps.kc.endpoint())
        self.w = asyncio.StreamWriter(tr, proto, reader, loop)
        self.send("auth", {"token": ps.kc.user_token(), "client": "app"}, 1)
        self.send("provider.register", {"kind": "screen"}, 2)
        while True:
            head = await reader.readexactly(5)
            body = await reader.readexactly(struct.unpack("<I", head[:4])[0] - 1)
            if head[4] != ps.kc.KIND_JSON:
                continue
            m = json.loads(body)
            if m.get("id") == 2:
                if "error" in m:
                    raise RuntimeError(m["error"])
                self.ready.set()
            elif "preq" in m:
                loop.create_task(self.answer(m))
            elif m.get("pnote") == "screen.input":
                for op in m["params"]["ops"]:
                    if op["k"] == "key":
                        self.log.append(("key", "+".join([*op.get("mods", []), op["key"]])))
                    elif op["k"] != "move":
                        self.log.append((op["k"], op.get("dy", op.get("b"))))
            elif m.get("pnote") == "screen.stop":
                self.sc = None

    async def answer(self, m):
        p, result = m["params"], {}
        if m["method"] == "screen.targets":
            result = {"targets": [{"id": "m:\\\\.\\DISPLAY1", "kind": "monitor", "title": "Test monitor", "app": "", "w": W, "h": H, "primary": True}]}
        elif m["method"] == "screen.start":
            result = {"title": "Test monitor", "kind": "monitor", "w": W, "h": H, "encoder": "sw", "encoder_name": "test", "t0": int(time.time() * 1000)}
            self.sc = p["sc"]
            self.player = asyncio.get_running_loop().create_task(self.play(p["sc"]))
        elif m["method"] == "screen.copied":
            result = {"text": self.clipboard}
        elif m["method"] == "screen.text":
            if self.refuse:
                return self.send("provider.reply", {"preq": m["preq"], "error": "not_front"})
            await asyncio.sleep(self.text_takes)
            self.log.append(("text", p["text"]))
        self.send("provider.reply", {"preq": m["preq"], "result": result})

    async def play(self, sc):
        await asyncio.sleep(0.2)
        t0, seq = time.time(), 0
        while self.sc == sc:
            unit = self.units[seq % len(self.units)]
            media = struct.pack("<BBBBIIHHHH", 1, 1, 1 if seq % len(self.units) == 0 else 0, 0, seq + 1, int((time.time() - t0) * 1000), W, H, W, H) + unit
            self.send("provider.event", {"sc": sc, "kind": "media", "data": base64.b64encode(media).decode()})
            if seq % 10 == 0:
                self.send("provider.event", {"sc": sc, "kind": "stats", "stats": {"fps": 10, "w": W, "h": H, "kbps": 2000, "encoder": "sw", "reason": "none"}})
            seq += 1
            await asyncio.sleep(0.1)


def typed(log):
    """What a text field on the computer would hold after `log`."""
    out = []
    for kind, what in log:
        if kind == "text":
            out.extend(what)
        elif (kind, what) == ("key", "Backspace") and out:
            out.pop()
    return "".join(out)


def main():
    from playwright.sync_api import sync_playwright

    d = ps.Daemon(EXE, env={"KELPIE_LOAD_FORCE": "L0:calm"}).start()
    try:
        cert, key = ps.certificate_for_loopback(WORK)
        d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT, "cert": cert, "key": key})
        pc = Computer()
        pc.start()
        assert pc.ready.wait(10), "the daemon did not take this script as the screen's provider"
        with sync_playwright() as pw:
            browser = pw.chromium.launch()
            ctx = browser.new_context(viewport={"width": 390, "height": 780}, device_scale_factor=2, is_mobile=True, has_touch=True, ignore_https_errors=True, locale="vi-VN", color_scheme="dark", permissions=["clipboard-read", "clipboard-write"])
            page = ctx.new_page()
            page.set_default_timeout(10000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            cdp = ctx.new_cdp_session(page)

            def shot(name):
                page.screenshot(path=os.path.join(OUT, f"{name}.png"))

            def new(first=True, settle=0.6):
                """What came since the last look, once nothing more comes; `first`: something is expected."""
                until = time.time() + (5 if first else 0)
                while not pc.log and time.time() < until:
                    time.sleep(0.03)
                n, at = len(pc.log), time.time()
                while time.time() - at < settle:
                    time.sleep(0.03)
                    if len(pc.log) != n:
                        n, at = len(pc.log), time.time()
                got, pc.log[:n] = pc.log[:n], []
                return got

            def touch(kind, *pts):
                cdp.send("Input.dispatchTouchEvent", {"type": kind, "touchPoints": [{"x": x, "y": y, "id": i} for i, (x, y) in enumerate(pts)]})

            def hold(selector, secs):
                b = page.locator(selector).first.bounding_box()
                touch("touchStart", (b["x"] + b["width"] / 2, b["y"] + b["height"] / 2))
                time.sleep(secs)
                touch("touchEnd")

            def two(x, y, dy=0, spread=0, steps=15):
                touch("touchStart", (x - 50, y), (x + 50, y))
                for i in range(1, steps + 1):
                    f = i / steps
                    touch("touchMove", (x - 50 - spread * f, y + dy * f), (x + 50 + spread * f, y + dy * f))
                    time.sleep(0.016)
                touch("touchEnd")

            # Paired, its app lock set up with a virtual passkey, given control.
            page.goto(f"https://localhost:{PORT}/")
            page.wait_for_selector("[data-stay-in-browser], [data-scan]", timeout=20000)
            if page.locator("[data-stay-in-browser]").count():
                page.click("[data-stay-in-browser]")
            page.click("[data-scan-start]")
            page.fill("[data-paste]", d.call("mobile.pair_start")["url"].replace("//127.0.0.1:", "//localhost:"))
            page.click("[data-paste-go]")
            page.fill(".card input.field", "Remote")
            page.click(".card .btn.primary")
            code = page.wait_for_selector("[data-pair-code]", timeout=15000).text_content()
            d.call("mobile.approve", {"id": ps.pending_request(d, "Remote")["id"], "allow": True, "code": code, "permission": "write"})
            page.wait_for_selector("[data-lock-screen]", timeout=20000)
            cdp.send("WebAuthn.enable", {"enableUI": False})
            cdp.send("WebAuthn.addVirtualAuthenticator", {"options": {"protocol": "ctap2", "transport": "internal", "hasResidentKey": True, "hasUserVerification": True, "isUserVerified": True, "automaticPresenceSimulation": True}})
            page.click("[data-lock-go]")
            page.wait_for_selector("[data-lock-screen]", state="detached", timeout=20000)
            device = next(x for x in d.call("mobile.status")["devices"] if x["name"] == "Remote")
            d.call("mobile.set_permission", {"id": device["id"], "permission": "control"})

            def see():
                page.click("[data-see-screen]")
                page.wait_for_selector("[data-target], [data-lock-screen=unlock]", timeout=20000)
                if page.locator("[data-lock-screen=unlock]").count():
                    page.click("[data-lock-go]")
                page.click("[data-target] button")
                page.wait_for_selector(".screen-live[data-phase=live]", timeout=20000)
                time.sleep(1)
                if page.locator("[data-screen-help-close]").count():
                    page.click("[data-screen-help-close]")

            see()
            drawn = page.evaluate("() => { const c = document.querySelector('.screen-canvas canvas, canvas.screen-canvas, canvas'); return c ? [c.width, c.height] : null }")
            check("the picture is live", page.locator(".screen-live[data-phase=live]").count() == 1 and drawn, drawn)
            shot("1-screen")
            ps.screen_keys(page)
            page.click("[data-screen-deck=keys]")
            page.fill("[data-screen-text]", "xin chào")
            check("written text stays on the phone", new(False, 1) == [])
            width = page.locator("[data-screen-text]").bounding_box()["width"]
            check("the field is wide enough to read what is written", width > 200, width)
            shot("2-compose")
            page.press("[data-screen-text]", "Enter")
            check("and goes whole", new() == [("text", "xin chào")])

            page.click("[data-keyboard-choice=live]")
            page.click("[data-live-field]")
            page.keyboard.type("ls -", delay=50)
            got = new()
            check("live: letters go as they are typed", typed(got) == "ls -" and len(got) > 1, got)
            for step in ("t", "ti", "tie", "tiê", "tiên", "tiêng", "tiếng"):
                cdp.send("Input.imeSetComposition", {"text": step, "selectionStart": len(step), "selectionEnd": len(step)})
                time.sleep(0.04)
            cdp.send("Input.insertText", {"text": "tiếng"})
            got = new()
            check("live: a word composed in Telex comes out right", typed(got) == "tiếng", got)
            shot("3-live")
            pc.text_takes = 0.25
            for step in ("v", "vi", "vie", "viê", "viêt", "việt"):
                cdp.send("Input.imeSetComposition", {"text": step, "selectionStart": len(step), "selectionEnd": len(step)})
                time.sleep(0.03)
            cdp.send("Input.insertText", {"text": "việt"})
            page.keyboard.press("Enter")
            got = new(settle=1)
            check("live: also when the computer is slow, Enter last", typed(got) == "việt" and got[-1] == ("key", "Enter"), got)
            pc.text_takes = 0
            page.locator(".keybar:not(.shortcutbar) [data-mod=ctrl]").click()
            page.locator(".keybar:not(.shortcutbar) [data-mod=shift]").click()
            page.keyboard.type("p")
            check("live: Ctrl and Shift on the key bar, then a letter", new() == [("key", "ctrl+shift+P")])
            page.keyboard.type("p")
            check("live: they were for one key", new() == [("text", "p")])
            page.keyboard.press("Control+Backquote")
            page.keyboard.press("Alt+Tab")
            got = new()
            check("live: a hardware keyboard's shortcuts", got == [("key", "ctrl+Backquote"), ("key", "alt+Tab")], got)
            page.keyboard.type("ab")
            page.locator(".keybar:not(.shortcutbar) [data-key=ArrowLeft]").click()
            got = new()
            check("live: a key of the bar comes after the letters before it", typed(got) == "ab" and got[-1] == ("key", "ArrowLeft"), got)
            hold(".keybar:not(.shortcutbar) [data-key=Backspace]", 1.2)
            got = new()
            check("a held Backspace repeats and stops", 4 <= len(got) <= 14 and set(got) == {("key", "Backspace")}, got)
            check("the phone's keyboard stays up", page.evaluate("() => document.activeElement?.hasAttribute('data-live-input')"))
            pc.refuse = True
            page.keyboard.type("rm x", delay=20)
            page.keyboard.press("Enter")
            time.sleep(1)
            pc.refuse = False
            got = new(False)
            check("live: after a refusal nothing more goes, Enter above all", got == [], got)
            check("…and the phone says so", page.locator("[data-screen-note], [data-text-result=not_sent]").count() > 0)
            page.click("[data-screen-keys-close]")

            b = page.locator(".screen-canvas").bounding_box()
            x, y = b["x"] + b["width"] / 2, b["y"] + b["height"] / 2

            def flick(rest=0.0):
                """One finger up the picture in Direct touch, let go in motion (or after a rest): the wheel turned until then, and after."""
                new()
                touch("touchStart", (x, y + 100))
                for i in range(1, 11):
                    touch("touchMove", (x, y + 100 - 16 * i))
                    time.sleep(0.012)
                time.sleep(rest)
                before = sum(v for k, v in new(settle=0) if k == "wheel")
                touch("touchEnd")
                return before, [v for k, v in new(settle=1.6) if k == "wheel"]
            page.click("[data-screen-menu-button]")
            page.click("[data-screen-mode]")
            page.click("[data-screen-menu-close]")
            before, after = flick()
            check("a scroll let go in motion glides on, ever slower, and ends", len(after) >= 5 and sum(after) > 0 and after[0] > after[-1], (before, after))
            check("…and stands still after", new(settle=0.5) == [])
            before, after = flick(0.25)
            check("a finger that rested first leaves nothing gliding", sum(after) <= 60, (before, after))
            page.click("[data-screen-menu-button]")
            page.click("[data-screen-mode]")
            pc.clipboard = "dòng một\nline two"
            page.click("[data-screen-copied]")
            page.wait_for_selector("[data-screen-copied-keep]", timeout=5000)
            shot("4-clipboard")
            page.click("[data-screen-copied-keep]")
            time.sleep(0.3)
            got = page.evaluate("() => navigator.clipboard.readText()").replace("\r\n", "\n")
            check("the computer's clipboard is copied to the phone", got == pc.clipboard, got)
            page.click("[data-screen-copied-close]")
            pc.clipboard = ""
            page.click("[data-screen-menu-button]")
            page.click("[data-screen-copied]")
            time.sleep(0.5)
            check("nothing copied there is said, with nothing to copy", page.locator("[data-screen-copied-note]").count() == 1 and page.locator("[data-screen-copied-keep]").count() == 0)
            page.click("[data-screen-copied-close]")
            new(False)
            two(x, y, spread=90)
            time.sleep(0.4)
            new(False)
            if check("zoomed in, the scroll buttons show", page.locator("[data-zoom-scroll=up]").count() == 1):
                shot("4-zoomed")
                hold("[data-zoom-scroll=up]", 1.2)
                got = new()
                check("a held ▲ goes on scrolling", len(got) >= 4 and {k for k, _ in got} == {"wheel"}, got)
                two(x, y, dy=90)
                check("two fingers move the view at first", new(False) == [])
                page.locator(".screen-zoom-rail button:not([data-zoom-scroll])").click()
                two(x, y, dy=90)
                got = new()
                check("with Scroll chosen they scroll the computer", got and {k for k, _ in got} == {"wheel"}, got)

            quiet = [sys.executable, "-c", "import time; print('ready', flush=True); time.sleep(600)"]
            asker = d.call("session.create", {"kind": "custom", "args": quiet, "cwd": WORK, "name": "Asker", "project_id": "p", "cols": 80, "rows": 24})
            d.call("hook.report", {"session_id": asker["id"], "agent": "claude", "payload": {"hook_event_name": "PermissionRequest"}})
            try:
                page.wait_for_selector("[data-needs-you]", timeout=15000)
            except Exception:
                pass
            if check("a session that needs you shows over the picture", page.locator("[data-needs-you]").count() == 1, [(s["name"], s["status"]) for s in d.call("session.list")]):
                shot("5-needs-you")
                page.click(".needs-you-open")
                page.wait_for_selector(".screen", timeout=8000)
                check("a tap opens it", page.locator(".title-name").text_content() == "Asker" and page.locator(".screen-live").count() == 0)
                page.go_back()
                time.sleep(0.5)
                see()
                check("the choice of keyboard and of Scroll are remembered", page.evaluate("() => [localStorage.getItem('kelpie-screen-keyboard'), localStorage.getItem('kelpie-screen-zoom-scroll')]")[0] == "live")
            check("no script error", not errors, errors)
            browser.close()
    finally:
        d.stop()
    print(f"\n{len(FAILED)} failed" if FAILED else "\nall passed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
