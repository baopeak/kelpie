"""Reading back in a terminal session on the phone: the page stays where the finger left it while the agent goes on, and older text can be reached.

    python -X utf8 scripts/e2e/phone_scroll.py <kelpied> <out-dir>

<kelpied> is a DEBUG build with the phone client embedded (`cd app && pnpm build:phone`, then `KELPIE_REQUIRE_PHONE=1 cargo build -p kelpied`).
Needs Playwright for Python with Chromium. Its own endpoint and data folder (phone_support.isolate); the daemon it starts is stopped at the
end. No real agent, sign-in or model call: `claude` is a stand-in that draws a screen, and its conversation is a file this script writes.
The page is phone-sized Chromium scrolled with real touch events (CDP), which is not iPhone Safari.

1. An agent drawn full screen (Claude Code's fullscreen view: the terminal keeps no line above the screen), working: a slow drag and a flick up
   stay put in the Reader and in Raw while the screen goes on; Bottom goes back to following it.
2. The same: the older conversation, read from the agent's own file, comes in above the screen page by page, without moving what is read.
3. An agent that prints line by line (the terminal keeps its lines): the lines above the 200 the phone follows come in, each once.
4. A program that keeps nothing says so.
"""
import json
import os
import re
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phone_support as ps  # noqa: E402

if len(sys.argv) < 3:
    raise SystemExit(__doc__)
EXE, OUT = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
WORK = os.path.realpath(ps.isolate("phone-scroll"))
os.makedirs(OUT, exist_ok=True)
PORT = 48236
FAILED = []
HOME, BIN, PROJ = (os.path.join(WORK, n) for n in ("claude-home", "bin", "proj"))
for p in (HOME, BIN, PROJ):
    os.makedirs(p)
os.environ.update({"CLAUDE_CONFIG_DIR": HOME, "PATH": BIN + os.pathsep + os.environ["PATH"]})
FULL, LINES, BARE = "11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222", "33333333-3333-4333-8333-333333333333"
TURNS = 120

# The stand-in: FULL and BARE redraw a whole screen in the alternate buffer five times a second, LINES prints 900 lines and then two a second.
FAKE = os.path.join(BIN, "fake_claude.py")
with open(FAKE, "w", encoding="utf-8") as f:
    f.write(f"""import sys, time
sys.stdout.reconfigure(encoding='utf-8')
args = ' '.join(sys.argv)
w = sys.stdout.write
if {LINES!r} in args:
    for i in range(900): w(f'printed line {{i:04d}} of the run\\r\\n')
    i = 900
    while True:
        w(f'printed line {{i:04d}} of the run\\r\\n'); sys.stdout.flush(); i += 1; time.sleep(0.5)
w('\\x1b[?1049h\\x1b[?1000h\\x1b[?1006h')
n = 0
while True:
    n += 1
    rows = ['\\u276f Question number {TURNS - 1:03d} of the person', '']
    for k in range(17):
        rows += [f'Paragraph {{n + k:05d}} is being written by the agent as it works on the task at hand.', '']
    w('\\x1b[H' + ''.join(r + '\\x1b[K\\r\\n' for r in rows) + '\\x1b[J'); sys.stdout.flush(); time.sleep(0.2)
""")
with open(os.path.join(BIN, "claude.cmd"), "w") as f:
    f.write(f'@echo off\r\n"{sys.executable}" "{FAKE}" %*\r\n')
if os.name != "nt":
    with open(os.path.join(BIN, "claude"), "w") as f:
        f.write(f'#!/bin/sh\nexec "{sys.executable}" "{FAKE}" "$@"\n')
    os.chmod(os.path.join(BIN, "claude"), 0o755)

folder = os.path.join(HOME, "projects", "".join(c if c.isalnum() else "-" for c in PROJ))
os.makedirs(folder)
with open(os.path.join(folder, FULL + ".jsonl"), "w", encoding="utf-8") as f:
    def line(kind, content, **kw):
        f.write(json.dumps({"type": kind, "sessionId": FULL, "cwd": PROJ, "message": {"role": kind, "content": content}, **kw}, separators=(",", ":")) + "\n")
    for i in range(TURNS):
        line("user", f"Question number {i:03d} of the person")
        if i < TURNS - 1:
            line("assistant", [{"type": "thinking", "thinking": "SECRET-THINKING"}, {"type": "tool_use", "id": f"t{i}", "name": "Read", "input": {"file_path": f"src/file{i}.ts"}}])
            line("user", [{"type": "tool_result", "tool_use_id": f"t{i}", "content": "TOOL-OUTPUT " * 400}])
            line("assistant", [{"type": "text", "text": f"Answer number {i:03d}: **done**.\n\n```\ncode {i}\n```\n" + "More words about it. " * 12}])


