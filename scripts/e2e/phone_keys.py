"""The phone client's two keyboards, a picture for the agent, and "needs you", over a terminal session.

    python -X utf8 scripts/e2e/phone_keys.py <kelpied> <out-dir>

<kelpied> is a DEBUG build with the phone client embedded, as for phone_scroll.py. Needs Playwright for Python with Chromium. Its own endpoint and
data folder; the daemon it starts is stopped at the end. No agent and no model call: the session is this script's own Python program, which writes
down every byte it reads. The page is phone-sized Chromium; an input method is imitated through CDP (`Input.imeSetComposition`), which is not an
iPhone's own keyboard.

1. Write and send: nothing reaches the terminal until Enter.
2. Live: letters, Telex composition, Backspace on an empty field, Enter, arrows, Ctrl on the bar and a hardware keyboard's Ctrl land at once.
3. Fast typing lands whole and in order; an Enter comes in a read of its own.
4. A held key repeats and stops with the finger. The choice of keyboard is there after a reload.
5. A picture comes to the computer, smaller, and its path into the box. The card about alerts can be put away.
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phone_support as ps  # noqa: E402

if len(sys.argv) < 3:
    raise SystemExit(__doc__)
EXE, OUT = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
WORK = os.path.realpath(ps.isolate("phone-keys"))
os.makedirs(OUT, exist_ok=True)
PORT = 48239
FAILED = []
GOT = os.path.join(WORK, "got.txt")
READER = os.path.join(WORK, "reader.py")
with open(READER, "w", encoding="utf-8") as f:
    f.write(r'''
import ctypes, os, sys
from ctypes import wintypes
if os.name == "nt":
    k = ctypes.windll.kernel32
    h = k.GetStdHandle(-10)
    k.SetConsoleMode(h, 0x0200)  # raw, with escape sequences
    k.SetConsoleCP(65001)
    def read():
        b, n = ctypes.create_string_buffer(4096), wintypes.DWORD()
        k.ReadFile(h, b, 4096, ctypes.byref(n), None)
        return b.raw[:n.value]
else:
    import tty
    tty.setraw(0)
    read = lambda: os.read(0, 4096)
print("ready", flush=True)
while True:
    d = read()
    with open(sys.argv[1], "a", encoding="ascii") as f:
        f.write(d.hex() + "\n")
    print("read", len(d), end="\r\n", flush=True)
''')


def check(what, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}" + ("" if ok else f"  [{str(detail)[:400]}]"), flush=True)
    if not ok:
        FAILED.append(what)
    return ok


def reads():
    try:
        with open(GOT, encoding="ascii") as f:
            return [bytes.fromhex(x) for x in f.read().split("\n") if x]
    except FileNotFoundError:
        return []


def main():
    from playwright.sync_api import sync_playwright

    d = ps.Daemon(EXE).start()
    try:
        d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT})
        d.call("session.create", {"kind": "custom", "args": [sys.executable, READER, GOT], "cwd": WORK, "name": "Reader", "project_id": "p", "cols": 80, "rows": 24})
        with sync_playwright() as pw:
            browser = pw.chromium.launch()
            ctx = browser.new_context(viewport={"width": 390, "height": 780}, device_scale_factor=2, is_mobile=True, has_touch=True, locale="vi-VN", color_scheme="dark")
            page = ctx.new_page()
            page.set_default_timeout(8000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            cdp = ctx.new_cdp_session(page)
            page.goto(d.call("mobile.pair_start")["url"])
            page.wait_for_selector("[data-stay-in-browser], [data-pair-name], .card input.field", timeout=20000)
            if page.locator("[data-stay-in-browser]").count():
                page.click("[data-stay-in-browser]")
            page.fill("[data-pair-name], .card input.field", "Typist")
            page.click("[data-pair-go], .card .btn.primary")
            code = page.wait_for_selector("[data-pair-code]").text_content()
            d.call("mobile.approve", {"id": ps.pending_request(d, "Typist")["id"], "allow": True, "code": code, "permission": "write"})
            page.wait_for_selector(".row[data-id]", timeout=30000)
            time.sleep(0.5)
            seen = 0

            def new(first=True, settle=0.7):
                """The reads since the last look, once nothing more comes; `first`: something is expected, and a busy computer may take its time."""
                nonlocal seen
                until = time.time() + 5
                while first and len(reads()) == seen and time.time() < until:
                    time.sleep(0.05)
                last, at = len(reads()), time.time()
                while time.time() - at < settle:
                    time.sleep(0.05)
                    if len(reads()) != last:
                        last, at = len(reads()), time.time()
                got = reads()[seen:]
                seen += len(got)
                return got

            def shot(name):
                page.screenshot(path=os.path.join(OUT, f"{name}.png"))

            shot("1-inbox")
            card = page.locator("[data-alerts-card]")
            if card.count():
                page.click("[data-alerts-card-away]")
                check("the card about alerts can be put away", card.count() == 0)
            page.click(".row[data-id]")
            page.wait_for_selector("[data-keyboard]")
            new(False)
            check("the keyboard is write-and-send at first", page.get_attribute("[data-keyboard]", "data-keyboard") == "compose")
            page.locator(".send-row > textarea").fill("xin chào")
            check("written text stays on the phone", b"".join(new(False, 1.5)) == b"")
            shot("2-compose")
            page.locator(".send-row > textarea").press("Enter")
            got = new()
            check("and goes whole, then Enter", b"".join(got) == "xin chào\r".encode(), got)

            page.click("[data-keyboard-choice=live]")
            page.click("[data-live-field]")
            check("live: the field has the focus", page.evaluate("() => document.activeElement?.hasAttribute('data-live-input')"))
            page.keyboard.type("ls", delay=60)
            got = new()
            check("live: letters land without Enter", b"".join(got) == b"ls", got)
            shot("3-live")
            page.keyboard.press("Backspace")
            check("live: Backspace takes a letter", b"".join(new()) == b"\x7f")
            page.keyboard.press("Enter")
            check("live: Enter", b"".join(new()) == b"\r")
            page.keyboard.press("Backspace")
            page.keyboard.press("Backspace")
            check("live: Backspace works on an empty field", b"".join(new()) == b"\x7f\x7f")
            for step in ("t", "ti", "tie", "tiê", "tiên", "tiêng", "tiếng"):
                cdp.send("Input.imeSetComposition", {"text": step, "selectionStart": len(step), "selectionEnd": len(step)})
                time.sleep(0.05)
            cdp.send("Input.insertText", {"text": "tiếng"})
            page.keyboard.type(" v")
            line = []
            for ch in b"".join(new()).decode():
                line.pop() if ch == "\x7f" and line else line.append(ch)
            check("live: a word composed in Telex comes out right", "".join(line) == "tiếng v", line)
            page.keyboard.press("ArrowUp")
            page.keyboard.press("Tab")
            page.keyboard.press("Escape")
            got = b"".join(new())
            check("live: arrow, Tab and Esc", got in (b"\x1b[A\t\x1b", b"\x1bOA\t\x1b"), got)
            page.keyboard.press("Control+r")
            check("live: a hardware keyboard's Ctrl+R", b"".join(new()) == b"\x12")
            ctrl = page.locator(".keys .key", has_text="Ctrl")
            if check("the bar has Ctrl", ctrl.count() > 0):
                ctrl.first.click()
                page.keyboard.type("a")
                got = b"".join(new())
                check("live: Ctrl on the bar, then a letter", got == b"\x01", got)
                page.keyboard.type("b")
                check("live: Ctrl held for one key only", b"".join(new()) == b"b")
            text = "the quick brown fox jumps over the lazy dog 0123456789"
            t0 = time.time()
            page.keyboard.type(text, delay=8)
            page.keyboard.press("Enter")
            got = new()
            check("live: fast typing lands whole and in order", b"".join(got) == text.encode() + b"\r", got)
            check("live: Enter comes by itself, not as a paste's end", got[-1:] == [b"\r"], got)
            print(f"     {len(text)} letters in {len(got)} reads, {time.time() - t0:.1f} s with the wait", flush=True)

            up = page.locator("[data-key=up]").first.bounding_box()
            x, y = up["x"] + up["width"] / 2, up["y"] + up["height"] / 2
            cdp.send("Input.dispatchTouchEvent", {"type": "touchStart", "touchPoints": [{"x": x, "y": y}]})
            time.sleep(1.2)
            cdp.send("Input.dispatchTouchEvent", {"type": "touchEnd", "touchPoints": []})
            got = b"".join(new())
            n = got.count(b"A")
            check("a held arrow repeats and stops", 4 <= n <= 14, n)
            check("the phone's keyboard stays up under the bar", page.evaluate("() => document.activeElement?.hasAttribute('data-live-input')"))
            page.locator("[data-key=up]").first.tap()
            check("a tap is one press", b"".join(new()).count(b"A") == 1)

            page.reload()
            page.wait_for_selector("[data-keyboard]", timeout=15000)
            check("the live keyboard is remembered", page.get_attribute("[data-keyboard]", "data-keyboard") == "live")
            page.click("[data-keyboard-choice=compose]")

            page.evaluate("""async () => {
                const c = document.createElement('canvas'); c.width = 3000; c.height = 1500;
                const g = c.getContext('2d'); g.fillStyle = '#285'; g.fillRect(0, 0, 3000, 1500); g.fillStyle = '#fff'; g.font = '200px sans-serif'; g.fillText('screenshot', 300, 800);
                const b = await new Promise((r) => c.toBlob(r, 'image/png'));
                const t = new DataTransfer(); t.items.add(new File([b], 'IMG_1.png', {type: 'image/png'}));
                const i = document.querySelector('[data-photo-input]'); i.files = t.files; i.dispatchEvent(new Event('change', {bubbles: true}));
            }""")
            box = page.locator(".send-row > textarea")
            ps.wait_for(lambda: "phone-photos" in box.input_value(), 15)
            path = box.input_value().strip().strip('"')
            check("a picture's path comes into the box", os.path.isfile(path), (path, page.locator("[data-photo]").get_attribute("data-photo"), page.locator(".send").inner_text()))
            if os.path.isfile(path):
                from PIL import Image
                with Image.open(path) as im:
                    check("scaled down, as a JPEG", im.size == (2000, 1000) and im.format == "JPEG", (im.size, im.format))
            check("and nothing was sent", b"".join(new(False, 1.5)) == b"")
            shot("4-picture")
            check("nothing on the page is wider than the phone", page.evaluate("() => document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll('.send-row > *')].every((e) => e.getBoundingClientRect().right <= innerWidth + 1)"))
            check("no script error", not errors, errors)
            browser.close()
    finally:
        d.stop()
    print(f"\n{len(FAILED)} failed" if FAILED else "\nall passed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
