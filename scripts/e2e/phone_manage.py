"""Managing sessions from the phone: names, stop, start again, close, search, programs and their pages, turns taken back, commands, automations, usage.

    python -X utf8 scripts/e2e/phone_manage.py <kelpied> <out-dir>

<kelpied> is a DEBUG build with the phone client embedded, as for phone_files.py. Needs Playwright for Python with Chromium, and git. Its own endpoint
and data folder; the daemon it starts is stopped at the end. No agent and no model call: the sessions are this script's own Python programs, one of them in the
place of Claude Code. The
page is phone-sized Chromium, which is not iPhone Safari. Kelpie's window is not open here, so a page asked for is refused with its address.

1. The inbox finds a session by a word of its name, without its marks.
2. The menu of a session renames it, stops it, starts it again and closes it, here and on the computer.
3. A program the session started is listed with its port; its page is offered on the phone, and asked for on the computer; it is stopped, and the session goes on.
4. A turn shows its files and lines and is undone; a file changed since is undone only when that is asked for.
5. `/` in the box offers the agent's commands, and a tap completes one.
6. A Claude chat's mode, effort and model are chosen from its menu; bypass is asked about first. A session starts in a new worktree.
7. An automation is listed, turned off and on; all are paused. Usage opens.
8. Back closes one sheet at a time.
"""
import json
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phone_support as ps  # noqa: E402

if len(sys.argv) < 3:
    raise SystemExit(__doc__)
EXE, OUT = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
WORK = os.path.realpath(ps.isolate("phone-manage"))
os.makedirs(OUT, exist_ok=True)
PORT, WEB = 48251, 48252
PROJ = os.path.join(WORK, "proj")
FAILED = []

# The stand-in for an agent: it serves a page, and each line it is given is a turn that writes two files.
AGENT = f'''
import subprocess, sys, time
subprocess.Popen([sys.executable, "-m", "http.server", "{WEB}", "--bind", "127.0.0.1"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
print("the stand-in is ready", flush=True)
for line in sys.stdin:
    for i in range(8):
        print("working", i, flush=True)
        time.sleep(0.25)
        if i == 4:
            for name in ("a.txt", "b.txt"):
                with open(name, "w", newline="") as f:
                    f.write("two\\n")
    print("done", flush=True)
'''


# The stand-in for a Claude chat: it says what it can be set to, and answers a change as Claude Code does.
CHAT = '''
import json, sys
def out(m):
    print(json.dumps(m), flush=True)
def answer(id, response):
    out({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": response}})
answer("kelpie-init", {"commands": [], "current_permission_mode": "default", "models": [
    {"value": "default", "displayName": "Default", "supportedEffortLevels": ["low", "high"]}, {"value": "opus", "displayName": "Opus", "supportedEffortLevels": ["low", "high"]}]})
for line in sys.stdin:
    m = json.loads(line)
    r = m.get("request", {})
    open(sys.argv[1], "a").write(json.dumps(r) + "\\n")
    answer(m.get("request_id"), {k: r[k] for k in ("model", "mode") if k in r})
'''


def check(what, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}" + ("" if ok else f"  [{str(detail)[:1500]}]"), flush=True)
    if not ok:
        FAILED.append(what)


