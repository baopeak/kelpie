"""The phone client under a finger: the phone's Back, sheets, the inbox and a reload.

    python -X utf8 scripts/e2e/phone_touch.py <kelpied> <out-dir>

<kelpied> is a DEBUG build with the phone client embedded, as for phone_scroll.py. Needs Playwright for Python with Chromium. Its own endpoint and
data folder; the daemon it starts is stopped at the end. No agent and no model call: the sessions are this script's own Python programs.
The page is phone-sized Chromium with real touch events (CDP), which is not iPhone Safari.

1. The phone's Back closes a sheet, and the session under it stays open; a second Back leaves the session.
2. The inbox comes back where it was left, and a view opened from a scrolled inbox starts at its top.
3. A row can be tapped while its session's news arrives (the row under the finger is the same element, in the same place).
4. A sheet slides away by its grabber; a prompt typed in it is still there when it opens again, also after a reload.
5. A reload comes back to the session; pulling down at the top of the list does not load the page again.
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phone_support as ps  # noqa: E402

if len(sys.argv) < 3:
    raise SystemExit(__doc__)
EXE, OUT = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
WORK = os.path.realpath(ps.isolate("phone-touch"))
os.makedirs(OUT, exist_ok=True)
PORT = 48237
FAILED = []
PROJ = os.path.join(WORK, "proj")
os.makedirs(PROJ)
BUSY = os.path.join(WORK, "busy.py")
with open(BUSY, "w", encoding="utf-8") as f:
    f.write("import sys, time\nn = 0\nwhile True:\n    n += 1\n    print(f'{sys.argv[1]} step {n}', flush=True)\n    time.sleep(0.3)\n")


def check(what, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}" + ("" if ok else f"  [{str(detail)[:400]}]"), flush=True)
    if not ok:
        FAILED.append(what)
    return ok


def main():
    from playwright.sync_api import sync_playwright

    d = ps.Daemon(EXE).start()
    try:
        d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT})
        d.call("mobile.set_projects", {"projects": {"p": "Touch"}})
        d.call("mobile.set_launch", {"projects": [{"id": "p", "name": "Touch", "path": PROJ}], "agents": [{"kind": "claude", "label": "Claude Code"}]})
        for i in range(12):
            d.call("session.create", {"kind": "custom", "args": [sys.executable, BUSY, f"s{i}"], "cwd": PROJ, "name": f"Session {i:02d}", "project_id": "p", "cols": 80, "rows": 24})
        with sync_playwright() as pw:
            browser = pw.chromium.launch()
            ctx = browser.new_context(viewport={"width": 390, "height": 700}, device_scale_factor=2, is_mobile=True, has_touch=True, locale="en-US", color_scheme="dark")
            page = ctx.new_page()
            page.set_default_timeout(8000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            cdp = ctx.new_cdp_session(page)
            page.goto(d.call("mobile.pair_start")["url"])
            page.wait_for_selector("[data-stay-in-browser], [data-pair-name], .card input.field", timeout=20000)
            if page.locator("[data-stay-in-browser]").count():
                page.click("[data-stay-in-browser]")
            page.fill("[data-pair-name], .card input.field", "Toucher")
            page.click("[data-pair-go], .card .btn.primary")
            code = page.wait_for_selector("[data-pair-code]").text_content()
            d.call("mobile.approve", {"id": ps.pending_request(d, "Toucher")["id"], "allow": True, "code": code, "permission": "write"})
            page.wait_for_selector(".row[data-id]", timeout=30000)
            time.sleep(0.5)

            def shot(name):
                page.screenshot(path=os.path.join(OUT, f"{name}.png"))

            def touch(kind, x=0, y=0):
                cdp.send("Input.dispatchTouchEvent", {"type": kind, "touchPoints": [] if kind == "touchEnd" else [{"x": x, "y": y}]})

            def drag(x, y, by, steps=10):
                touch("touchStart", x, y)
                for i in range(1, steps + 1):
                    touch("touchMove", x, y + by * i / steps)
                    time.sleep(0.02)
                touch("touchEnd")
                time.sleep(0.4)

            def top():
                return page.evaluate("() => document.getElementById('view').scrollTop")

            def back():
                page.evaluate("() => history.back()")
                time.sleep(0.4)

            in_session = lambda: page.locator(".screen").count() == 1  # noqa: E731
            sheets = lambda: page.locator(".sheet").count()  # noqa: E731

            drag(200, 520, -260)
            left = top()
            check("the list scrolls with the finger", left > 100, left)
            box = page.evaluate("() => { for (const r of document.querySelectorAll('.row[data-id]')) { const b = r.getBoundingClientRect(); if (b.top > 200) return {id: r.dataset.id, x: b.left + 80, y: b.top + b.height / 2} } }")
            page.evaluate("id => { window.__row = document.querySelector(`.row[data-id='${id}']`) }", box["id"])
            touch("touchStart", box["x"], box["y"])
            time.sleep(1.2)
            kept = page.evaluate("() => window.__row.isConnected && window.__row.getBoundingClientRect().top")
            touch("touchEnd")
            check("the row under a finger stays while sessions work", kept is not False, kept)
            time.sleep(0.8)  # A long touch may open it already.
            if not in_session():
                b = page.evaluate("() => { for (const r of document.querySelectorAll('.row[data-id]')) { const b = r.getBoundingClientRect(); if (b.top > 200) return {x: b.left + 80, y: b.top + b.height / 2} } }")
                touch("touchStart", b["x"], b["y"])
                time.sleep(0.12)
                touch("touchEnd")
            try:
                page.wait_for_selector(".screen")
            except Exception:
                pass
            check("a tap on a row opens its session", in_session())
            check("a view opened from a scrolled list starts at its top", top() == 0, top())
            name = page.locator(".title-name").text_content()

            page.click("[data-open-switcher]")
            page.wait_for_selector("[data-session-switcher]")
            time.sleep(0.4)
            order = "() => [...document.querySelectorAll('[data-switch-session]')].map(x => x.dataset.switchSession).join()"
            before = page.evaluate(order)
            time.sleep(1.5)
            check("the switcher's rows keep their order while open", page.evaluate(order) == before)
            shot("1-switcher")
            back()
            check("Back closes the sheet and stays in the session", sheets() == 0 and in_session() and page.locator(".title-name").text_content() == name, sheets())
            page.click("[data-open-switcher]")
            time.sleep(0.4)
            page.locator(".switcher-sheet > .btn").last.click()
            time.sleep(0.4)
            check("closed by its button, the session is still open", sheets() == 0 and in_session())
            page.reload()
            try:
                page.wait_for_selector(".screen", timeout=15000)
            except Exception:
                pass
            check("a reload comes back to the session", in_session() and page.locator(".title-name").text_content() == name)
            back()
            time.sleep(0.4)
            check("the next Back leaves the session", not in_session() and page.locator(".row[data-id]").count() > 5)

            page.evaluate("() => { document.getElementById('view').scrollTop = 220 }")
            time.sleep(0.3)
            was = top()
            page.evaluate("() => [...document.querySelectorAll('.row[data-id]')].at(-1).click()")
            page.wait_for_selector(".screen")
            back()
            check("back in the inbox, the list is where it was", abs(top() - was) < 3 and was > 100, f"{was} then {top()}")

            page.click("[data-open-new-session]")
            page.wait_for_selector("[data-new-prompt]")
            page.fill("[data-new-prompt]", "a prompt half written")
            time.sleep(0.4)
            y = page.evaluate("() => document.querySelector('.sheet').getBoundingClientRect().top")
            drag(195, y + 12, 40)
            check("a small pull on the grabber springs back", sheets() == 1 and page.evaluate("() => document.querySelector('.sheet').style.transform") == "")
            shot("2-new-session")
            drag(195, y + 12, 170)
            check("pulled down by its grabber, the sheet goes", sheets() == 0, sheets())
            page.reload()
            page.wait_for_selector(".row[data-id]", timeout=15000)
            page.click("[data-open-new-session]")
            page.wait_for_selector("[data-new-prompt]")
            check("what was typed in it is still there", page.input_value("[data-new-prompt]") == "a prompt half written")
            back()
            check("Back closes it in the inbox too", sheets() == 0 and page.locator(".row[data-id]").count() > 5)

            page.click("[data-open-tasks]")
            page.wait_for_selector("[data-tasks-sheet]")
            page.locator("[data-tasks-sheet] .actions .btn.primary").click()
            page.fill("[data-task-title]", "half a task")
            page.locator("[data-tasks-sheet] .actions .btn").last.click()
            time.sleep(0.3)
            check("the form's Back goes to the list of tasks", sheets() == 1 and page.locator("[data-task-title]").count() == 0)
            back()

            page.evaluate("() => { window.__same = true; document.getElementById('view').scrollTop = 0 }")
            drag(200, 250, 380)
            time.sleep(0.8)
            check("a pull at the top of the list does not load the page again", page.evaluate("() => window.__same === true"))
            check("nothing pulls the page itself", page.evaluate("() => getComputedStyle(document.documentElement).overscrollBehaviorY") == "none")
            check("no script error", not errors, errors)
            browser.close()
    finally:
        d.stop()
    print(f"\n{len(FAILED)} failed" if FAILED else "\nall passed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
