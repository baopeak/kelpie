r"""Ctrl+click on a file path in a terminal, through the real app.

    python -X utf8 scripts/e2e/file_link.py <screenshot-dir> <scratch-dir>

A scratch project holds two same-named files in different subfolders and one unique file. A shell prints
`package\notes.vi.md`, `docs\only.md` and `nothere\x.md`; a real Ctrl+click at the link's cell (WebDriver key+pointer
actions, control held) must open a context menu listing both paths for the ambiguous one, open the unique one
directly and toast "File not found" for the missing one. Needs tauri-driver and msedgedriver; an isolated endpoint
and data folder.
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(__file__))
from smoke_support import REPO, Run  # noqa: E402
import wd  # noqa: E402

shots, scratch = sys.argv[1], sys.argv[2]
os.makedirs(shots, exist_ok=True)
os.makedirs(scratch, exist_ok=True)

ENDPOINT = f"kelpie-file-link-{os.getpid()}"
DATA = tempfile.mkdtemp(prefix="kelpie-file-link-")
os.environ.update({"KELPIE_ENDPOINT": ENDPOINT, "KELPIE_DATA_DIR": DATA, "KELPIE_E2E": "1"})
for k in ("KELPIE_SESSION_ID", "KELPIE_SESSION_TOKEN", "KELPIE_SESSION_ENDPOINT"):
    os.environ.pop(k, None)

import socket  # noqa: E402


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


DRIVER_PORT = free_port()
NATIVE_PORT = free_port()
os.environ["KELPIE_E2E_DRIVER"] = f"http://127.0.0.1:{DRIVER_PORT}"
NATIVE = os.environ.get("MSEDGEDRIVER") or shutil.which("msedgedriver")
TAURI_DRIVER = shutil.which("tauri-driver") or shutil.which(os.path.join(os.path.expanduser("~"), ".cargo", "bin", "tauri-driver"))
if not NATIVE or not TAURI_DRIVER:
    raise SystemExit("needs tauri-driver and msedgedriver (PATH or MSEDGEDRIVER)")

kelpied = os.path.join(REPO, "target", "debug", "kelpied.exe" if os.name == "nt" else "kelpied")
app = os.path.join(REPO, "target", "debug", "kelpie.exe" if os.name == "nt" else "kelpie")

project = os.path.join(scratch, "proj")
AMBIGUOUS = ["content/items/a/package/notes.vi.md", "content/items/b/package/notes.vi.md"]
for rel in AMBIGUOUS + ["docs/only.md"]:
    p = os.path.join(project, rel.replace("/", os.sep))
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "w", encoding="utf-8", newline="\n") as f:
        f.write("# notes\n")
for args in (["git", "init"], ["git", "add", "."], ["git", "commit", "-m", "fixtures", "--no-gpg-sign"]):
    subprocess.run(args, cwd=project, capture_output=True, env={**os.environ, "GIT_AUTHOR_NAME": "e2e", "GIT_AUTHOR_EMAIL": "e@e", "GIT_COMMITTER_NAME": "e2e", "GIT_COMMITTER_EMAIL": "e@e"})

S = "window.__kelpie.store"
CTRL = wd.KEYS["ctrl"]

daemon_proc = subprocess.Popen([kelpied, "serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
driver_proc = subprocess.Popen([TAURI_DRIVER, "--port", str(DRIVER_PORT), "--native-port", str(NATIVE_PORT), "--native-driver", NATIVE])


def port_open():
    with socket.socket() as s:
        return s.connect_ex(("127.0.0.1", DRIVER_PORT)) == 0


end = time.time() + 30
while time.time() < end and not port_open():
    time.sleep(0.3)


def ctrl_click(d, x, y):
    """A real Ctrl+click: control down first, then the hover arming the linkifier, a jiggle, the press."""
    key = {"type": "key", "id": "kb", "actions": [
        {"type": "keyDown", "value": CTRL},
        {"type": "pause", "duration": 200}, {"type": "pause", "duration": 200}, {"type": "pause", "duration": 200},
        {"type": "pause", "duration": 200}, {"type": "pause", "duration": 200},
        {"type": "keyUp", "value": CTRL},
    ]}
    pointer = {"type": "pointer", "id": "mouse", "parameters": {"pointerType": "mouse"}, "actions": [
        {"type": "pause", "duration": 150},
        {"type": "pointerMove", "origin": "viewport", "x": int(x), "y": int(y), "duration": 50},
        {"type": "pointerMove", "origin": "viewport", "x": int(x) + 1, "y": int(y), "duration": 50},
        {"type": "pointerMove", "origin": "viewport", "x": int(x), "y": int(y), "duration": 50},
        {"type": "pointerDown", "button": 0},
        {"type": "pointerUp", "button": 0},
    ]}
    d._req("POST", d.s("/actions"), {"actions": [key, pointer]})
    d._req("DELETE", d.s("/actions"))


def link_cell(d, text):
    """Viewport pixel coordinates of the middle of the row whose whole text is `text` in the visible terminal."""
    return d.js(
        "const want = arguments[0];"
        "for (const v of window.__kelpie.views()) {"
        "  if (!v.visible) continue;"
        "  const b = v.term.buffer.active;"
        "  for (let i = 0; i < b.length; i++) {"
        "    const t = (b.getLine(i)?.translateToString(true) ?? '').trimEnd();"
        "    if (t !== want) continue;"
        "    const screen = v.el.querySelector('.xterm-screen');"
        "    if (!screen) continue;"
        "    const r = screen.getBoundingClientRect();"
        "    const cw = r.width / v.term.cols, ch = r.height / v.term.rows;"
        "    const row = i - b.viewportY;"
        "    if (row < 0 || row >= v.term.rows) continue;"
        "    const col = Math.floor(want.length / 2);"
        "    return { x: r.left + col * cw + cw / 2, y: r.top + row * ch + ch / 2 };"
        "  }"
        "} return null",
        text,
    )


def open_file_panes(d):
    return d.js(
        "const out = [];"
        "for (const pid of Object.keys(window.__kelpie.store.state.workspaces)) {"
        "  for (const tab of window.__kelpie.store.state.workspaces[pid].tabs) {"
        "    const walk = (n) => { if (!n) return; if (n.type === 'leaf' && n.pane && n.pane.kind === 'file') out.push(n.pane.path); (n.children || []).forEach(walk); };"
        "    walk(tab.root);"
        "  }"
        "} return out"
    )




def diag(d, label):
    st = d.js(
        "const t = window.__kelpie.store.toast && window.__kelpie.store.toast();"
        "return {"
        " toast: t ? t.text : '',"
        " menu: !!document.querySelector('.ctx-menu'),"
        " active: document.activeElement ? document.activeElement.className.toString().slice(0, 60) : 'none',"
        " x: window.__lastMouse ? window.__lastMouse.x : -1, y: window.__lastMouse ? window.__lastMouse.y : -1,"
        " ctrl: window.__lastMouse ? window.__lastMouse.ctrl : false"
        "}"
    )
    print(f"DIAG {label}: {st}", flush=True)

run = None
try:
    run = Run(shots, app=app)
    d = run.d
    # The vite dev server reloads the page once while it settles: wait until the store survives a quiet stretch.
    end = time.time() + 90
    while time.time() < end:
        try:
            d.wait("return !!(window.__kelpie && window.__kelpie.store.loaded())", 30)
            time.sleep(4)
            if d.js("return !!(window.__kelpie && window.__kelpie.store.loaded())"):
                break
        except Exception:
            time.sleep(1)
    else:
        raise SystemExit("the store never stabilized")

    d.js("document.addEventListener('mousedown', e => window.__lastMouse = {x: e.clientX, y: e.clientY, ctrl: e.ctrlKey}, true); return 1")
    pid = d.js(f"return {S}.addProject(arguments[0])", project)
    time.sleep(1)
    d.js(f"{S}.switchProject(arguments[0]);", pid)
    info = d.js_async(
        "const done = arguments[arguments.length-1];"
        f"{S}.newSession(arguments[0], 'shell').then(i => done({{id: i.id, handle: i.handle}}));",
        pid,
    )
    sid = info["id"]
    d.wait("return document.querySelectorAll('.xterm-screen').length > 0", 30)
    # The shell's prompt, then the three paths each on its own row.
    d.wait(
        "for (const v of window.__kelpie.views()) { if (!v.visible) continue; const b = v.term.buffer.active;"
        " for (let i = 0; i < b.length; i++) { const t = (b.getLine(i)?.translateToString(true) ?? '').trimEnd(); if (/[>$%#]\s*$/.test(t)) return true; } } return false",
        60,
    )
    d.click(".xterm")
    time.sleep(0.5)
    for line in ("echo package\\notes.vi.md", "echo docs\\only.md", "echo nothere\\x.md"):
        d.keys(line, "enter")
        time.sleep(0.6)
    # All three output rows whole-line present in the buffer.
    for text in ("package\\notes.vi.md", "docs\\only.md", "nothere\\x.md"):
        end = time.time() + 20
        while time.time() < end and not link_cell(d, text):
            time.sleep(0.4)
        if not link_cell(d, text):
            raise SystemExit(f"the row {text} never rendered")

    # 1. The missing file toasts "File not found". The terminal takes the keyboard first, the way a person reads it.
    d.click(".xterm")
    time.sleep(0.8)
    at = link_cell(d, "nothere\\x.md")
    print("CLICK-AT nothere:", at, flush=True)
    # The first ctrl+click of the run warms the window up (Windows gives the first click to activation); the link is
    # idempotent — activating it twice still only toasts — so the second click is the assertion's.
    ctrl_click(d, at["x"], at["y"])
    time.sleep(0.5)
    ctrl_click(d, at["x"], at["y"])
    time.sleep(1)
    diag(d, "nothere")
    toasted = False
    detail = ""
    end = time.time() + 10
    while time.time() < end:
        detail = d.js("const t = window.__kelpie.store.toast && window.__kelpie.store.toast(); return t ? t.text : ''") or ""
        if "File not found" in detail:
            toasted = True
            break
        time.sleep(0.4)
    run.check("ctrl+click on a missing path toasts File not found", toasted, detail[:160])

    # 2. The unique file opens without a menu.
    at = link_cell(d, "docs\\only.md")
    print("CLICK-AT docs:", at, flush=True)
    ctrl_click(d, at["x"], at["y"])
    time.sleep(1)
    diag(d, "docs")
    time.sleep(2)
    menu = d.js("return !!document.querySelector('.ctx-menu')")
    files = open_file_panes(d)
    run.check("ctrl+click on a unique path opens it without a menu", not menu and "docs/only.md" in (files or []), f"menu={menu} files={files}")
    d.js("window.__kelpie.store.goToSession(arguments[0])", sid)
    time.sleep(1)

    # 3. The ambiguous path lists both files; picking the second opens it.
    at = link_cell(d, "package\\notes.vi.md")
    print("CLICK-AT package:", at, flush=True)
    ctrl_click(d, at["x"], at["y"])
    time.sleep(1)
    diag(d, "package")
    items = []
    end = time.time() + 10
    while time.time() < end:
        items = d.js("return [...document.querySelectorAll('.ctx-menu .ctx-item')].map(i => i.textContent.trim())") or []
        if items:
            break
        time.sleep(0.4)
    both = sorted(items) == sorted(AMBIGUOUS)
    run.check("ctrl+click on an ambiguous path lists both files", bool(items) and both, str(items))
    run.shot("file-link-choices")
    if items:
        d.js("[...document.querySelectorAll('.ctx-menu .ctx-item')][1].click()")
        time.sleep(1.5)
        files = open_file_panes(d)
        run.check("picking the second choice opens that file", items[1] in (files or []), f"wanted {items[1]} in {files}")
    else:
        run.check("picking the second choice opens that file", False, "no menu items")
except Exception:
    import traceback
    traceback.print_exc()
finally:
    try:
        if run:
            run.finish()
    finally:
        daemon_proc.terminate()
        driver_proc.terminate()
