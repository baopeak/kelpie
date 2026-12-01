"""Drag-and-drop reordering of projects in the sidebar, through the real app.

    python -X utf8 scripts/e2e/sidebar_drag.py <screenshot-dir> <scratch-dir>

Three projects: the third is dragged above the first (a screenshot catches the insertion line mid-drag), the order
is asserted in the sidebar, and again after the app restarts (the manual order is persisted). Needs tauri-driver and
msedgedriver; an isolated endpoint and data folder.
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(__file__))
from smoke_support import REPO, Run  # noqa: E402

shots, scratch = sys.argv[1], sys.argv[2]
os.makedirs(shots, exist_ok=True)
os.makedirs(scratch, exist_ok=True)

ENDPOINT = f"kelpie-sidebar-drag-{os.getpid()}"
DATA = tempfile.mkdtemp(prefix="kelpie-sidebar-drag-")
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

for name in ("aaa-first", "bbb-second", "ccc-third"):
    os.makedirs(os.path.join(scratch, name), exist_ok=True)

S = "window.__kelpie.store"


def sidebar_order(d):
    return d.js("return [...document.querySelectorAll('.project-list .project[data-project]')].map(r => r.getAttribute('data-project'))")


def boot_app():
    run = Run(shots, app=app)
    run.boot()
    return run


def add_projects(run):
    d = run.d
    for name in ("aaa-first", "bbb-second", "ccc-third"):
        d.js(f"return {S}.addProject(arguments[0])", os.path.join(scratch, name))
    time.sleep(1.5)


daemon_proc = subprocess.Popen([kelpied, "serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
driver_proc = subprocess.Popen([TAURI_DRIVER, "--port", str(DRIVER_PORT), "--native-port", str(NATIVE_PORT), "--native-driver", NATIVE])


def port_open():
    with socket.socket() as s:
        return s.connect_ex(("127.0.0.1", DRIVER_PORT)) == 0


end = time.time() + 30
while time.time() < end and not port_open():
    time.sleep(0.3)

run = None
failed = []
try:
    run = boot_app()
    d = run.d
    add_projects(run)
    names = d.js(f"return {S}.state.projects.map(p => p.id)")
    run.check("three projects added", len(names) == 3, names)
    first, second, third = names[0], names[1], names[2]

    # Drag the third row onto the upper half of the first: the insertion line shows, the drop reorders.
    drag_js = """
    const [srcId, dstId] = [arguments[0], arguments[1]];
    const src = document.querySelector(`.project[data-project="${srcId}"]`);
    const dst = document.querySelector(`.project[data-project="${dstId}"]`);
    const dt = new DataTransfer();
    src.dispatchEvent(new DragEvent("dragstart", {dataTransfer: dt, bubbles: true}));
    const r = dst.getBoundingClientRect();
    dst.dispatchEvent(new DragEvent("dragover", {dataTransfer: dt, bubbles: true, clientY: r.top + 2}));
    return !!dst.querySelector(".drop-line.before");
    """
    line = d.js(drag_js, third, first)
    run.check("the insertion line shows above the hovered row", bool(line))
    run.shot("sidebar-drag-line")
    drop_js = """
    const [srcId, dstId] = [arguments[0], arguments[1]];
    const src = document.querySelector(`.project[data-project="${srcId}"]`);
    const dst = document.querySelector(`.project[data-project="${dstId}"]`);
    const dt = new DataTransfer();
    src.dispatchEvent(new DragEvent("dragstart", {dataTransfer: dt, bubbles: true}));
    const r = dst.getBoundingClientRect();
    dst.dispatchEvent(new DragEvent("dragover", {dataTransfer: dt, bubbles: true, clientY: r.top + 2}));
    dst.dispatchEvent(new DragEvent("drop", {dataTransfer: dt, bubbles: true, clientY: r.top + 2}));
    src.dispatchEvent(new DragEvent("dragend", {dataTransfer: dt, bubbles: true}));
    return true;
    """
    d.js(drop_js, third, first)
    time.sleep(0.8)
    order = sidebar_order(d)
    run.check("the dragged project is first in the sidebar", order and order[0] == third, order)

    # Restart the app against the same data folder: the order is persisted.
    run.d.quit()
    time.sleep(2)
    run2 = boot_app()
    order2 = sidebar_order(run2.d)
    run.check("the order survives an app restart", order2 and order2[0] == third, order2)
    run2.d.quit()
except Exception:
    import traceback
    traceback.print_exc()
    if run:
        run.check("scenario ran to completion", False, "exception")
finally:
    if driver_proc:
        driver_proc.terminate()
    try:
        sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
        import importlib.util
        spec = importlib.util.spec_from_file_location("kelpie_call", os.path.join(os.path.dirname(__file__), "..", "kelpie-call.py"))
        kc = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(kc)
        kc.Conn().call("daemon.shutdown", {})
    except Exception:
        pass
    try:
        daemon_proc.wait(10)
    except Exception:
        daemon_proc.terminate()

if run:
    run.finish()
