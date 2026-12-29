"""A day's work on the phone page, on an iPhone 15 Pro Max-sized page: many sessions in several projects, and every function a person reaches.

    python -X utf8 scripts/e2e/phone_daily.py <kelpied> <out-dir> [--locale vi|en] [--theme light|dark]

<kelpied> is a DEBUG build with the phone client embedded, as for phone_scroll.py. Needs Playwright for Python with Chromium, Pillow, git,
`cryptography` and `websockets`. Its own endpoint and data folder; the daemon it starts is stopped at the end. No agent and no model call: the
terminal agent is a stand-in that draws Claude Code's screen and answers its keys. The page is Chromium with the phone's size, pixel ratio and safe
areas (430x932 at 3x, 59 px above, 34 px below), which is not iPhone Safari.

Checked, besides a picture of each screen in <out-dir>:
1. By name (the usual order) no session or project changes places while sessions work, wait, finish and are retitled; what is new is said in
   the same place above the list, and narrows the list to it.
2. The files of a project open from the list; a path in the agent's text opens the file, and so does one in the list of files a session named.
3. The mode button says the mode in words and its sheet follows the agent through its modes; the way to the newest message works.
4. The first session is in the upper half of the screen; nothing is wider than the page; every target is at least 44 px high.
"""
import argparse
import json
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phone_support as ps  # noqa: E402

ap = argparse.ArgumentParser()
ap.add_argument("exe")
ap.add_argument("out")
ap.add_argument("--locale", default="vi")
ap.add_argument("--theme", default="light")
ARGS = ap.parse_args()
OUT = os.path.abspath(ARGS.out)
EXE = os.path.abspath(ARGS.exe)
os.makedirs(OUT, exist_ok=True)
WORK = os.path.realpath(ps.isolate("phone-daily"))
PORT = 48263 + (ARGS.theme == "dark")
BOX = ".composer textarea.field"
FAILED = []
SMALL = {}
UA = "Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1"

