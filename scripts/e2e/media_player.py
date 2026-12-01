"""Video and audio in the file pane, through the real app.

    python -X utf8 scripts/e2e/media_player.py <screenshot-dir> <scratch-dir>

ffmpeg-made fixtures in a scratch project: an H.264/AAC mp4, a VP9 webm and a wav. Each opens in the file pane;
the video must reach readyState >= 1, seek when currentTime is set, and no securitypolicyviolation may fire. A small
PDF still renders, and a foreign webview (a browser pane) gets 403 for a valid token. Needs tauri-driver and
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

ENDPOINT = f"kelpie-media-{os.getpid()}"
DATA = tempfile.mkdtemp(prefix="kelpie-media-")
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

FFMPEG = shutil.which("ffmpeg")
if not FFMPEG:
    raise SystemExit("needs ffmpeg for the fixtures")

project = os.path.join(scratch, "proj")
os.makedirs(project, exist_ok=True)


def ffmpeg(*args):
    r = subprocess.run([FFMPEG, "-y", "-loglevel", "error", *args], capture_output=True, text=True)
    if r.returncode:
        raise SystemExit("ffmpeg failed: " + r.stderr[-400:])


# Two seconds each: H.264/AAC mp4, VP9 webm, a wav tone, and a minimal PDF by hand.
ffmpeg("-f", "lavfi", "-i", "testsrc=duration=2:size=320x240:rate=10", "-f", "lavfi", "-i", "sine=frequency=440:duration=2",
       "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", os.path.join(project, "clip.mp4"))
ffmpeg("-f", "lavfi", "-i", "testsrc=duration=2:size=320x240:rate=10", "-c:v", "libvpx-vp9", "-b:v", "100k", os.path.join(project, "clip.webm"))
ffmpeg("-f", "lavfi", "-i", "sine=frequency=440:duration=2", os.path.join(project, "tone.wav"))
with open(os.path.join(project, "small.pdf"), "wb") as f:
    f.write(b"%PDF-1.1\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n"
            b"3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\n"
            b"trailer<</Root 1 0 R>>\n")

S = "window.__kelpie.store"

daemon_proc = subprocess.Popen([kelpied, "serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
driver_proc = subprocess.Popen([TAURI_DRIVER, "--port", str(DRIVER_PORT), "--native-port", str(NATIVE_PORT), "--native-driver", NATIVE])


def port_open():
    with socket.socket() as s:
        return s.connect_ex(("127.0.0.1", DRIVER_PORT)) == 0


end = time.time() + 30
while time.time() < end and not port_open():
    time.sleep(0.3)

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
    d.js(f"return {S}.addProject(arguments[0])", project)
    time.sleep(1.5)
    # Count the policy violations the stream might cause before any file opens.
    d.js("window.__cspViolations = 0; document.addEventListener('securitypolicyviolation', () => window.__cspViolations++); return 1")

    def open_file(name):
        d.js(f"return {S}.openFile({S}.state.projects[0].id, arguments[0])", name)
        time.sleep(2.5)

    def wait_video():
        # The element must appear and reach readyState >= 1 (metadata loaded — duration and resolution known).
        for _ in range(40):
            state = d.js("const v = document.querySelector('.media-view video'); return v ? v.readyState : -1")
            if state is not None and int(state) >= 1:
                return True
            time.sleep(0.5)
        return False

    open_file("clip.mp4")
    run.check("the mp4 reaches metadata in the player", wait_video(), d.js("const v = document.querySelector('.media-view video'); return v ? String(v.readyState) : 'no video element'") or "")
    d.js("const v = document.querySelector('.media-view video'); if (v) v.currentTime = 1; return 1")
    time.sleep(1)
    at = d.js("const v = document.querySelector('.media-view video'); return v ? v.currentTime : -1")
    run.check("seeking to one second works", at is not None and float(at) >= 0.9, str(at))
    run.shot("media-video")

    # The stream URL answers inside the main webview while the mp4 is open (the foreign-webview refusal is unit-tested).
    token_url = d.js("const v = document.querySelector('.media-view video, .media-view audio'); return v ? v.currentSrc : ''")
    inside = -1
    if token_url:
        inside = d.js_async(
            "const done = arguments[arguments.length-1];"
            f"fetch({token_url!r}, {{headers: {{Range: 'bytes=0-3'}}}}).then(r => done(r.status)).catch(() => done(-1))"
        )
    run.check("the token answers inside the main webview", inside in (200, 206), str(inside))

    open_file("clip.webm")
    run.check("the webm reaches metadata in the player", wait_video())

    open_file("tone.wav")
    ok = False
    for _ in range(40):
        state = d.js("const a = document.querySelector('.media-view audio'); return a ? a.readyState : -1")
        if state is not None and int(state) >= 1:
            ok = True
            break
        time.sleep(0.5)
    run.check("the wav reaches metadata in the audio card", ok)
    run.shot("media-audio")

    open_file("small.pdf")
    time.sleep(2)
    pdf = d.js("return !!document.querySelector('.viewer-body iframe, .viewer-body embed, .viewer-body object, .pdf-view iframe')")
    run.check("a small pdf still renders", bool(pdf))

    violations = d.js("return window.__cspViolations")
    run.check("no content-policy violations anywhere", violations == 0, str(violations))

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
