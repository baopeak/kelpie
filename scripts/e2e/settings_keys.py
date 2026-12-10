"""Settings opens from the sidebar and the keyboard keeps working, through the real app.

    python -X utf8 scripts/e2e/settings_keys.py <screenshot-dir> <scratch-dir>

0.1.34 regression: Settings → Agents threw while it was drawn (a setting row without its catalog entry), so the page
stayed blank, Escape did nothing and every terminal refused keys until the app was restarted. Here a shell takes
typed text, the sidebar's Settings button opens a page that is fully drawn (the default roster row included), its
search box takes text, Escape closes it, and the shell takes typed text again.

Needs tauri-driver and msedgedriver (PATH or MSEDGEDRIVER) and a debug build (`cargo build -p kelpie -p kelpied`)
with Vite on 1427 (`cd app && pnpm dev`). Everything runs on its own endpoint and data folder; it stops only what
it started.
"""
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(__file__))

shots, scratch = sys.argv[1], sys.argv[2]
os.makedirs(shots, exist_ok=True)
os.makedirs(scratch, exist_ok=True)

ENDPOINT = f"kelpie-settings-keys-{os.getpid()}"
DATA = tempfile.mkdtemp(prefix="kelpie-settings-keys-")
os.environ.update({"KELPIE_ENDPOINT": ENDPOINT, "KELPIE_DATA_DIR": DATA, "KELPIE_E2E": "1"})
for k in ("KELPIE_SESSION_ID", "KELPIE_SESSION_TOKEN", "KELPIE_SESSION_ENDPOINT", "KELPIE_ALLOW_REAL_DAEMON"):
    os.environ.pop(k, None)

from smoke_support import Run, daemon, default_app, native_driver, tauri_driver  # noqa: E402


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


DRIVER_PORT = free_port()
NATIVE_PORT = free_port()
os.environ["KELPIE_E2E_DRIVER"] = f"http://127.0.0.1:{DRIVER_PORT}"
NATIVE, TAURI_DRIVER = native_driver(), tauri_driver()
if not NATIVE or not TAURI_DRIVER:
    raise SystemExit("needs tauri-driver and msedgedriver (PATH or MSEDGEDRIVER)")

app = default_app()
kelpied = os.path.join(os.path.dirname(app), "kelpied.exe" if os.name == "nt" else "kelpied")
project = os.path.join(scratch, "settings-keys")
os.makedirs(project, exist_ok=True)

S = "window.__kelpie.store"


def typed_reaches_shell(d, handle, word):
    """Types `echo <word>` into the focused terminal; true once the shell printed it back (command line and output)."""
    d.keys(f"echo {word}", "enter")
    end = time.time() + 15
    while time.time() < end:
        if daemon(d, "session.read", {"handle": handle})["text"].count(word) >= 2:
            return True
        time.sleep(0.3)
    return False


def focus_terminal(d):
    d.click(".pane .xterm")
    d.wait("return !!document.activeElement?.closest('.xterm')", 5)


flags = 0x08000000 if os.name == "nt" else 0  # CREATE_NO_WINDOW
daemon_proc = subprocess.Popen([kelpied, "serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=flags)
driver_proc = subprocess.Popen([TAURI_DRIVER, "--port", str(DRIVER_PORT), "--native-port", str(NATIVE_PORT), "--native-driver", NATIVE])
end = time.time() + 30
while time.time() < end:
    with socket.socket() as s:
        if s.connect_ex(("127.0.0.1", DRIVER_PORT)) == 0:
            break
    time.sleep(0.3)

run = None
try:
    run = Run(shots, app=app)
    run.boot()
    d = run.d
    d.js(f"{S}.addProject(arguments[0])", project)
    pid = d.wait(f"return {S}.state.projects[0]?.id", 10)
    d.js(f"{S}.switchProject(arguments[0])", pid)
    info = d.js_async(f"const done = arguments[arguments.length-1]; {S}.newSession(arguments[0], 'shell').then(i => done(i));", pid)
    handle = info["handle"]
    d.wait("return document.querySelectorAll('.pane .xterm-screen').length > 0", 20)
    end = time.time() + 30
    while time.time() < end and not any(m in daemon(d, "session.read", {"handle": handle})["text"] for m in ("PS ", "$ ", "> ")):
        time.sleep(0.5)

    focus_terminal(d)
    run.check("the shell takes typed text before Settings", typed_reaches_shell(d, handle, "kelpie-before"))

    d.click('.sidebar button[title="Settings"]')
    time.sleep(1.5)
    drawn = d.js("return !!document.querySelector('.settings-page .settings-search input') && !!document.querySelector('.settings-section[data-section=\"agents\"]')")
    run.check("Settings → Agents is drawn", drawn)
    run.check("the default roster row is there", d.js("return !!document.querySelector('[data-setting=\"default-roster\"]')"))
    run.check("no page failed", not d.js("return !!document.querySelector('[data-overlay-failed]')"))
    run.shot("settings-agents")

    d.keys("roster")
    run.check("the settings search takes text", d.js("return document.querySelector('.settings-search input')?.value") == "roster")
    d.keys("escape")  # clears the search
    d.keys("escape")  # closes the page
    time.sleep(0.5)
    run.check("Escape closes Settings", d.js(f"return {S}.overlay()") is None)

    focus_terminal(d)
    run.check("the shell takes typed text after Settings", typed_reaches_shell(d, handle, "kelpie-after"))
    run.shot("after-settings")
except Exception:
    import traceback
    traceback.print_exc()
    if run:
        run.check("scenario ran to completion", False, "exception")
finally:
    try:
        if run:
            daemon(run.d, "daemon.shutdown", {"kill_sessions": True})
    except Exception:
        pass
    if driver_proc:
        driver_proc.terminate()
    try:
        daemon_proc.wait(10)
    except Exception:
        daemon_proc.terminate()
    shutil.rmtree(DATA, ignore_errors=True)

if run:
    run.finish()