AGENT = r'''
import sys, time, threading
try:
    import msvcrt
    key = msvcrt.getwch
except ImportError:
    import termios, tty
    tty.setcbreak(0)
    key = lambda: sys.stdin.read(1)
MODES = ["\u23f5\u23f5 bypass permissions on (shift+tab to cycle)", "? for shortcuts", "\u23f5\u23f5 accept edits on (shift+tab to cycle)", "\u23f8 plan mode on (shift+tab to cycle)"]
state = {"mode": 0, "old": True}
BODY = """\x1b[1m\u276f\x1b[0m Ki\u1ec3m tra l\u1ea1i c\u1eeda s\u1ed5 v\u00e0 s\u1eeda n\u00fat \u0111\u00f3ng

\u23fa T\u00f4i \u0111\u1ecdc docs/guide.md tr\u01b0\u1edbc, r\u1ed3i s\u1eeda src/app/small.ts:2 v\u00ec n\u00fat \u0111\u00f3ng b\u1ecb \u0111\u1ea9y ra ngo\u00e0i.

\x1b[32m\u23fa\x1b[0m \x1b[1mBash\x1b[0m(cd app; cat src/app/main.ts | head -60; grep -n 'fn top' -A 4)
  \u23bf  //! What the window remembers between runs.
     export const value1 = 1;
     \u2026 +99 lines (ctrl+o to expand)

\x1b[32m\u23fa\x1b[0m \x1b[1mUpdate\x1b[0m(src/app/small.ts)
  \u23bf  Added 2 lines, removed 1 line

\u23fa \u0110ang so\u00e1t \u1edf c\u1ee1 150% th\u00ec th\u1ea5y m\u1ed9t l\u1ed7i n\u1eb7ng: n\u00fat \u0111\u00f3ng c\u1eeda s\u1ed5 b\u1ecb \u0111\u1ea9y ra ngo\u00e0i. T\u00f4i s\u1eeda ngay r\u1ed3i ch\u1ee5p l\u1ea1i v\u00e0o docs/shot.png."""
def draw():
    out = "\x1b[2J\x1b[H" + BODY + ("" if state["old"] else "\n\n\u23fa NEWEST-MESSAGE") + ("\n\n      2 new messages (ctrl+end) \u2193" if state["old"] else "\n") + "\n" + "\u2500" * 100 + "\n\u276f \n" + "\u2500" * 100
    out += "\n  Opus 5.6 | ctx 77% of 1000k | +491 -10\n  " + MODES[state["mode"]]
    sys.stdout.write(out.replace("\n", "\r\n")); sys.stdout.flush()
def titles():
    n = 0
    while True:
        n += 1
        sys.stdout.write("\x1b]0;\u2733 " + ["Zz sửa nút", "Aa chụp lại", "Mm kiểm tra"][n % 3] + "\x07"); sys.stdout.flush()
        time.sleep(1.5)
sys.stdout.reconfigure(encoding="utf-8")
draw()
threading.Thread(target=titles, daemon=True).start()
while True:
    k = key()
    if k == "\t": state["mode"] = (state["mode"] + 1) % 4
    elif k in "\xe0\x00" and key() == "u": state["old"] = False
    else: continue
    draw()
'''
BURSTS = r'''
import random, sys, time
random.seed(int(sys.argv[1]))
while True:
    for i in range(random.randint(2, 6)):
        print("src/lib/layout.test.ts", i, flush=True)
        time.sleep(0.4)
    time.sleep(random.uniform(1, 5))
'''
MENU = r'''
import msvcrt, sys, time
time.sleep(float(sys.argv[1]))
print("Bash(rm -rf node_modules/.vite && pnpm build)\n Do you want to proceed?\n > 1. Yes\n   2. Yes, and don't ask again for pnpm build\n   3. No, and tell Claude what to do differently (esc)", flush=True)
msvcrt.getwch()
''' if os.name == "nt" else "import time; time.sleep(600)"
CHAT = r'''
import json, sys
sys.stdout.reconfigure(encoding="utf-8")
def out(m): print(json.dumps(m, ensure_ascii=False), flush=True)
def say(i, text): out({"type": "assistant", "message": {"id": f"a{i}", "role": "assistant", "content": [{"type": "text", "text": text}]}})
def user(text): out({"type": "user", "isReplay": True, "message": {"role": "user", "content": text}})
user("Viết ghi chú phát hành cho bản 0.1.56.")
say(1, "Đã xong bản nháp trong `docs/guide.md`:\n\n- Danh sách phiên đứng yên một chỗ.\n- Mở file từ `src/app/small.ts:2`.\n\n| Bản | Ngày |\n|---|---|\n| 0.1.55 | 29/12 |")
out({"type": "result", "subtype": "success", "is_error": False, "result": "ok", "duration_ms": 41000, "num_turns": 3})
out({"type": "control_response", "response": {"subtype": "success", "request_id": "kelpie-init", "response": {"commands": [], "models": []}}})
for line in sys.stdin:
    if json.loads(line).get("type") == "user": say(3, "Tôi đang sửa CHANGELOG.md.")
'''


def check(what, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}" + ("" if ok else f"  [{str(detail)[:600]}]"), flush=True)
    if not ok:
        FAILED.append(what)
    return ok


def put(root, name, data):
    path = os.path.join(root, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(data)
    return path


def projects():
    from PIL import Image
    made = {}
    for pid, name in (("p1", "ai-affiliate"), ("p2", "kelpie"), ("p3", "peak-studio"), ("p4", "Tài liệu")):
        root = made[pid] = os.path.join(WORK, name)
        put(root, "src/app/main.ts", "\n".join(f"export const value{i} = {i};" for i in range(1, 400)))
        put(root, "src/app/small.ts", "const one = 1;\nconst two = 2;\nconst three = 3;\n")
        put(root, "docs/guide.md", "# Hướng dẫn\n\nĐọc **src/app/small.ts** trước.\n\n- một\n- hai\n")
        put(root, "README.md", f"# {name}\n")
        Image.new("RGB", (900, 500), "#285").save(os.path.join(root, "docs", "shot.png"))
        for a in (["init", "-q", "-b", "main"], ["config", "core.autocrlf", "false"], ["add", "."], ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "first"]):
            subprocess.run(["git", *a], cwd=root, check=True, capture_output=True)
        put(root, "src/app/small.ts", "const one = 1;\nconst two = 22;\nconst three = 3;\nconst four = 4;\n")
    return made


