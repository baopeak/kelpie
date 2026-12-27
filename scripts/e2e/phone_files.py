"""The files of a session's project on the phone: a path tapped in the terminal, the tree, search, viewers, what changed, comments for the agent.

    python -X utf8 scripts/e2e/phone_files.py <kelpied> <out-dir>

<kelpied> is a DEBUG build with the phone client embedded, as for phone_scroll.py. Needs Playwright for Python with Chromium, Pillow, git, and ffmpeg
for the film (left out without it). Its own endpoint and data folder; the daemon it starts is stopped at the end. No agent and no model call: the
session is this script's own Python program, which prints paths and waits. The page is phone-sized Chromium, which is not iPhone Safari.

1. A path with a line opens the file at that line; one cut at its start and one that several files end in are found; a folder opens the tree.
2. Back takes one place at a time and leaves the session open.
3. A file of secrets and a file outside the project open like any other; one that is not there is refused.
4. Markdown, a picture, a PDF of three pages, a film and a sound are shown.
5. Search by a part of the path; a part of the path above a file leads to its folder.
6. What changed since the last commit, a file's difference, two comments on lines put in the message as one text.
7. `@` and a name in the box offers files; any file from the phone comes to the computer.
8. A file is edited and saved with its own line endings; one that changed meanwhile is not written over without asking; an edit waits while the
   person looks elsewhere. Files are made, renamed, uploaded into a folder and refused where something is already. (Nothing is deleted here: the
   trash is the real one of the computer.)
9. Changes are staged one by one, committed, published to a remote, pushed, put back, and a branch is made.
10. A menu's "don't ask again" has its button, and a tap on it reaches the terminal.
"""
import os
import shutil
import subprocess
import sys
import time
import wave

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phone_support as ps  # noqa: E402

if len(sys.argv) < 3:
    raise SystemExit(__doc__)
EXE, OUT = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
WORK = os.path.realpath(ps.isolate("phone-files"))
os.makedirs(OUT, exist_ok=True)
PORT = 48241
PROJ = os.path.join(WORK, "proj")
FAILED = []
FILM = shutil.which("ffmpeg") is not None


def check(what, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}" + ("" if ok else f"  [{str(detail)[:400]}]"), flush=True)
    if not ok:
        FAILED.append(what)
    return ok


def put(path, data):
    path = os.path.join(PROJ, path)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data if isinstance(data, bytes) else data.encode())
    return path


