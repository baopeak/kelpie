"""E2E: the sidebar tells sessions of one project apart, and closing a file goes back to the session it was opened from.

    python -u -X utf8 scripts/e2e/session_labels.py <scratch-dir> <debug kelpie.exe>

The app is plain `cargo build -p kelpie` (dev mode: it loads the Vite dev server on port 1427, which this script starts from the
repository; the port must be free). Its own daemon (`kelpied` next to the app) runs on an endpoint and data folder of this process
only, and is stopped by its PID. Needs tauri-driver (PATH or ~/.cargo/bin) and msedgedriver matching the WebView2.

"claude" is a stand-in on PATH (scripts/e2e/fake_tui_agent.py) whose terminal title stays "Claude Code"; its hooks are reported by this
script, with conversation files written here (sample data). No account or network is used.

1. Four sessions sent the same brief by `/goal`: each row has its number and the folder only its brief names; the second line is what
   was last asked of it, and the model only where the project's sessions differ in it.
2. A file opened from the second tab and closed with the tab's close button: what is typed next reaches the second session, not the last.
"""
import json
import os
import shutil
import socket
import subprocess
import sys
import time
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import phone_support as ps  # noqa: E402

args = [a for a in sys.argv[1:] if not a.startswith("--")]
if len(args) < 2:
    raise SystemExit(__doc__)
scratch = os.path.abspath(args[0])
app = os.path.abspath(args[1])
kelpied = os.path.join(os.path.dirname(app), "kelpied.exe" if os.name == "nt" else "kelpied")
REPO = os.path.abspath(os.path.join(HERE, "..", ".."))
os.makedirs(scratch, exist_ok=True)
WORK = os.path.join(scratch, f"labels-{os.getpid()}")
BIN = os.path.join(WORK, "bin")
os.makedirs(BIN, exist_ok=True)
with open(os.path.join(BIN, "claude.cmd"), "w", encoding="utf-8") as f:
    f.write(f'@echo off\r\ntitle Claude Code\r\n"{sys.executable}" "{os.path.join(HERE, "fake_tui_agent.py")}" "{WORK}\\%KELPIE_SESSION_ID%.log"\r\n')

DATA = ps.isolate("labels")
ENDPOINT = os.environ["KELPIE_ENDPOINT"]
assert ENDPOINT.startswith("kelpie-labels-")
os.environ["KELPIE_DAEMON_PATH"] = kelpied
os.environ["KELPIE_E2E"] = "1"
os.environ["CLAUDE_CONFIG_DIR"] = os.path.join(WORK, "claude-home")
os.environ["PATH"] = BIN + os.pathsep + os.environ.get("PATH", "")
os.environ.pop("KELPIE_ALLOW_REAL_DAEMON", None)

from smoke_support import Run, native_driver, native_driver_hint, tauri_driver  # noqa: E402

NATIVE, TAURI_DRIVER = native_driver(), tauri_driver()
if not NATIVE or not TAURI_DRIVER:
    raise SystemExit(f"needs tauri-driver (PATH or ~/.cargo/bin) and {native_driver_hint()}")
for what, path in (("app", app), ("daemon next to the app", kelpied)):
    if not os.path.exists(path):
        raise SystemExit(f"no {what}: {path}")

S = "window.__kelpie.store"
results = []
procs = {}


def check(name, ok, detail=""):
    results.append((name, bool(ok)))
    detail = str(detail).encode("ascii", "replace").decode()
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail[:400]}]" if detail else ""), flush=True)


def until(fn, timeout=30, step=0.25):
    end = time.time() + timeout
    while time.time() < end:
        try:
            v = fn()
            if v:
                return v
        except Exception:  # noqa: BLE001
            pass
        time.sleep(step)
    return None


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def port_open(p):
    for host in ("127.0.0.1", "::1"):
        try:
            socket.create_connection((host, p), 0.5).close()
            return True
        except OSError:
            pass
    return False