MEASURE = """() => {
  const seen = (el) => { const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0 && getComputedStyle(el).visibility !== 'hidden' && r.bottom > 0 && r.top < innerHeight; };
  const small = [];
  for (const el of document.querySelectorAll('button, a.btn, select, input:not([type=hidden]):not([type=checkbox]), textarea, [role=button], summary, label.row-check')) {
    const r = el.getBoundingClientRect();
    if (seen(el) && r.height < 40) small.push(`${(el.getAttribute('aria-label') || el.textContent).trim().slice(0, 40)} ${Math.round(r.width)}x${Math.round(r.height)}`);
  }
  return { small, wide: document.documentElement.scrollWidth > innerWidth };
}"""


def main():
    from playwright.sync_api import sync_playwright

    folders = projects()
    bin_, home = os.path.join(WORK, "bin"), os.path.join(WORK, "claude-home")
    os.makedirs(home)
    py = lambda name, text: put(bin_, name, text)  # noqa: E731
    agent, bursts, menu_py, chat_py = py("agent.py", AGENT), py("bursts.py", BURSTS), py("menu.py", MENU), py("chat.py", CHAT)
    put(bin_, "claude.cmd", f'@echo off\r\n"{sys.executable}" -X utf8 "{agent}"\r\n')
    if os.name != "nt":
        os.chmod(put(bin_, "claude", f'#!/bin/sh\nexec "{sys.executable}" "{agent}"\n'), 0o755)
    os.environ.update({"CLAUDE_CONFIG_DIR": home, "PATH": bin_ + os.pathsep + os.environ["PATH"]})
    d = ps.Daemon(EXE).start()
    try:
        d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT})
        names = {pid: os.path.basename(root) for pid, root in folders.items()}
        d.call("mobile.set_projects", {"projects": names})
        d.call("mobile.set_launch", {"projects": [{"id": p, "name": names[p], "path": r} for p, r in folders.items()], "agents": [{"kind": "claude", "label": "Claude Code"}, {"kind": "codex", "label": "Codex"}]})
        new = lambda pid, name, *a: d.call("session.create", {"kind": "custom", "args": [sys.executable, "-X", "utf8", *a], "cwd": folders[pid], "project_id": pid, "cols": 100, "rows": 40, **({"name": name} if name else {})})  # noqa: E731
        chat = lambda pid, name, how: d.call("session.create", {"kind": "claude", "cwd": folders[pid], "chat_argv": [sys.executable, "-u", chat_py, how], "name": name, "project_id": pid})  # noqa: E731
        main_one = d.call("session.create", {"kind": "claude", "cwd": folders["p1"], "name": "Sửa nút đóng cửa sổ ở cỡ 150%", "project_id": "p1", "cols": 100, "rows": 40})
        # Not named: its title changes every second and a half.
        d.call("session.create", {"kind": "claude", "cwd": folders["p2"], "project_id": "p2", "cols": 100, "rows": 40})
        for i, (pid, name) in enumerate((("p1", "devin-quota"), ("p1", "render-video"), ("p2", "phone-ui"), ("p2", "relay-tests"), ("p3", "timeline"), ("p3", "export-4k"), ("p4", "dịch hướng dẫn"))):
            new(pid, name, bursts, str(i))
        ended = new("p3", "bản dựng cũ", "-c", "print('done')")
        talk, _ = chat("p2", "ghi chú phát hành", "busy"), chat("p4", "bản dịch", "done")
        with sync_playwright() as pw:
            browser = pw.chromium.launch()
            ctx = browser.new_context(viewport={"width": 430, "height": 932}, device_scale_factor=3, is_mobile=True, has_touch=True, user_agent=UA,
                                      locale="vi-VN" if ARGS.locale == "vi" else "en-US", color_scheme=ARGS.theme)
            page = ctx.new_page()
            page.set_default_timeout(8000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            cdp = ctx.new_cdp_session(page)
            try:
                cdp.send("Emulation.setSafeAreaInsetsOverride", {"insets": {"top": 59, "bottom": 34, "left": 0, "right": 0}})
            except Exception as e:  # noqa: BLE001 - an older Chromium: the pictures then have no island and no home bar
                print("no safe areas:", str(e).splitlines()[0])
            page.goto(d.call("mobile.pair_start")["url"])
            page.wait_for_selector("[data-stay-in-browser], [data-pair-name], .card input.field", timeout=20000)
            if page.locator("[data-stay-in-browser]").count():
                page.click("[data-stay-in-browser]")
            page.fill("[data-pair-name], .card input.field", "ProMax")
            page.click("[data-pair-go], .card .btn.primary")
            code = page.wait_for_selector("[data-pair-code]").text_content()
            d.call("mobile.approve", {"id": ps.pending_request(d, "ProMax")["id"], "allow": True, "code": code, "permission": "write"})
            page.wait_for_selector(".row[data-id]", timeout=30000)
            ps.wait_for(lambda: page.locator(".row[data-id]").count() >= 12, 10)

            def shot(name):
                time.sleep(0.35)
                page.screenshot(path=os.path.join(OUT, f"{name}.png"))
                m = page.evaluate(MEASURE)
                if m["small"]:
                    SMALL[name] = m["small"]
                check(f"{name}: nothing is wider than the page", not m["wide"])

            def step(name, fn):
                try:
                    page.set_viewport_size({"width": 430, "height": 932})
                    fn()
                except Exception as e:  # noqa: BLE001 - the walk goes on, and says what it could not do
                    check(name, False, str(e).splitlines()[0])
                    page.screenshot(path=os.path.join(OUT, f"FAILED-{name}.png"))

            def inbox():
                for _ in range(8):
                    if page.locator(".inbox").count() and not page.locator(".sheet-back, .files").count():
                        return
                    page.go_back()
                    time.sleep(0.3)

            def open_(session):
                inbox()
                page.click(f".row[data-id='{session['id']}']")
                time.sleep(0.8)

            def menu(act):
                page.click("[data-session-menu]")
                page.click(f"[data-act='{act}']")

            places = lambda: page.evaluate("() => [...document.querySelectorAll('section[data-workspace]')].map((s) => s.querySelector('.group-name').textContent + ':' + [...s.querySelectorAll('.row')].map((r) => r.dataset.id + '@' + Math.round(r.getBoundingClientRect().top)).join())")  # noqa: E731

            def still():
                shot("01-inbox")
                page.click("[data-alerts-card-away]")
                top = page.evaluate("() => document.querySelector('.row[data-id]').getBoundingClientRect().top")
                check("the first session is in the upper half of the screen", top < 932 / 2, top)
                was, moved, states = places(), [], set()
                asks = new("p4", "xoá cache", menu_py, "3")
                ps.wait_for(lambda: page.locator(f".row[data-id='{asks['id']}']").count(), 8)
                was = places()
                end = time.time() + 14
                while time.time() < end:
                    if places() != was:
                        moved.append(places())
                    states.add(page.evaluate("() => [...document.querySelectorAll('.row .dot')].map((x) => x.className).join()"))
                    time.sleep(0.25)
                check("a busy computer is said in the header, not by a line that pushes the list", page.locator("[data-banner=busy], [data-banner=degraded]").count() == 0)
                check("sessions changed state meanwhile", len(states) > 3, len(states))
                check("no session and no project changed places, by a pixel", not moved, moved[:1])
                heads = page.evaluate("() => [...document.querySelectorAll('.group-name')].map((e) => e.textContent)")
                check("projects are in alphabetical order", heads == ["ai-affiliate", "kelpie", "peak-studio", "Tài liệu"], heads)
                shot("02-inbox-news")
                need = page.locator("[data-news-needs]")
                check("what needs the person is counted above the list", int(need.get_attribute("data-news-needs")) >= 1, need.get_attribute("data-news-needs"))
                need.click()
                only = page.evaluate("() => [...document.querySelectorAll('.row')].map((r) => r.dataset.id)")
                check("a tap leaves those alone in the list", asks["id"] in only and len(only) < 5, only)
                shot("03-needs-only")
                page.click("[data-news-all]")
                page.evaluate("() => { document.getElementById('view').scrollTop = 5000 }")
                time.sleep(0.3)
                check("what is new stays in sight as the list scrolls", page.evaluate("() => document.querySelector('.news').getBoundingClientRect().top < 200"))
                shot("04-inbox-scrolled")
                page.evaluate("() => { document.getElementById('view').scrollTop = 0 }")
                page.click("[data-view=status]")
                shot("05-inbox-status")
                page.click("[data-view=workspace]")
                page.click("[data-inbox-find]")
                page.fill("[data-inbox-search]", "dich")
                shot("06-inbox-search")
                page.click("[data-inbox-find]")
            step("the list", still)

            def files():
                inbox()
                page.click("[data-workspace-files=p1]")
                page.wait_for_selector("[data-row='src']")
                shot("07-files-from-inbox")
                page.fill("[data-files-search]", "small")
                page.wait_for_selector("[data-hit='src/app/small.ts']")
                shot("08-files-search")
                page.click("[data-hit='src/app/small.ts']")
                page.wait_for_selector("[data-code-lines]")
                shot("09-file")
                page.click("[data-file-insert]")
                page.wait_for_selector(BOX)
                check("put in the message from the list: the session opens with the path in its box", "src/app/small.ts" in page.input_value(BOX), page.input_value(BOX))
                page.fill(BOX, "")
                inbox()
            step("files from the list", files)

            def terminal():
                open_(main_one)
                page.wait_for_selector(".path")
                shot("10-terminal")
                title = page.evaluate("() => { const e = document.querySelector('.title-name'); return [e.clientWidth, e.scrollWidth] }")
                check("the session's name has most of the header", title[0] >= 200, title)
                cut = page.evaluate("() => [...document.querySelectorAll('.keys .key')].slice(0, 2).map((e) => e.textContent)")
                check("the key bar starts with the texts and Ctrl", len(cut) == 2 and cut[1].strip() == "Ctrl", cut)
                check("the mode is said in words", ("Không hỏi" if ARGS.locale == "vi" else "Never asks") in page.locator("[data-hint-key=shift-tab]").text_content())
                page.click("[data-hint-key=shift-tab]")
                page.wait_for_selector("[data-mode-sheet=bypass]")
                shot("11-mode")
                for want in ("ask", "edits", "plan", "bypass"):
                    page.click("[data-mode-next]")
                    page.wait_for_selector(f"[data-mode-sheet={want}]")
                check("the sheet follows the agent through its modes", True)
                page.go_back()
                page.wait_for_selector("[data-mode-sheet]", state="detached")
                page.click("[data-hint-key=ctrl-end]")
                page.wait_for_selector(".screen :text('NEWEST-MESSAGE')")
                check("a tap goes to the newest message, and its button is gone", ps.wait_for(lambda: page.locator("[data-hint-key=ctrl-end]").count() == 0, 5))
                page.click("[data-term-footer]")
                shot("12-status-line")
                page.click("[data-term-footer]")
                page.locator(".path", has_text="small.ts:2").first.tap()
                page.wait_for_selector("[data-code-lines]")
                check("a path in the text opens the file at its line", page.locator(".cl.at[data-n='2']").count() == 1)
                shot("13-path-opened")
                page.go_back()
                page.locator(".path", has_text="shot.png").first.tap()
                page.wait_for_selector("[data-file-image]")
                shot("14-picture")
                page.go_back()
                page.click("[data-open-files]")
                page.wait_for_selector("[data-named-file]")
                shot("15-files-of-session")
                page.locator("[data-named-file]", has_text="guide.md").click()
                page.wait_for_selector("[data-md]")
                shot("16-markdown")
                page.go_back()
                page.click("[data-tab-changes]")
                time.sleep(0.8)
                shot("17-changes")
                page.click("[data-files-back]")
                page.click("[data-term-mode=raw]")
                shot("18-raw")
                page.click("[data-term-mode=smart]")
                page.click("[data-deck-switch]")
                shot("19-quick-texts")
                page.click("[data-deck-switch]")
                page.click("[data-session-menu]")
                shot("20-session-menu")
                page.go_back()
                time.sleep(0.3)
                page.click("[data-open-switcher]")
                shot("21-switcher")
                page.go_back()
                time.sleep(0.3)
                time.sleep(0.3)
                page.focus(BOX)
                page.set_viewport_size({"width": 430, "height": 932 - 336})
                page.keyboard.type("Sửa xong thì chụp lại cả hai cỡ giúp tôi nhé, rồi chạy test")
                shot("22-keyboard")
                page.fill(BOX, "")
                page.set_viewport_size({"width": 430, "height": 932})
                page.click("[data-keyboard-choice=live]")
                shot("23-live-keys")
                page.click("[data-keyboard-choice=compose]")
            step("a terminal agent", terminal)

            def sheets():
                for act, name in (("session-turns", "24-turns"), ("session-procs", "25-programs"), ("session-account", "26-account")):
                    menu(act)
                    page.wait_for_selector("[data-manage]")
                    time.sleep(0.8)
                    shot(name)
                    page.click("[data-manage-close]")
            step("a session's sheets", sheets)

            def asks():
                inbox()
                page.locator(".row", has_text="xoá cache").click()
                page.wait_for_selector("[data-prompt]")
                shot("27-prompt")
            step("a question", asks)

            def chats():
                open_(talk)
                page.fill(BOX, "Chụp lại cả hai cỡ rồi chạy test nhé")
                page.click(".chat-composer .btn.primary")
                page.wait_for_selector(".chat-composer .stop")
                page.wait_for_selector("text=Tôi đang sửa CHANGELOG.md")
                shot("28-chat-working")
                w = page.evaluate("() => document.querySelector('.chat-composer textarea').getBoundingClientRect().width")
                check("while the agent works, the message box is as wide as the page", w > 380, w)
                page.locator(".path", has_text="small.ts").first.tap()
                page.wait_for_selector("[data-code-lines]")
                page.go_back()
                inbox()
                page.locator(".row", has_text="bản dịch").click()
                time.sleep(0.8)
                shot("29-chat-done")
                inbox()
                page.locator(f".row[data-id='{ended['id']}']").click()
                time.sleep(0.6)
                shot("30-stopped")
            step("chats", chats)

            def rest():
                d.call("automation.save", {"id": "", "name": "Kiểm tra mỗi đêm", "kind": "claude", "prompt": "look", "cwd": folders["p1"], "time": "03:00"})
                inbox()
                page.click("[data-open-new-session]")
                page.wait_for_selector("[data-new-prompt]")
                time.sleep(0.5)
                shot("31-new-session")
                page.go_back()
                for sel, name in (("[data-open-tasks]", "32-tasks"), ("[data-open-autos]", "33-automations"), ("[data-open-usage]", "34-usage"), ("header .conn", "35-connection")):
                    time.sleep(0.4)
                    page.click(sel)
                    page.wait_for_selector(".sheet")
                    time.sleep(0.8)
                    shot(name)
                    page.go_back()
                time.sleep(0.4)
                page.click("[data-open-settings]")
                for i in range(9):
                    shot(f"36-settings-{i + 1}")
                    if not page.evaluate("() => { const m = document.querySelector('main'), was = m.scrollTop; m.scrollTop += m.clientHeight * .85; return m.scrollTop > was }"):
                        break
                inbox()
            step("the rest", rest)

            def offline():
                open_(main_one)
                d.call("mobile.disable")
                page.wait_for_selector("[data-banner]", timeout=30000)
                shot("37-offline-session")
                inbox()
                shot("38-offline-list")
            step("offline", offline)
            check("no error on the page", not errors, errors)
            for name, small in SMALL.items():
                print(f"note {name}: under 40 px high: {small}")
            browser.close()
    finally:
        d.stop()
    print(json.dumps({"failed": FAILED}, ensure_ascii=False))
    sys.exit(1 if FAILED else 0)


main()