def pdf(pages):
    objs = ["<< /Type /Catalog /Pages 2 0 R >>", f"<< /Type /Pages /Count {pages} /Kids [{' '.join(f'{4 + 2 * i} 0 R' for i in range(pages))}] >>", "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"]
    for i in range(pages):
        text = f"BT /F1 60 Tf 80 500 Td (Page {i + 1}) Tj ET"
        objs += [f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents {5 + 2 * i} 0 R >>", f"<< /Length {len(text)} >>\nstream\n{text}\nendstream"]
    out, at = "%PDF-1.4\n", []
    for i, o in enumerate(objs):
        at.append(len(out))
        out += f"{i + 1} 0 obj\n{o}\nendobj\n"
    start = len(out)
    out += f"xref\n0 {len(objs) + 1}\n0000000000 65535 f \n" + "".join(f"{a:010} 00000 n \n" for a in at) + f"trailer << /Size {len(objs) + 1} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    return out


def project():
    from PIL import Image
    put("src/app/main.ts", "\n".join(f"export const value{i} = {i}; // line {i}" for i in range(1, 6001)))
    put("src/other/main.ts", "export {};\n")
    put("src/app/small.ts", "const one = 1;\nconst two = 2;\nconst three = 3;\n")
    put("docs/guide.md", "# The guide\n\nSee **src/app/small.ts** first.\n\n- one\n- two\n")
    put("docs/paper.pdf", pdf(3))
    put(".env", "SAMPLE=not-a-secret\n")
    put("docs/server.key", "a sample, no key\n")
    put("docs/dos.txt", b"one\r\ntwo\r\n")
    Image.new("RGB", (900, 500), "#285").save(os.path.join(PROJ, "docs", "shot.png"))
    with wave.open(os.path.join(PROJ, "docs", "beep.wav"), "wb") as w:
        w.setparams((1, 2, 8000, 0, "NONE", "")), w.writeframes(b"\0\0" * 8000)
    if FILM:
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc=s=320x240:d=2", "-c:v", "libvpx", os.path.join(PROJ, "docs", "clip.webm")], check=True)
    put("../outside.txt", "outside")

    def git(*a):
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", *a], cwd=PROJ, check=True, capture_output=True)
    git("init", "-q", "-b", "main"), git("add", "src", "docs"), git("commit", "-qm", "first")
    for k, v in (("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")):
        git("config", k, v)
    git("init", "-q", "--bare", os.path.join(WORK, "far.git")), git("remote", "add", "origin", os.path.join(WORK, "far.git"))
    put("src/app/small.ts", "const one = 1;\nconst two = 22;\nconst three = 3;\nconst four = 4;\n")
    put("src/new.ts", "export const fresh = true;\n")


PRINTS = r'''
import sys, time
for l in sys.argv[1:]:
    print(l)
sys.stdout.flush()
time.sleep(600)
'''


def git_out(*a, cwd=None):
    return subprocess.run(["git", *a], cwd=cwd or PROJ, check=True, capture_output=True, text=True, encoding="utf-8").stdout


def read(path):
    with open(os.path.join(PROJ, path), "rb") as f:
        return f.read()


def writing(page, d, shot, close):
    """Steps 8 and 9."""
    def act(name):
        page.click(f"[data-act='{name}']")

    def named(text):
        page.fill("[data-sheet-name]", text)
        page.click("[data-sheet-go]")

    def idle():
        page.wait_for_function("() => { const b = document.querySelector('[data-git-more]'); return b && !b.disabled; }", timeout=20000)

    page.click("[data-open-files]")
    page.locator("[data-row='docs']").tap()
    page.locator("[data-row='docs/dos.txt']").tap()
    page.click("[data-file-edit-start]")
    page.fill("[data-file-edit]", "one\nmiddle\ntwo\n")
    shot("11-edit")
    page.click("[data-files-back]")
    page.locator("[data-row='docs/dos.txt']").tap()
    check("an edit waits while the person looks elsewhere", page.locator("[data-file-edit]").input_value() == "one\nmiddle\ntwo\n")
    page.click("[data-file-save]")
    page.wait_for_selector("[data-file-edit]", state="detached")
    check("a file is saved with its own line endings", read("docs/dos.txt") == b"one\r\nmiddle\r\ntwo\r\n", read("docs/dos.txt"))
    page.click("[data-file-edit-start]")
    page.fill("[data-file-edit]", "from the phone\n")
    time.sleep(0.05)
    put("docs/dos.txt", "from the computer\n")
    page.click("[data-file-save]")
    page.wait_for_selector("[data-file-conflict]")
    shot("12-conflict")
    check("a file that changed meanwhile is not written over", read("docs/dos.txt") == b"from the computer\n")
    page.click("[data-overwrite]")
    page.wait_for_selector("[data-file-edit]", state="detached")
    check("unless the person says so", read("docs/dos.txt") == b"from the phone\r\n", read("docs/dos.txt"))
    page.click("[data-files-back]")

    page.click("[data-row-menu='docs']")
    page.wait_for_selector("[data-file-sheet='menu']")
    time.sleep(0.4)
    shot("13-menu")
    act("new-file")
    named("guide.md")
    page.wait_for_selector("[data-sheet-wrong]")
    check("a new file does not take the place of another", b"The guide" in read("docs/guide.md"))
    named("sub/made.txt")
    page.fill("[data-file-edit='docs/sub/made.txt']", "made on the phone\n")
    page.click("[data-file-save]")
    page.wait_for_selector("[data-file-edit]", state="detached")
    check("a new file opens to be written", read("docs/sub/made.txt") == b"made on the phone\n")
    page.click("[data-files-back]")
    page.click("[data-row-menu='docs/sub']")
    act("rename")
    named("docs/renamed")
    page.wait_for_selector("[data-row='docs/renamed']")
    check("a folder is renamed", os.path.isfile(os.path.join(PROJ, "docs", "renamed", "made.txt")))
    page.click("[data-row-menu='docs/renamed']")
    with page.expect_file_chooser() as chooser:
        act("upload")
    chooser.value.set_files([{"name": "tải lên.txt", "mimeType": "text/plain", "buffer": b"up"}])
    page.wait_for_selector("[data-row='docs/renamed/tải lên.txt']")
    check("a file goes into the folder under its own name", read("docs/renamed/tải lên.txt") == b"up")
    page.click("[data-row-menu='docs/renamed']")
    act("delete")
    page.wait_for_selector("[data-file-sheet='ask']")
    page.go_back()
    page.wait_for_selector(".sheet", state="detached")
    check("Back closes the question alone, and nothing is deleted", page.locator("[data-files-tree]").count() == 1 and os.path.isdir(os.path.join(PROJ, "docs", "renamed")))

    page.click("[data-tab-changes]")
    page.click("[data-stage='src/new.ts']")
    page.wait_for_selector("[data-change='src/new.ts'][data-staged='true']")
    page.fill("[data-commit-message]", "add new.ts\n\nfrom the phone")
    shot("14-commit")
    page.click("[data-commit]")
    page.wait_for_selector("[data-git-said='ok']")
    idle()
    check("only what is staged is committed", git_out("show", "--name-only", "--format=%s|%b", "HEAD").split() == ["add", "new.ts|from", "the", "phone", "src/new.ts"], git_out("show", "--name-only", "--format=%s|%b", "HEAD"))
    page.click("[data-push]")
    page.wait_for_selector("[data-push]", state="detached", timeout=20000)
    idle()
    check("the branch is published", git_out("rev-parse", "main", cwd=os.path.join(WORK, "far.git")) == git_out("rev-parse", "HEAD"))
    page.locator("[data-change='docs/dos.txt']").tap()
    page.click("[data-diff-discard]")
    page.click("[data-sheet-go]")
    page.wait_for_selector("[data-changes]")
    page.wait_for_selector("[data-change='docs/dos.txt']", state="detached")
    check("a change is put back", read("docs/dos.txt") == b"one\r\ntwo\r\n")
    hook = put("../proj/.git/hooks/pre-commit", "#!/bin/sh\necho the hook says no >&2\nexit 1\n")
    os.chmod(hook, 0o755)
    page.fill("[data-commit-message]", "all the rest")
    page.click("[data-commit]")
    said = page.wait_for_selector("[data-git-said='bad']", timeout=20000).inner_text()
    idle()
    shot("15-hook")
    check("a hook's refusal is shown, and the message kept", "the hook says no" in said and page.input_value("[data-commit-message]") == "all the rest", said)
    os.remove(hook)
    page.click("[data-commit]")
    page.wait_for_selector("[data-push]", timeout=20000)
    idle()
    check("all is committed when nothing is staged", git_out("status", "--porcelain") == "", git_out("status", "--porcelain"))
    page.click("[data-git-more]")
    time.sleep(0.4)
    shot("16-more")
    act("branches")
    act("new-branch")
    named("topic")
    page.wait_for_selector("[data-file-sheet]", state="detached")
    check("a branch is made", git_out("branch", "--show-current").strip() == "topic")
    close()
    log = str(d.call("mobile.audit", {"limit": 200}))
    check("what the phone changed is in its log", all(w in log for w in ("write docs/dos.txt", "rename docs/sub to docs/renamed", ": commit", "git push")), log)


ASKS = r'''
print("Bash(npm test)\n Do you want to proceed?\n \u276f 1. Yes\n   2. Yes, and don't ask again\n   3. No (esc)", flush=True)
input()
'''


def lasting(page, d, shot):
    """Step 10."""
    script = os.path.join(WORK, "asks.py")
    with open(script, "w", encoding="utf-8") as f:
        f.write(ASKS)
    made = d.call("session.create", {"kind": "custom", "args": [sys.executable, "-X", "utf8", script], "cwd": PROJ, "name": "Asks", "project_id": "p", "cols": 100, "rows": 30})
    page.go_back()
    page.click(f".row[data-id='{made['id']}']")
    page.wait_for_selector(".key-answer", timeout=30000)
    time.sleep(0.3)
    shot("17-lasting")
    names = page.eval_on_selector_all(".key-answer", "all => all.map((b) => b.getAttribute('aria-label') || b.textContent.trim())")
    check("a choice that lasts has its button, with its words", len(names) == 3 and "ask again" in names[1], names)
    page.locator(".key-answer").nth(1).tap()
    said = lambda: d.call("session.read", {"handle": made["handle"], "lines": 40})["text"].rstrip()  # noqa: E731
    ps.wait_for(lambda: said().endswith("2"), 10)
    check("and a tap on it reaches the terminal", said().endswith("2"), said())


def main():
    from playwright.sync_api import sync_playwright

    project()
    script = os.path.join(WORK, "prints.py")
    with open(script, "w", encoding="utf-8") as f:
        f.write(PRINTS)
    says = ["Edited src/app/main.ts:4321", "cut: …/app/small.ts", "either: main.ts", "folder: src/app/", "key: docs/server.key", "out: ../outside.txt", "none: docs/nowhere.txt", "md: docs/guide.md", "shown: docs/shot.png", "paper: " + os.path.join(PROJ, "docs", "paper.pdf"), "film: docs/clip.webm", "sound: docs/beep.wav", "web: https://example.com/x"]
    d = ps.Daemon(EXE).start()
    try:
        d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT})
        d.call("session.create", {"kind": "custom", "args": [sys.executable, "-X", "utf8", script, *says], "cwd": PROJ, "name": "Prints", "project_id": "p", "cols": 140, "rows": 30})
        with sync_playwright() as pw:
            browser = pw.chromium.launch()
            ctx = browser.new_context(viewport={"width": 390, "height": 780}, device_scale_factor=2, is_mobile=True, has_touch=True, locale="vi-VN", color_scheme="dark")
            page = ctx.new_page()
            page.set_default_timeout(8000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
            page.goto(d.call("mobile.pair_start")["url"])
            page.wait_for_selector("[data-stay-in-browser], [data-pair-name], .card input.field", timeout=20000)
            if page.locator("[data-stay-in-browser]").count():
                page.click("[data-stay-in-browser]")
            page.fill("[data-pair-name], .card input.field", "Reader")
            page.click("[data-pair-go], .card .btn.primary")
            code = page.wait_for_selector("[data-pair-code]").text_content()
            d.call("mobile.approve", {"id": ps.pending_request(d, "Reader")["id"], "allow": True, "code": code, "permission": "write"})
            page.wait_for_selector(".row[data-id]", timeout=30000)
            page.click(".row[data-id]")
            page.wait_for_selector("[data-path='docs/beep.wav']", timeout=15000)

            def shot(name):
                page.screenshot(path=os.path.join(OUT, f"{name}.png"))

            def tap(path):
                page.locator(f"[data-path={path!r}]").first.tap()

            def file(path):
                page.wait_for_selector(f"[data-file='{path}']")

            def close():
                # The tree at the bottom of the pile has Back alone: it is the same there.
                page.click("[data-files-close]" if page.locator("[data-files-close]").count() else "[data-files-back]")
                page.wait_for_selector(".files", state="detached")
            shot("1-terminal")
            check("a web address is a link", page.locator("a.path[href='https://example.com/x']").count() == 1)

            tap("src/app/main.ts")
            file("src/app/main.ts")
            row = page.wait_for_selector(".cl.at")
            time.sleep(0.4)
            box = row.bounding_box()
            check("a path with a line opens there", row.get_attribute("data-n") == "4321" and 0 < box["y"] < 780, (row.get_attribute("data-n"), box))
            check("a long file is not drawn whole", page.locator(".cl").count() < 1500, page.locator(".cl").count())
            shot("2-line")
            page.locator("[data-crumb]", has_text="app").tap()
            page.wait_for_selector("[data-row='src/app/small.ts']")
            check("a part of the path leads to its folder", page.locator("[data-row='src/app'].at").count() == 1)
            shot("3-tree")
            page.go_back()
            file("src/app/main.ts")
            page.go_back()
            page.wait_for_selector(".files", state="detached")
            check("Back takes one place at a time and stays in the session", page.locator("[data-path='main.ts']").count() == 1)

            tap("/app/small.ts")
            file("src/app/small.ts")
            check("a path cut at its start is found", True)
            close()
            tap("main.ts")
            page.wait_for_selector("[data-hit]")
            check("several are offered", page.locator("[data-hit]").count() == 2)
            page.locator("[data-hit='src/other/main.ts']").tap()
            file("src/other/main.ts")
            close()
            tap("src/app/")
            page.wait_for_selector("[data-row='src/app'].at")
            check("a folder opens the tree", True)
            close()
            tap("docs/nowhere.txt")
            check("a file that is not there says so", page.wait_for_selector("[data-files-error]").get_attribute("data-files-error") == "outside")
            close()
            outside = os.path.join(WORK, "outside.txt").replace("\\", "/")
            for path, at in (("docs/server.key", "docs/server.key"), ("../outside.txt", outside)):
                tap(path)
                file(at)
                page.wait_for_selector("[data-code-lines]")
                check(f"{path} opens", True)
                if at == outside:
                    page.locator("[data-crumb]").last.tap()
                    page.wait_for_selector(f"[data-row='{outside}']")
                    check("and so does the folder it is in", page.locator("[data-tree-up]").count() == 1)
                close()

            page.click("[data-open-files]")
            page.locator("[data-row='.env']").tap()
            page.wait_for_selector("[data-file='.env'] [data-code-lines]")
            check("so does .env from the tree", True)
            close()

            tap("docs/guide.md")
            page.wait_for_selector("[data-md] .md-h1")
            shot("4-markdown")
            check("a path in it can be tapped too", page.locator("[data-md] [data-path='src/app/small.ts']").count() == 1)
            page.locator("[data-md] [data-path]").first.tap()
            file("src/app/small.ts")
            close()
            tap("docs/shot.png")
            page.wait_for_function("() => document.querySelector('[data-file-image]')?.naturalWidth === 900")
            check("a picture is shown", True)
            page.locator("[data-file-image]").dblclick()
            check("two taps enlarge it", page.wait_for_selector(".zoomable").get_attribute("data-scale") == "2")
            close()
            page.locator(".path", has_text="paper.pdf").first.tap()
            page.wait_for_selector("[data-pdf-page='1'] canvas", timeout=20000)
            check("a PDF by its whole path, with its pages", page.locator("[data-pdf-page]").count() == 3)
            dark = page.evaluate("() => { const c = document.querySelector('[data-pdf-page] canvas'); const p = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; let n = 0; for (let i = 0; i < p.length; i += 4) if (p[i] < 100) n++; return n; }")
            check("and its text drawn", dark > 200, dark)
            shot("5-pdf")
            close()
            tap("docs/beep.wav")
            page.wait_for_function("() => document.querySelector('[data-file-audio]')?.duration === 1")
            check("a sound can be played", True)
            close()
            if FILM:
                tap("docs/clip.webm")
                page.wait_for_function("() => document.querySelector('[data-file-video]')?.videoWidth === 320")
                check("a film can be played", True)
                close()

            page.click("[data-open-files]")
            page.fill("[data-files-search]", "app small")
            page.wait_for_selector("[data-hit='src/app/small.ts']")
            check("search by parts of the path", page.locator("[data-hit]").first.get_attribute("data-hit") == "src/app/small.ts")
            page.click("[data-tab-changes]")
            page.wait_for_selector("[data-change='src/app/small.ts']")
            shot("6-changes")
            check("what changed, with its lines", "+2" in page.locator("[data-change='src/app/small.ts']").inner_text() and page.locator("[data-change='src/new.ts']").count() == 1)
            page.locator("[data-change='src/app/small.ts']").tap()
            page.wait_for_selector(".cl.d-add")
            for line, words in ((".cl.d-add >> nth=0", "why 22?"), (".cl.d-del >> nth=0", "keep this")):
                page.locator(line).tap()
                page.fill("[data-note-box] textarea", words)
                if words == "why 22?":
                    shot("7-comment")
                page.click("[data-note-add]")
            shot("8-diff")
            page.click("[data-notes-send]")
            page.wait_for_selector(".files", state="detached")
            box = page.locator(".send-row > textarea")
            text = box.input_value()
            check("the comments are in the message, with their places", "src/app/small.ts:2 `const two = 22;`: why 22?" in text and "(removed line)" in text, text)
            shot("9-message")

            box.fill("")
            box.press_sequentially("look at @smal", delay=20)
            page.wait_for_selector("[data-at-hits] .at-hit")
            shot("10-at")
            page.locator(".at-hit").first.tap()
            check("@ completes a file's path", box.input_value() == "look at @src/app/small.ts ", box.input_value())
            box.fill("")
            page.set_input_files("[data-photo-input]", [{"name": "crash log.txt", "mimeType": "text/plain", "buffer": b"boom"}])
            ps.wait_for(lambda: "crash-log.txt" in box.input_value(), 15)
            path = box.input_value().strip().strip('"')
            check("any file comes to the computer", os.path.isfile(path) and open(path, "rb").read() == b"boom", path)
            writing(page, d, shot, close)
            lasting(page, d, shot)
            check("nothing on the page is wider than the phone", page.evaluate("() => document.documentElement.scrollWidth <= innerWidth"))
            check("no script error", not errors, errors)
            browser.close()
    finally:
        d.stop()
    print(f"\n{len(FAILED)} failed" if FAILED else "\nall passed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