FOLDERS = ["261224-steel-tube", "261224-red-ring", "261224-cold-house", "261224-west-harbor"]
ROWS_JS = """return [...document.querySelectorAll('.session-row')].map(r => ({ id: r.dataset.rowSession, handle: r.querySelector('.handle')?.textContent,
  name: r.querySelector('.name')?.textContent, line: r.querySelector('.model')?.textContent }))"""


def report(d, sid, conv, event, **more):
    """What `kelpied hook claude` sends for a session."""
    payload = {"hook_event_name": event, "session_id": conv, "transcript_path": os.path.join(WORK, conv + ".jsonl"), **more}
    d.call("hook.report", {"session_id": sid, "agent": "claude", "payload": payload})


def typed(sid):
    try:
        with open(os.path.join(WORK, sid + ".log"), encoding="utf-8") as f:
            return f.read()
    except FileNotFoundError:
        return ""


def scenario(run, d):
    w = run.d
    w.set_window_size(1300, 860)
    w._req("POST", w.s("/timeouts"), {"script": 60000})
    w.js(f"{S}.setSettings({{ shortcutHints: false, tips: false }})")
    pid = w.js(f"return {S}.addProject(arguments[0])", WORK)
    w.js(f"{S}.switchProject(arguments[0])", pid)
    ids = []
    for folder in FOLDERS:
        info = w.js_async(f"const done = arguments[arguments.length-1]; {S}.newSession(arguments[0], 'claude').then(done, (e) => done(String(e)));", pid)
        ids.append(info["id"])
        brief = f"Make one long film for the channel Sample Films, in English. Folder: `content/items/{folder}`.\n\nRead `plans/rules/plan.md` first."
        with open(os.path.join(WORK, f"conv-{folder}.jsonl"), "w", encoding="utf-8") as f:
            f.write(json.dumps({"type": "user", "message": {"content": f"<command-name>/goal</command-name><command-args>{brief}</command-args>"}}, separators=(",", ":")) + "\n")  # compact, as Claude Code writes it
    until(lambda: w.js(f"return arguments[0].every(id => /Claude Code/.test({S}.sessions[id]?.title ?? ''))", ids), 30)
    check("set-up: every session's own title is only the agent's name", w.js(f"return arguments[0].every(id => /Claude Code/.test({S}.sessions[id]?.title ?? ''))", ids), w.js(f"return arguments[0].map(id => {S}.sessions[id]?.title)", ids))
    run.shot("01-before-the-prompts")

    for sid, folder in zip(ids, FOLDERS):
        report(d, sid, f"conv-{folder}", "SessionStart", model="claude-opus-5-6")
        report(d, sid, f"conv-{folder}", "PreToolUse")
    want = [f.split("-", 1)[1] for f in FOLDERS]
    rows = until(lambda: (lambda r: r if [x["name"] for x in r] == want else None)(w.js(ROWS_JS)), 15) or w.js(ROWS_JS)
    check("each row is named by the folder only its brief names", [x["name"] for x in rows] == want, rows)
    handles = {s["id"]: s["handle"] for s in d.call("session.list", {})}
    check("each row shows the number agents use", [x["handle"] for x in rows] == [f"#{handles[x['id']]}" for x in rows], rows)

    asked = ["Draw the cover", "Render the last scene", "Check the voice", "Upload the film"]
    for sid, folder, text in zip(ids, FOLDERS, asked):
        report(d, sid, f"conv-{folder}", "UserPromptSubmit", prompt=text)
    rows = until(lambda: (lambda r: r if [x["line"] for x in r] == asked else None)(w.js(ROWS_JS)), 15) or w.js(ROWS_JS)
    check("the second line is what was last asked, without the model they share", [x["line"] for x in rows] == asked, rows)
    run.shot("02-told-apart")
    report(d, ids[3], f"conv-{FOLDERS[3]}", "SessionStart", model="claude-sonnet-5-6")
    line = until(lambda: (lambda x: x if "sonnet" in x else None)(w.js(ROWS_JS)[3]["line"]), 10)
    check("a session on another model says so", line == "sonnet-5-6 · Upload the film", line)

    # 2. The file.
    with open(os.path.join(WORK, "film.md"), "w", encoding="utf-8") as f:
        f.write("# Sample film\n")
    second = w.js(f"return {S}.paneLocation(arguments[0])", ids[1])
    w.js(f"{S}.selectTab(arguments[0], arguments[1])", pid, second["tabId"])
    time.sleep(0.5)
    w.js(f"{S}.openFile(arguments[0], 'film.md')", pid)  # what a Ctrl+click on a path in the terminal calls
    w.wait("return !!document.querySelector('.tab.active.preview .close')", 10)
    run.shot("03-file-open")
    w.click(".tab.active.preview .close")
    w.wait("return !document.querySelector('.tab.preview')", 10)
    time.sleep(0.5)
    focus = w.js("return document.activeElement?.closest('[data-session]')?.dataset.session ?? null")
    check("the keyboard is in the session the file was opened from", focus == ids[1], (focus, ids))
    if focus:
        w._req("POST", w.s("/actions"), {"actions": [{"type": "key", "id": "kb", "actions": [a for ch in "hello" for a in ({"type": "keyDown", "value": ch}, {"type": "keyUp", "value": ch})]}]})
    until(lambda: any("hello" in typed(i) for i in ids), 10)
    check("what is typed next reaches it and no other", ["hello" in typed(i) for i in ids] == [False, True, False, False], [typed(i)[-20:] for i in ids])
    run.shot("04-file-closed")