def check(what, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}" + ("" if ok else f"  [{str(detail)[:400]}]"), flush=True)
    if not ok:
        FAILED.append(what)
    return ok


def wait_for(fn, timeout=15.0, step=0.1):
    end = time.time() + timeout
    while time.time() < end:
        v = fn()
        if v:
            return v
        time.sleep(step)
    return fn()


def main():
    from playwright.sync_api import sync_playwright

    d = ps.Daemon(EXE).start()
    try:
        d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT})
        d.call("mobile.set_projects", {"projects": {"p": "Scroll"}})
        ids = {}
        for name, conv in (("full", FULL), ("lines", LINES), ("bare", BARE)):
            ids[name] = d.call("session.create", {"kind": "claude", "cwd": PROJ, "name": name, "project_id": "p", "agent_session_id": conv, "cols": 100, "rows": 40})["id"]
        with sync_playwright() as pw:
            browser = pw.chromium.launch()
            ctx = browser.new_context(viewport={"width": 390, "height": 844}, device_scale_factor=2, is_mobile=True, has_touch=True, locale="en-US", color_scheme="dark")
            page = ctx.new_page()
            page.set_default_timeout(8000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            cdp = ctx.new_cdp_session(page)
            page.goto(d.call("mobile.pair_start")["url"])
            page.wait_for_selector("[data-stay-in-browser], [data-pair-name], .card input.field", timeout=20000)
            if page.locator("[data-stay-in-browser]").count():
                page.click("[data-stay-in-browser]")
            page.wait_for_selector("[data-pair-name], .card input.field")
            page.fill("[data-pair-name], .card input.field", "Scroller")
            page.click("[data-pair-go], .card .btn.primary")
            code = page.wait_for_selector("[data-pair-code]").text_content()
            d.call("mobile.approve", {"id": ps.pending_request(d, "Scroller")["id"], "allow": True, "code": code, "permission": "read"})
            page.wait_for_selector("[data-inbox-view], .view-switch", timeout=30000)

            def shot(name):
                page.screenshot(path=os.path.join(OUT, f"{name}.png"))

            def at():
                return page.evaluate("() => { const s = document.querySelector('.screen'); return {top: s.scrollTop, end: s.scrollHeight - s.clientHeight, h: s.clientHeight} }")

            def text():
                return page.evaluate("() => document.querySelector('.screen').innerText")

            def gap():
                a = at()
                return a["end"] - a["top"]

            def seen():
                """The line at the middle of the terminal and where it is: what the reader's eye is on."""
                return page.evaluate("""() => { const s = document.querySelector('.screen'), b = s.getBoundingClientRect();
                    const r = document.caretRangeFromPoint(b.left + 40, b.top + b.height / 2); const n = r.startContainer, i = r.startOffset, t = n.textContent;
                    const line = t.slice(t.lastIndexOf('\\n', i - 1) + 1).split('\\n')[0]; return line + '@' + Math.round(r.getBoundingClientRect().top); }""")

            def drag(px, steps=12, pause=0.03, hold=0.0):
                """One finger down the glass by `px` (the text goes down with it: older text), held at the end for `hold` s."""
                x, y = 200, 330 if px > 0 else 330 - px
                cdp.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": x, "y": y}]})
                for i in range(1, steps + 1):
                    cdp.send("Input.dispatchTouchEvent", {"type": "touchMove", "touchPoints": [{"x": x, "y": y + px * i / steps}]})
                    time.sleep(pause)
                time.sleep(hold)
                cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})

            def open_session(name):
                page.goto(f"http://127.0.0.1:{PORT}/#s={ids[name]}")
                try:
                    page.wait_for_selector(".screen", timeout=30000)
                except Exception:
                    shot("0-stuck")
                    print("page:", page.evaluate("() => document.body.innerText")[:600], errors, flush=True)
                    raise

            def mode(m):
                page.click(f"[data-term-mode='{m}']")
                time.sleep(0.6)

            open_session("full")
            wait_for(lambda: "Paragraph" in text())
            for m in ("smart", "raw"):
                mode(m)
                check(f"{m}: the screen follows its end while the agent works", wait_for(lambda: gap() <= 4 and at()["end"] > 60), at())
                before = text()
                time.sleep(1.5)
                check(f"{m}: …and goes on changing", text() != before and gap() <= 4, at())
                # A slow, small drag: 3 cm of patience with a frame arriving every 200 ms.
                drag(60, steps=15, pause=0.1)
                a = gap()
                time.sleep(1.5)
                check(f"{m}: a slow 60 px drag up is not pulled back", gap() >= 30 and abs(gap() - a) < 3, f"{a} then {gap()}")
                drag(160)
                time.sleep(0.8)
                first, pos = seen(), at()
                time.sleep(2.5)
                check(f"{m}: what is read stays under the eye while the agent goes on", seen() == first, f"{first} | {seen()} | {pos} {at()}")
                shot(f"1-{m}-away")
                check(f"{m}: the way back to the end is offered", page.locator("[data-term-jump]").count() == 1)
                if page.locator(".term-jump-btn.primary").count():
                    page.click(".term-jump-btn.primary")
                time.sleep(0.6)
                now = text()
                time.sleep(1.2)
                check(f"{m}: Bottom follows the agent again", gap() <= 4 and text() != now, at())

            for m in ("smart", "raw"):
                mode(m)
                pages, found = 0, set()
                while pages < 40 and "Question number 000" not in text():
                    # By finger first, then straight to the top, page after page.
                    if pages < 6:
                        drag(420, steps=6, pause=0.01)
                    else:
                        page.evaluate("() => { document.querySelector('.screen').scrollTop = 0 }")
                    time.sleep(0.35)
                    pages += 1
                    if pages == 6:
                        shot(f"2-{m}-older")
                    if not page.locator("[data-older]").count():
                        break
                whole = text()
                found = [int(n) for n in re.findall(r"Question number (\d{3})", whole)]
                check(f"{m}: the conversation is read back to its first message", found[:1] == [0], f"{found[:5]} after {pages}")
                check(f"{m}: every message once, in order, the one on screen included", found == list(range(TURNS)), found)
                check(f"{m}: tool calls are named; thinking and tool output stay out", "src/file5.ts" in whole and "SECRET-THINKING" not in whole and "TOOL-OUTPUT" not in whole)
                shot(f"2-{m}-first")
                if page.locator(".term-jump-btn.primary").count():
                    page.click(".term-jump-btn.primary")
                time.sleep(0.5)
                check(f"{m}: Bottom is the live screen again", gap() <= 4, at())

            # Older text that comes in above does not move what is being read.
            mode("smart")
            drag(420, steps=6, pause=0.01)
            wait_for(lambda: "Answer number" in text(), 8)
            time.sleep(0.6)
            n, was = len(text()), seen()
            page.evaluate("() => { const s = document.querySelector('.screen'); s.scrollTop = 200; }")
            time.sleep(0.05)
            was = seen()
            grew = wait_for(lambda: len(text()) > n, 8)
            check("a page of older text comes in without moving what is read", bool(grew) and seen() == was, f"{was} | {seen()}")

            open_session("lines")
            wait_for(lambda: "printed line 09" in text())
            mode("raw")
            for _ in range(60):
                if "printed line 0000" in text() or not page.locator("[data-older]").count():
                    break
                page.evaluate("() => { document.querySelector('.screen').scrollTop = 0 }")
                time.sleep(0.4)
            nums = [int(n) for n in re.findall(r"printed line (\d{4})", text())]
            check("printed lines: back to the first one, each once and in order", len(nums) > 899 and nums == list(range(nums[-1] + 1)), f"{nums[:3]}…{nums[-3:]} {len(nums)}")
            shot("3-lines")

            open_session("bare")
            wait_for(lambda: "Paragraph" in text())
            mode("smart")
            for _ in range(5):
                drag(420, steps=6, pause=0.01)
                time.sleep(0.3)
            check("a program that keeps nothing says so", wait_for(lambda: page.locator("[data-older-none]").count() == 1, 5), text()[:200])
            shot("4-none")
            check("no script error", not errors, errors)
            browser.close()
    finally:
        d.stop()
    print(f"\n{len(FAILED)} failed" if FAILED else "\nall passed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
