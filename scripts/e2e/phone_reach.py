"""What a phone reaches beyond the session on screen: a local page, another machine's files, the accounts and chats Kelpie's window keeps, a message
written with no connection, and what Android shares.

    python -X utf8 scripts/e2e/phone_reach.py <kelpied> <out-dir>

<kelpied> is a DEBUG build with the phone client embedded, as for phone_files.py. Needs Playwright for Python with Chromium, git, and for the SSH part
`paramiko` (KELPIE_SSH_TEST_PYTHON: a Python that has it). Its own endpoint, data and SSH folder; what it starts is stopped at the end. No agent, no
account and no model call: the chat is this script's own stand-in for Codex, and this script answers in place of Kelpie's window. The page is phone-sized
Chromium, which is not iPhone Safari, and Android's Share sheet is the request it makes.

1. A tap on `http://localhost:…` in the terminal opens the page in the phone's browser, with a WebSocket; without the link nobody gets in.
2. A Codex chat's model and mode are picked, and go with the next message.
3. Usage shows the accounts and what is left; a session changes account; a stopped chat goes on; a conversation is forked.
4. A message written while the computer is out of reach waits, can be taken back, and goes out once when it is there again.
5. What is shared goes to the session picked.
6. The files and the repository of a session over SSH: tree, search, edit, stage, commit, and deleting for good.
"""
import asyncio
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
WORK = os.path.realpath(ps.isolate("phone-reach"))
os.makedirs(OUT, exist_ok=True)
PORT, WEB, SSH = 48261, 48262, 48263
PROJ, FAR = os.path.join(WORK, "proj"), os.path.join(WORK, "far")
HERE = os.path.dirname(os.path.abspath(__file__))
FAILED = []

# A development server: a page that says which host it was asked for, and an echo over a WebSocket. It refuses any other host, as Vite does.
SITE = f'''
import asyncio, http
import websockets
PAGE = b"<title>Dev</title><p id=a>hello</p><script>const w = new WebSocket(`ws://${{location.host}}/hmr`); w.onopen = () => w.send('live'); w.onmessage = (e) => document.getElementById('a').textContent += ' ' + e.data + ' ' + location.pathname</script>"
def answer(c, req):
    if req.headers.get("Host") != "localhost:{WEB}":
        return c.respond(http.HTTPStatus.FORBIDDEN, "blocked host")
    if req.headers.get("Upgrade"):
        return None
    r = c.respond(http.HTTPStatus.OK, PAGE.decode())
    del r.headers["Content-Type"]
    r.headers["Content-Type"] = "text/html"
    return r
async def echo(ws):
    async for m in ws:
        await ws.send(m)
async def main():
    async with websockets.serve(echo, "127.0.0.1", {WEB}, process_request=answer):
        print("ready: http://localhost:{WEB}/shop?x=1", flush=True)
        await asyncio.Future()
asyncio.run(main())
'''

# The stand-in for Codex's app server: what its thread and models are, and a file of every turn it was given.
CODEX = '''
import json, sys
def out(m):
    print(json.dumps(m), flush=True)
out({"id": "kelpie-init", "result": {}})
out({"id": "kelpie-thread", "result": {"thread": {"id": "t1", "turns": []}, "model": "gpt-a", "reasoningEffort": "medium", "sandbox": {"type": "workspaceWrite", "networkAccess": True}}})
levels = [{"reasoningEffort": e} for e in ("low", "medium", "high")]
out({"id": "kelpie-models", "result": {"data": [{"id": "gpt-a", "displayName": "GPT A", "isDefault": True, "supportedReasoningEfforts": levels}, {"id": "gpt-b", "displayName": "GPT B", "defaultReasoningEffort": "high", "supportedReasoningEfforts": levels}]}})
n = 0
for line in sys.stdin:
    m = json.loads(line)
    if m.get("method") != "turn/start":
        continue
    open(sys.argv[1], "a", encoding="utf-8").write(json.dumps(m["params"]) + "\\n")
    n += 1
    out({"id": m["id"], "result": {"turn": {"id": f"u{n}"}}})
    out({"method": "turn/started", "params": {"turn": {"id": f"u{n}"}}})
    out({"method": "turn/completed", "params": {"turn": {"id": f"u{n}", "status": "completed"}}})
'''


