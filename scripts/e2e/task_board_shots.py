"""Screenshots of the task board, the roster editor and the orchestrator view, through the real app.

    python -X utf8 scripts/e2e/task_board_shots.py <screenshot-dir> <scratch-dir>

Needs tauri-driver (PATH or ~/.cargo/bin) and msedgedriver matching the installed WebView2 (PATH or MSEDGEDRIVER).
An isolated daemon and data folder; the fake agents of task_board.py file and run a few board tasks first, so the
pages have something to show. No model calls.
"""
import importlib.util
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import traceback

sys.path.insert(0, os.path.dirname(__file__))
from smoke_support import REPO, Run  # noqa: E402

shots, scratch = sys.argv[1], sys.argv[2]
os.makedirs(shots, exist_ok=True)
os.makedirs(scratch, exist_ok=True)

ENDPOINT = f"kelpie-board-shots-{os.getpid()}"
DATA = tempfile.mkdtemp(prefix="kelpie-boardshots-")
os.environ.update({"KELPIE_ENDPOINT": ENDPOINT, "KELPIE_DATA_DIR": DATA, "KELPIE_E2E": "1"})
for k in ("KELPIE_SESSION_ID", "KELPIE_SESSION_TOKEN", "KELPIE_SESSION_ENDPOINT"):
    os.environ.pop(k, None)

HERE = os.path.dirname(__file__)
kelpied = os.path.join(REPO, "target", "debug", "kelpied.exe" if os.name == "nt" else "kelpied")
app = os.path.join(REPO, "target", "debug", "kelpie.exe" if os.name == "nt" else "kelpie")
FAKE_PY = os.path.join(HERE, "fake_board_agent.py")
STATE = os.path.join(scratch, "state")
os.makedirs(STATE, exist_ok=True)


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

spec = importlib.util.spec_from_file_location("kelpie_call", os.path.join(HERE, "..", "kelpie-call.py"))
kc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(kc)


def until(fn, seconds, gap=0.4):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if fn():
                return True
        except Exception:
            pass
        time.sleep(gap)
    return False


def port_open():
    with socket.socket() as s:
        return s.connect_ex(("127.0.0.1", DRIVER_PORT)) == 0


def make_repo(name):
    path = os.path.join(scratch, name)
    os.makedirs(path, exist_ok=True)
    subprocess.run(["git", "init", "-b", "main"], cwd=path, capture_output=True)
    with open(os.path.join(path, "README.md"), "w") as f:
        f.write(f"# {name}\n")
    subprocess.run(["git", "add", "-A"], cwd=path, capture_output=True)
    subprocess.run(["git", "-c", "user.email=e@e", "-c", "user.name=e", "commit", "-m", "start"], cwd=path, capture_output=True)
    return path


REPO_A = make_repo("shots-a")


def fake(kind):
    return {"id": kind, "label": f"Fake {kind}", "bin": sys.executable, "launch": ["-X", "utf8", FAKE_PY, "--kind", kind], "yolo": [], "resume_latest": [], "prompt": "argv", "acp": []}


def spec_text(token):
    return f"TOKEN={token}\nSTATE={STATE}\nDo the work this token names."


daemon_proc = subprocess.Popen([kelpied, "serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
driver_proc = None
run = None
try:
    c = None
    for _ in range(150):
        try:
            c = kc.Conn()
            break
        except OSError:
            time.sleep(0.1)
    if c is None:
        raise SystemExit("the daemon did not start")

    c.call("agent.set_custom", {"agents": [fake("fakea"), fake("fakeb")]})
    c.call("mobile.set_launch", {"projects": [{"id": "proj-a", "name": "shots-a", "path": REPO_A}], "agents": []})
    roster = {
        "plan": [{"agent": "fakea"}, {"agent": "fakeb"}],
        "implement": [{"agent": "fakea"}, {"agent": "fakeb"}],
        "review": [{"agent": "fakeb"}, {"agent": "fakea"}],
        "research": [{"agent": "fakea"}],
    }
    c.call("policy.resources.set", {"projects": {"proj-a": {"roster": roster, "roster_only": True}}})
    # A finished lifecycle task (costs), one running/waiting and one in the inbox, so the board shows every status.
    c.call("task.add", {"project": "proj-a", "title": "add csv export", "spec": spec_text("life1"), "template": "plan_implement_review"})
    until(lambda: any(t.get("status") == "done" for t in c.call("task.list", {})), 120)
    c.call("task.add", {"project": "proj-a", "title": "race two implementors", "spec": spec_text("race1"), "template": "single", "race": True})
    c.call("task.add", {"project": "proj-a", "title": "write the release notes", "spec": spec_text("owner1"), "template": "single", "approve": True})
    time.sleep(6)

    driver_proc = subprocess.Popen([TAURI_DRIVER, "--port", str(DRIVER_PORT), "--native-port", str(NATIVE_PORT), "--native-driver", NATIVE])
    if not until(port_open, 30):
        raise SystemExit("tauri-driver did not open its port")

    run = Run(shots, app=app)
    run.boot()
    d = run.d
    try:
        d.set_window_size(1440, 900)
    except Exception:
        pass

    # The Tasks board.
    d.js("window.__kelpie.commands.find(c => c.id === 'tasks').run()")
    time.sleep(2)
    run.shot("01-tasks-board")
    run.check("the tasks board shows the tasks", bool(d.js("return document.body.textContent.includes('add csv export')")), d.js("return document.body.textContent.slice(0, 200)"))

    # The Priorities page: roster editor with seat costs, and the orchestrator view.
    d.js("window.__kelpie.commands.find(c => c.id === 'tasks').run()")  # close the board
    d.js("window.__kelpie.store.setOverlay('priorities')")
    time.sleep(2)
    run.shot("02-priorities-roster")
    # The orchestrator's live sections further down the page.
    d.js("window.scrollTo(0, document.body.scrollHeight)")
    time.sleep(1)
    run.shot("03-orchestrator-view")
    run.check("the priorities page shows roster or costs text", bool(d.js("return /fakea|cost|seat/i.test(document.body.textContent)")))
except Exception:
    traceback.print_exc()
    if run:
        run.check("scenario ran to completion", False, traceback.format_exc().strip().splitlines()[-1])
finally:
    if run:
        try:
            run.d.quit()
        except Exception:
            pass
    if driver_proc:
        driver_proc.terminate()
    try:
        kc.Conn().call("daemon.shutdown", {})
    except Exception:
        pass
    try:
        daemon_proc.wait(10)
    except Exception:
        daemon_proc.terminate()
print("shots in", shots)
if run:
    run.finish()