def main():
    if port_open(1427):
        raise SystemExit("port 1427 is taken (another Vite dev server?): this script starts the app's own; stop that one first")
    d = ps.Daemon(kelpied, env={"KELPIE_E2E": "1"}).start()
    procs["daemon"] = d.proc
    procs["vite"] = subprocess.Popen(["cmd", "/c", "pnpm", "exec", "vite", "--port", "1427", "--strictPort"] if os.name == "nt" else ["pnpm", "exec", "vite", "--port", "1427", "--strictPort"], cwd=os.path.join(REPO, "app"), stdout=open(os.path.join(scratch, "vite.log"), "w"), stderr=subprocess.STDOUT)
    until(lambda: port_open(1427), 60)
    driver_port = free_port()
    os.environ["KELPIE_E2E_DRIVER"] = f"http://127.0.0.1:{driver_port}"
    procs["driver"] = subprocess.Popen([TAURI_DRIVER, "--port", str(driver_port), "--native-port", str(free_port()), "--native-driver", NATIVE], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    run = None
    try:
        if not until(lambda: port_open(driver_port), 30):
            raise SystemExit("tauri-driver did not open its port")
        run = Run(os.path.join(scratch, "shots"), app=app)
        run.boot()
        info = run.d.invoke("daemon_call", {"method": "daemon.info", "params": {}}).get("ok") or {}
        check("the app is connected to this script's daemon", info.get("pid") == d.proc.pid, info.get("pid"))
        if info.get("pid") != d.proc.pid:
            raise SystemExit("the app is not on this script's daemon: stopping before any scenario")
        scenario(run, d)
    except SystemExit:
        raise
    except Exception:  # noqa: BLE001
        traceback.print_exc()
        check("scenario ran to completion", False)
    finally:
        if run is not None:
            try:
                run.d.invoke("daemon_call", {"method": "daemon.shutdown", "params": {"kill_sessions": True}})
            except Exception:  # noqa: BLE001
                pass
            run.d.quit()
        for name in ("driver", "vite"):
            p = procs.get(name)
            if p and p.poll() is None:
                if os.name == "nt":
                    subprocess.run(["taskkill", "/PID", str(p.pid), "/T", "/F"], capture_output=True)
                else:
                    p.terminate()
        assert os.environ["KELPIE_ENDPOINT"] == ENDPOINT
        d.stop()
        shutil.rmtree(WORK, ignore_errors=True)
        shutil.rmtree(DATA, ignore_errors=True)
    failed = [r for r in results if not r[1]]
    print(json.dumps({"passed": len(results) - len(failed), "failed": len(failed)}))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