def main():
    from playwright.sync_api import sync_playwright

    home, bin_ = os.path.join(WORK, "claude-home"), os.path.join(WORK, "bin")
    for p in (PROJ, home, bin_):
        os.makedirs(p)
    agent = os.path.join(bin_, "agent.py")
    with open(agent, "w", encoding="utf-8") as f:
        f.write(AGENT)
    with open(os.path.join(bin_, "claude.cmd"), "w") as f:
        f.write(f'@echo off\r\n"{sys.executable}" -X utf8 "{agent}"\r\n')
    if os.name != "nt":
        with open(os.path.join(bin_, "claude"), "w") as f:
            f.write(f'#!/bin/sh\nexec "{sys.executable}" "{agent}"\n')
        os.chmod(os.path.join(bin_, "claude"), 0o755)
    os.environ.update({"CLAUDE_CONFIG_DIR": home, "PATH": bin_ + os.pathsep + os.environ["PATH"]})
    path = lambda name: os.path.join(PROJ, name)  # noqa: E731

    def put(name, text):
        with open(path(name), "w", encoding="utf-8", newline="") as f:
            f.write(text)

    def read(name):
        with open(path(name), encoding="utf-8", newline="") as f:
            return f.read()
    put("a.txt", "one\n"), put("b.txt", "one\n")
    for a in (["init", "-q"], ["config", "core.autocrlf", "false"], ["add", "."], ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "first"]):
        subprocess.run(["git", *a], cwd=PROJ, check=True, capture_output=True)

    d = ps.Daemon(EXE).start()
    try:
        d.call("checkpoint.set_enabled", {"enabled": True})
        d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT})
        new = lambda name, *args: d.call("session.create", {"kind": "custom", "args": [sys.executable, "-X", "utf8", *args], "cwd": PROJ, "name": name, "project_id": "p", "cols": 100, "rows": 30})  # noqa: E731
        web = d.call("session.create", {"kind": "claude", "cwd": PROJ, "name": "Máy chủ thử", "project_id": "p", "cols": 100, "rows": 30})
        said = lambda: d.call("session.read", {"handle": web["handle"], "lines": 60})["text"]  # noqa: E731
        ps.wait_for(lambda: "the stand-in is ready" in said(), 15)
        if "the stand-in is ready" not in said():
            raise SystemExit("the stand-in did not start: " + said())
        for i in range(5):
            new(f"Other {i}", "-c", "import time; print('hi', flush=True); time.sleep(600)")
        d.call("automation.save", {"id": "", "name": "Nightly check", "kind": "claude", "prompt": "look", "cwd": PROJ, "time": "03:00"})
        chat_py, asked = os.path.join(WORK, "chat.py"), os.path.join(WORK, "asked.txt")
        with open(chat_py, "w", encoding="utf-8") as f:
            f.write(CHAT)
        chat = d.call("session.create", {"kind": "claude", "cwd": PROJ, "chat_argv": [sys.executable, "-u", chat_py, asked], "name": "Talk", "project_id": "p"})
        d.call("mobile.set_launch", {"projects": [{"id": "p", "name": "Proj", "path": PROJ}], "agents": [{"kind": "claude", "label": "Claude Code"}]})
        rows = lambda: {s["id"]: s for s in d.call("session.list")}  # noqa: E731
        with sync_playwright() as pw:
            browser = pw.chromium.launch()
            page = browser.new_context(viewport={"width": 390, "height": 780}, device_scale_factor=2, is_mobile=True, has_touch=True, locale="vi-VN", color_scheme="dark").new_page()
            page.set_default_timeout(8000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(d.call("mobile.pair_start")["url"])
            page.wait_for_selector("[data-stay-in-browser], [data-pair-name], .card input.field", timeout=20000)
            if page.locator("[data-stay-in-browser]").count():
                page.click("[data-stay-in-browser]")
            page.fill("[data-pair-name], .card input.field", "Boss")
            page.click("[data-pair-go], .card .btn.primary")
            code = page.wait_for_selector("[data-pair-code]").text_content()
            d.call("mobile.approve", {"id": ps.pending_request(d, "Boss")["id"], "allow": True, "code": code, "permission": "write"})
            page.wait_for_selector(".row[data-id]", timeout=30000)

            def shot(name):
                time.sleep(0.35)
                page.screenshot(path=os.path.join(OUT, f"{name}.png"))

            def menu(act):
                page.click("[data-session-menu]")
                page.click(f"[data-act='{act}']")

            shot("1-inbox")
            page.click("[data-inbox-find]")
            page.fill("[data-inbox-search]", "may chu")
            check("a session is found without its marks", page.locator(".row[data-id]").count() == 1, page.locator(".row[data-id]").count())
            page.click(".row[data-id]")
            page.click("[data-session-menu]")
            shot("2-menu")
            page.click("[data-act='session-rename']")
            page.fill("[data-sheet-name]", "Web server")
            page.click("[data-sheet-go]")
            ps.wait_for(lambda: rows()[web["id"]]["name"] == "Web server", 8)
            check("a session is renamed on the computer", rows()[web["id"]]["name"] == "Web server")
            page.wait_for_selector("[data-file-sheet]", state="detached")

            menu("session-procs")
            for _ in range(10):
                try:
                    page.wait_for_selector(f"[data-port='{WEB}']", timeout=1500)
                    break
                except Exception:
                    page.locator("[data-manage] .btn").nth(-2).click()
            shot("3-programs")
            page.click(f"[data-port='{WEB}']")
            check("a page is offered on the phone first", "/__kelpie/" in (page.wait_for_selector("[data-open-link]").get_attribute("href") or ""))
            page.click("[data-act='open-there']")
            note = page.wait_for_selector("[data-page-note]").inner_text()
            check("a page is asked for, and a closed window is said with the address", f"localhost:{WEB}" in note or f"127.0.0.1:{WEB}" in note, note)
            page.click(f"[data-proc]:has([data-port='{WEB}']) [data-kill]")
            page.go_back()
            page.wait_for_selector("[data-file-sheet]", state="detached")
            check("Back closes the question alone", page.locator("[data-manage='procs']").count() == 1)
            page.click(f"[data-proc]:has([data-port='{WEB}']) [data-kill]")
            page.click("[data-sheet-go]")
            page.wait_for_selector(f"[data-port='{WEB}']", state="detached", timeout=20000)
            check("a program is stopped and its session goes on", rows()[web["id"]]["alive"])
            page.click("[data-manage-close]")

            menu("session-stop")
            page.click("[data-sheet-go]")
            ps.wait_for(lambda: not rows()[web["id"]]["alive"], 10)
            check("a session is stopped", not rows()[web["id"]]["alive"])
            page.wait_for_selector("[data-file-sheet]", state="detached")
            page.wait_for_selector(".readonly")
            menu("session-restart")
            page.click("[data-sheet-go]")
            ps.wait_for(lambda: rows()[web["id"]]["alive"], 10)
            check("and started again", rows()[web["id"]]["alive"])
            page.wait_for_selector("[data-file-sheet]", state="detached")
            page.wait_for_selector(".send-row")

            menu("session-turns")
            ps.wait_for(lambda: d.call("checkpoint.list", {"session": web["id"]})["records"], 15)
            page.wait_for_selector("[data-manage='turns'] p")
            page.click("[data-manage-close]")
            box = page.locator(".send-row > textarea")
            box.press_sequentially("/rew", delay=30)
            page.wait_for_selector("[data-slash='rewind']")
            shot("8-commands")
            page.locator("[data-slash='rewind']").tap()
            check("a command is completed", box.input_value() == "/rewind ", box.input_value())
            # A turn: something typed, files changed, then quiet.
            time.sleep(1)
            box.fill("go")
            page.click(".send-row > .btn.primary")
            turned = lambda: [r for r in d.call("checkpoint.list", {"session": web["id"]})["records"] if r.get("base")]  # noqa: E731
            ps.wait_for(turned, 25)
            check("the computer kept the turn", len(turned()) == 1, (d.call("checkpoint.list", {"session": web["id"]}), rows()[web["id"]]["status"], said()[-300:], read("a.txt")))
            put("b.txt", "three\n")
            menu("session-turns")
            page.click("[data-turn]")
            page.click("[data-turn-file='a.txt']")
            page.wait_for_selector("[data-turn-diff='a.txt'] .d-add")
            shot("4-turn")
            page.click("[data-undo]")
            page.click("[data-sheet-go]")
            page.wait_for_selector("[data-file-sheet]", state="detached")
            check("an undo leaves what changed since", (read("a.txt"), read("b.txt")) == ("one\n", "three\n"), (read("a.txt"), read("b.txt")))
            page.locator("[data-turn]").last.click()
            page.click("[data-undo-all]")
            page.click("[data-sheet-go]")
            page.wait_for_selector("[data-file-sheet]", state="detached")
            check("unless that is asked for", read("b.txt") == "one\n", read("b.txt"))
            page.click("[data-manage-close]")

            menu("session-close")
            shot("5-close")
            page.click("[data-sheet-go]")
            page.wait_for_selector("[data-open-autos]")
            check("a session is closed here and there", web["id"] not in rows() and page.locator(f".row[data-id='{web['id']}']").count() == 0)

            page.click("[data-open-autos]")
            page.wait_for_selector("[data-auto]")
            shot("6-automations")
            page.click("[data-auto-on='1']")
            page.wait_for_selector("[data-auto-on='0']:not([disabled])")
            check("an automation is turned off", not d.call("automation.list")[0]["enabled"])
            page.click("[data-auto-on='0']")
            page.wait_for_selector("[data-auto-on='1']:not([disabled])")
            page.click("[data-autos-pause]")
            ps.wait_for(lambda: d.call("automation.state")["paused"], 8)
            check("and all are paused", d.call("automation.state")["paused"])
            page.go_back()
            page.wait_for_selector("[data-manage]", state="detached")
            page.click("[data-open-usage]")
            page.wait_for_selector("[data-manage='usage'] p.muted")
            shot("7-usage")
            page.click("[data-manage-close]")

            page.click(f".row[data-id='{chat['id']}']")
            for setting, value, shown in (("effort", "high", "high"), ("model", "opus", "Opus"), ("mode", "plan", "")):
                menu(f"setting-{setting}")
                if setting == "mode":
                    shot("9-mode")
                page.click(f"[data-act='pick-{value}']")
                page.wait_for_selector("[data-file-sheet]", state="detached")
                time.sleep(0.6)
                page.click("[data-session-menu]")
                # Back is the sheet's own once its entry is in the history, a moment after it opens.
                page.wait_for_function("() => history.state?.over")
                said_now = page.locator(f"[data-act='setting-{setting}']").inner_text()
                page.go_back()
                page.wait_for_selector("[data-file-sheet]", state="detached")
                with open(asked, encoding="utf-8") as f:
                    lines = f.read()
                check(f"{setting} is changed, and shown", value in lines and ": " in said_now and shown in said_now, (lines, said_now))
            menu("setting-mode")
            page.click("[data-act='pick-bypassPermissions']")
            page.wait_for_selector("[data-sheet-go]")
            check("bypass waits for a yes", "bypass" not in open(asked, encoding="utf-8").read())
            page.click("[data-sheet-go]")
            page.wait_for_selector("[data-file-sheet]", state="detached")
            check("and is then set", ps.wait_for(lambda: "bypassPermissions" in open(asked, encoding="utf-8").read(), 5))
            page.go_back()
            page.click("[data-open-new-session]")
            page.wait_for_selector("[data-new-worktree]")
            page.fill("[data-new-prompt]", "Fix the login")
            page.check("[data-new-worktree]")
            shot("10-new")
            page.click("[data-new-start]")
            made = ps.wait_for(lambda: next((s for s in rows().values() if "proj-worktrees" in s["cwd"]), None), 20)
            check("a session starts in its own worktree", made and os.path.exists(os.path.join(made["cwd"], ".git")), made)
            page.wait_for_selector("[data-new-session]", state="detached")
            log = json.dumps(d.call("mobile.audit", {"limit": 200}))
            check("what the phone did is in its log", all(w in log for w in ("rename to Web server", ": stop", ": restart", "undo turn", ": close", "pause automations on")), log)
            check("nothing on the page is wider than the phone", page.evaluate("() => document.documentElement.scrollWidth <= innerWidth"))
            check("no script error", not errors, errors)
            browser.close()
    finally:
        d.stop()
    print(f"\n{len(FAILED)} failed" if FAILED else "\nall passed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