def check(what, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {what}" + ("" if ok else f"  [{str(detail)[:1500]}]"), flush=True)
    if not ok:
        FAILED.append(what)


class Window(threading.Thread):
    """In the place of Kelpie's window (`app/src/lib/phone-ask.ts`): it says which accounts there are, and starts what is asked for."""

    def __init__(self, d):
        super().__init__(daemon=True)
        self.d, self.asked, self.ready, self.account = d, [], threading.Event(), None

    def run(self):
        loop = asyncio.ProactorEventLoop() if os.name == "nt" else asyncio.new_event_loop()
        try:
            loop.run_until_complete(self.main(loop))
        except (OSError, asyncio.IncompleteReadError):
            pass  # The daemon stopped.

    def send(self, method, params, rid=None):
        body = json.dumps({"id": rid, "method": method, "params": params}).encode()
        self.w.write(struct.pack("<I", len(body) + 1) + bytes([ps.kc.KIND_JSON]) + body)

    async def main(self, loop):
        reader = asyncio.StreamReader(limit=2**24)
        proto = asyncio.StreamReaderProtocol(reader)
        tr, _ = await (loop.create_pipe_connection(lambda: proto, ps.kc.endpoint()) if os.name == "nt" else loop.create_unix_connection(lambda: proto, ps.kc.endpoint()))
        self.w = asyncio.StreamWriter(tr, proto, reader, loop)
        self.send("auth", {"token": ps.kc.user_token(), "client": "app"}, 1)
        self.send("provider.register", {"kind": "browser"}, 2)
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
            elif m.get("method") == "phone.ask":
                self.asked.append(m["params"])
                try:
                    reply = {"result": await loop.run_in_executor(None, self.answer, m["params"])}
                except Exception as e:  # noqa: BLE001
                    reply = {"error": {"message": str(e)}}
                self.send("provider.reply", {"preq": m["preq"], **reply})

    def answer(self, p):
        if p["op"] == "accounts":
            one = lambda id, label, used: {"id": id, "label": label, "active": id == self.account, "plan": "Max", "expired": False, "at": 1, "windows": [{"label": "5h", "model": None, "used": used, "resets_at": int(time.time() * 1000) + 3600_000}]}  # noqa: E731
            return {"agents": [{"agent": "codex", "accounts": [one(None, "Default", 90), one("w", "w•••", 20)]}], "session": {"account": self.account} if p.get("id") else None}
        if p["op"] == "account_switch":
            self.account = p["account"]
            return {"id": p["id"]}
        if p["op"] == "fork" and p["where"] == "worktree":
            raise RuntimeError("Not a git repository")
        return {"id": self.start_chat(p["op"])}

    def start_chat(self, name):
        return self.d.call("session.create", {"kind": "codex", "cwd": PROJ, "chat_argv": self.argv, "name": name, "project_id": "p"})["id"]


def host():
    """This machine as a host over SSH: Git Bash behind `ssh_test_server.py`. None without paramiko."""
    py = os.environ.get("KELPIE_SSH_TEST_PYTHON", sys.executable)
    if subprocess.run([py, "-c", "import paramiko"], capture_output=True).returncode:
        return None
    ssh, data = os.path.join(WORK, "ssh-test"), os.path.join(os.environ["KELPIE_DATA_DIR"], "ssh")
    for p in (ssh, data, os.path.join(WORK, "home", ".ssh")):
        os.makedirs(p, exist_ok=True)
        if os.name == "nt":
            subprocess.run(["icacls", p, "/inheritance:r", "/grant:r", f"{os.environ['USERNAME']}:(OI)(CI)F", "/grant:r", "SYSTEM:(OI)(CI)F", "/grant:r", "Administrators:(OI)(CI)F"], capture_output=True, check=True)
    key, host_key, q = os.path.join(ssh, "id"), os.path.join(ssh, "host_key"), lambda p: '"' + p.replace("\\", "/") + '"'
    subprocess.run([os.path.join(os.environ.get("SystemRoot", ""), "System32", "OpenSSH", "ssh-keygen.exe") if os.name == "nt" else "ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key], check=True)
    server = subprocess.Popen([py, os.path.join(HERE, "ssh_test_server.py"), str(SSH), key + ".pub", host_key], env={**os.environ, "KELPIE_TEST_HOME": os.path.join(WORK, "home")}, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    server.stdout.readline()
    with open(os.path.join(data, "config"), "w") as f:
        f.write(f"Host far-box\n  HostName 127.0.0.1\n  Port {SSH}\n  User tester\n  IdentityFile {q(key)}\n  IdentitiesOnly yes\n  IdentityAgent none\n  StrictHostKeyChecking no\n  UserKnownHostsFile {q(os.path.join(ssh, 'known'))}\n  GlobalKnownHostsFile none\n")
    return server


def git(folder, *a):
    return subprocess.run(["git", "-C", folder, "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", *a], check=True, capture_output=True, text=True, encoding="utf-8").stdout


def main():
    from playwright.sync_api import sync_playwright

    for p in (PROJ, os.path.join(FAR, "src")):
        os.makedirs(p)
    write = lambda p, text: open(p, "w", encoding="utf-8", newline="").write(text)  # noqa: E731
    write(os.path.join(FAR, "src", "main.ts"), "one\n"), write(os.path.join(FAR, "it's here.md"), "# Far\n")
    git(FAR, "init", "-q", "-b", "main")
    for k, v in (("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")):
        git(FAR, "config", k, v)
    git(FAR, "add", "."), git(FAR, "commit", "-qm", "first")
    site, codex, turns = os.path.join(WORK, "site.py"), os.path.join(WORK, "codex.py"), os.path.join(WORK, "turns.txt")
    write(site, SITE), write(codex, CODEX)
    given = lambda: [json.loads(x) for x in open(turns, encoding="utf-8")] if os.path.exists(turns) else []  # noqa: E731
    server = host()

    d = ps.Daemon(EXE).start()
    try:
        d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT})
        term = lambda name, *args: d.call("session.create", {"kind": "custom", "args": [sys.executable, "-X", "utf8", *args], "cwd": PROJ, "name": name, "project_id": "p", "cols": 100, "rows": 30})  # noqa: E731
        web = term("Web", "-u", site)
        echo = term("Echo", "-u", "-c", "import sys\nprint('ready', flush=True)\nfor l in sys.stdin: print('got', l.strip(), flush=True)")
        window = Window(d)
        window.argv = [sys.executable, "-u", codex, turns]
        chat = window.start_chat("Talk")
        window.start()
        window.ready.wait(10)
        posix = lambda p: "/" + p[0].lower() + p[2:].replace("\\", "/") if os.name == "nt" else p  # noqa: E731
        if server:
            far = d.call("session.create", {"kind": "shell", "cwd": posix(FAR), "name": "Far", "remote": {"dest": "far-box", "config": os.path.join(os.environ["KELPIE_DATA_DIR"], "ssh", "config")}, "cols": 100, "rows": 30})
        said = lambda s: d.call("session.read", {"handle": s["handle"], "lines": 40})["text"]  # noqa: E731
        ps.wait_for(lambda: "ready" in said(web) and "ready" in said(echo), 20)

        with sync_playwright() as pw:
            browser = pw.chromium.launch()
            ctx = browser.new_context(viewport={"width": 390, "height": 780}, device_scale_factor=2, is_mobile=True, has_touch=True, locale="en-US", color_scheme="dark")
            page = ctx.new_page()
            page.set_default_timeout(10000)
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

            def show(id):
                for _ in range(5):  # Back goes through the sessions opened before this one.
                    if page.locator(".row[data-id]").count():
                        break
                    page.click("header [data-back]")
                    page.wait_for_timeout(400)
                page.click(f".row[data-id='{id}']")

            def menu(act):
                page.click("[data-session-menu]")
                page.click(f"[data-act='{act}']")

            def closed():
                page.wait_for_selector(".sheet", state="detached")
                page.wait_for_timeout(100)

            def until(expr, secs=10):
                """`wait_for_function` polls with `eval`, which the page's policy refuses."""
                if not ps.wait_for(lambda: page.evaluate(expr), secs):
                    page.screenshot(path=os.path.join(OUT, "stopped-here.png"))
                    raise SystemExit(f"never true: {expr}")

            def back():
                """The phone's Back over a sheet, once the sheet has its entry in the history."""
                until("history.state?.over === true")
                page.go_back()
                closed()

            # 1. a local page
            show(web["id"])
            page.locator("[data-local]").first.click()
            link = page.wait_for_selector("[data-open-link]")
            shot("1-local-page")
            href = link.get_attribute("href")
            with ctx.expect_page() as opened:
                link.click()
            site_page = opened.value
            site_page.wait_for_function("document.getElementById('a')?.textContent.includes('live')", timeout=10000)
            check("a local page opens on the phone at its path, with its live connection", site_page.inner_text("#a") == "hello live /shop" and site_page.url.endswith("/shop?x=1"), site_page.url)
            stranger = browser.new_context()
            got = stranger.request.get(site_page.url)
            check("another browser does not get in", got.status == 403, got.status)
            stranger.close()
            check("the link has the way in, and the page's address has not", "/__kelpie/" in href and "__kelpie" not in site_page.url)
            site_page.close()
            closed()

            # 2. Codex: model and mode
            show(chat)
            page.wait_for_selector(".chat-composer textarea")
            page.click("[data-session-menu]")
            page.wait_for_selector("[data-act='setting-model']")
            shot("2-codex-settings")
            page.click("[data-act='setting-model']")
            page.click("[data-act='pick-gpt-b']")
            closed()
            menu("setting-mode")
            page.click("[data-act='pick-full-access']")
            page.wait_for_selector("[data-sheet-go]")
            page.click("[data-sheet-go]")
            closed()
            page.click("[data-session-menu]")
            now = page.locator("[data-act='setting-model']").inner_text()
            check("the model picked is shown", "GPT B" in now, now)
            back()
            page.fill(".chat-composer textarea", "first")
            page.click(".chat-composer .send-row .btn.primary")
            ps.wait_for(lambda: len(given()) == 1, 8)
            t = given()[0] if given() else {}
            check("Codex gets the model, its effort and the mode with the turn", (t.get("model"), t.get("effort"), t.get("approvalPolicy"), t.get("sandboxPolicy")) == ("gpt-b", "high", "never", {"type": "dangerFullAccess"}), t)

            # 3. what the window does
            menu("session-account")
            page.wait_for_selector("[data-plan='codex:w']")
            plan = page.locator("[data-plan='codex:default']").inner_text()
            check("what is left of a plan is shown", "10% left" in plan, plan)
            shot("3-accounts")
            page.click("[data-account='w']")
            page.click("[data-sheet-go]")
            closed()
            check("a session changes account in the window", any(a["op"] == "account_switch" and a["account"] == "w" and a["id"] == chat for a in window.asked), window.asked)
            menu("session-fork-worktree")
            page.click("[data-sheet-go]")
            wrong = page.wait_for_selector("[data-sheet-wrong]").inner_text()
            check("a fork that cannot be made says why, in the window's words", "Not a git repository" in wrong, wrong)
            back()
            menu("session-stop")
            page.click("[data-sheet-go]")
            page.wait_for_selector("[data-resume-chat]")
            shot("4-stopped-chat")
            page.click("[data-resume-chat]")
            page.wait_for_selector(".chat-composer textarea:not([disabled])")
            again = page.evaluate("history.state.s")
            check("a stopped chat goes on in the session the window started", again != chat and any(a["op"] == "chat_resume" and a["id"] == chat for a in window.asked), again)

            # 4. no connection
            show(echo["id"])
            page.wait_for_selector(".send-row > textarea")
            show(again)
            page.wait_for_selector(".chat-composer textarea")
            before = len(given())
            d.call("mobile.disable")
            until("document.querySelector('.conn')?.dataset.state !== 'live'", 15)
            for text in ("later one", "taken back", "later two"):
                page.fill(".chat-composer textarea", text)
                page.click(".chat-composer .send-row .btn.primary")
                until("document.querySelector('.chat-composer textarea').value === ''")
            chip = page.locator(".chat-composer .chip")
            check("messages written with no connection wait in sight", chip.count() == 3 and "Waiting" in chip.first.inner_text(), chip.all_inner_texts())
            shot("5-waiting")
            page.locator(".chat-composer .chip", has_text="taken back").locator(".link-btn").first.click()
            back = page.input_value(".chat-composer textarea")
            check("one is taken back into the box", back == "taken back" and chip.count() == 2, back)
            page.fill(".chat-composer textarea", "")
            show(echo["id"])
            page.fill(".send-row > textarea", "typed later")
            page.locator(".send-row > .btn.primary").click()
            page.reload()
            d.call("mobile.enable", {"ip": "127.0.0.1", "port": PORT})
            ps.wait_for(lambda: len(given()) >= before + 2, 40)
            time.sleep(2.5)
            texts = [t["input"][0]["text"] for t in given()[before:]]
            check("they go out by themselves, once and in order, past a reload", texts == ["later one", "later two"], texts)
            ps.wait_for(lambda: "got typed later" in said(echo), 10)
            check("a terminal's text waits the same way", said(echo).count("got typed later") == 1, said(echo))

            # 5. Android's Share sheet
            until("navigator.serviceWorker?.controller !== undefined && document.querySelector('.conn')?.dataset.state !== 'reconnecting'", 30)
            page.evaluate("navigator.serviceWorker.ready.then(() => true)")
            answer = page.evaluate("""async () => {
              const f = new FormData();
              f.set('text', 'Look at this https://example.com/bug');
              f.append('files', new File(['the log'], 'crash log.txt', { type: 'text/plain' }));
              const r = await fetch('/share', { method: 'POST', body: f });
              return r.url;
            }""")
            check("the app takes what is shared itself", answer.endswith("/?shared=1"), answer)
            page.goto(f"http://127.0.0.1:{PORT}/?shared=1")
            page.wait_for_selector("[data-shared]", timeout=30000)
            shot("6-shared")
            page.click(f"[data-shared-to='{again}']")
            typed = lambda: page.locator(".chat-composer textarea").input_value() if page.locator(".chat-composer textarea").count() else ""  # noqa: E731
            for _ in range(60):
                if "crash-log.txt" in typed():
                    break
                page.wait_for_timeout(250)
            box = typed()
            path = next((w for w in box.replace('"', " ").split() if w.endswith("crash-log.txt")), "")
            check("the file is on the computer, its path and the text are in the box, and nothing was sent", "https://example.com/bug" in box and os.path.exists(path) and open(path).read() == "the log" and len(given()) == before + 2, box)
            check("it is offered once", page.evaluate("caches.has('kelpie-shared')") is False and "shared" not in page.url, page.url)
            page.fill(".chat-composer textarea", "")

            # 6. another machine
            if not server:
                print("skip the files of another machine: no Python with paramiko", flush=True)
            else:
                show(far["id"])
                page.click("[data-open-files]")
                page.wait_for_selector("[data-row='src']", timeout=30000)
                shot("7-far-tree")
                page.click("[data-row='src']")
                page.click("[data-row='src/main.ts']")
                page.click("[data-file-edit-start]")
                page.locator("[data-file-edit]").first.fill("one\ntwo\n")
                page.click("[data-file-save]")
                page.wait_for_selector("[data-file-save]", state="detached")
                check("a file of another machine is edited", open(os.path.join(FAR, "src", "main.ts"), newline="").read() == "one\ntwo\n")
                page.click("[data-files-back]")
                page.fill("[data-files-search]", "it's")
                page.wait_for_selector("text=it's here.md")
                check("a file there is found by its name", page.locator("text=it's here.md").count() >= 1)
                page.fill("[data-files-search]", "")
                page.click("[data-tab-changes]")
                page.click("[data-stage='src/main.ts']")
                until("!!document.querySelector(\"[data-change='src/main.ts'][data-staged='true']\")", 30)
                shot("8-far-changes")
                page.fill("[data-commit-message]", "from the phone: it's \"done\"")
                page.click("[data-commit]")
                page.wait_for_selector("[data-git-said='ok']", timeout=20000)
                check("a commit is made there", git(FAR, "log", "-1", "--format=%s").strip() == "from the phone: it's \"done\"", git(FAR, "log", "-2", "--format=%s"))
                page.locator("[role='tab']").first.click()
                page.click("[data-row-menu=\"it's here.md\"]")
                page.click("[data-act='delete']")
                words = page.wait_for_selector("[data-file-sheet='ask']").inner_text()
                check("deleting there says that it is for good", "for good" in words and "far-box" in words, words)
                page.click("[data-sheet-go]")
                closed()
                check("the file is gone, and nothing is left beside it", os.listdir(FAR).count("it's here.md") == 0 and not [f for _, _, fs in os.walk(FAR) for f in fs if "kelpie-" in f], os.listdir(FAR))
            check("no error on the page", not errors, errors)
            browser.close()
    finally:
        d.stop()
        if server:
            server.terminate()
    print(f"\n{'FAILED: ' + ', '.join(FAILED) if FAILED else 'all passed'}")
    return 1 if FAILED else 0


if __name__ == "__main__":
    raise SystemExit(main())
