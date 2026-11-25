"""Can a WebDriver session be opened with the debug app on this runner? Tries tauri-driver with each candidate msedgedriver
(the one matching the WebView2 runtime exactly, then the runner's own for Edge), each wrapped so that msedgedriver writes a
verbose log, and writes the first that works to GITHUB_ENV as MSEDGEDRIVER (else the exact one). Everything runs on an endpoint
and data folder of its own. Results: e2e-out/driver-probe.json, the drivers' logs and a picture of the desktop after a failure.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.join(os.getcwd(), "scripts", "e2e"))
from wd import Driver  # noqa: E402

OUT = os.path.abspath("e2e-out")
WORK = os.path.abspath("e2e-work")
os.makedirs(OUT, exist_ok=True)
os.makedirs(WORK, exist_ok=True)
app = os.path.abspath(os.path.join("target", "debug", "kelpie.exe"))
tauri_driver = shutil.which("tauri-driver") or os.path.join(os.path.expanduser("~"), ".cargo", "bin", "tauri-driver.exe")


def kill(*images):
    for image in images:
        subprocess.run(["taskkill", "/F", "/T", "/IM", image], capture_output=True)


def desktop_picture(path):
    try:
        from PIL import ImageGrab

        ImageGrab.grab().save(path)
    except Exception as e:  # noqa: BLE001 - a picture is a diagnostic only
        print(f"no desktop picture: {e}")


results = []
chosen = None
for name, var in (("webview2-exact", "WV2_DRIVER"), ("runner-edge", "EDGE_DRIVER")):
    driver = os.environ.get(var, "")
    if not driver or not os.path.isfile(driver):
        results.append({"driver": name, "path": driver, "ok": False, "detail": "missing"})
        continue
    version = subprocess.run([driver, "--version"], capture_output=True, text=True).stdout.strip()
    log = os.path.join(OUT, f"probe-{name}-msedgedriver.log")
    wrapper = os.path.join(WORK, f"probe-{name}.cmd")
    with open(wrapper, "w", encoding="ascii") as f:
        f.write(f'@"{driver}" --verbose --log-path="{log}" %*\r\n')
    env = dict(os.environ, KELPIE_ENDPOINT=f"kelpie-probe-{name}", KELPIE_DATA_DIR=tempfile.mkdtemp(prefix="kelpie-probe-"), KELPIE_E2E="1")
    driver_log = open(os.path.join(OUT, f"probe-{name}-tauri-driver.log"), "w", encoding="utf-8")
    td = subprocess.Popen([tauri_driver, "--port", "4444", "--native-driver", wrapper], env=env, stdout=driver_log, stderr=subprocess.STDOUT)
    time.sleep(3)
    ok, detail, began = False, "", time.time()
    try:
        d = Driver(app)
        d.wait("return !!(window.__kelpie && window.__kelpie.store.loaded())", 60)
        detail = f"title {d.js('return document.title')!r}"
        d.quit()
        ok = True
    except Exception as e:  # noqa: BLE001 - the failure is the finding
        detail = str(e)
        desktop_picture(os.path.join(OUT, f"probe-{name}-desktop.png"))
    subprocess.run(["taskkill", "/F", "/T", "/PID", str(td.pid)], capture_output=True)
    kill("kelpie.exe", "kelpied.exe", "msedgedriver.exe")
    driver_log.close()
    results.append({"driver": name, "path": driver, "version": version, "ok": ok, "seconds": round(time.time() - began, 1), "detail": detail})
    print(json.dumps(results[-1]), flush=True)
    if not ok and os.path.exists(log):
        lines = open(log, encoding="utf-8", errors="replace").read().splitlines()
        print(f"--- last lines of {log}")
        print("\n".join(lines[-40:]))
    if ok:
        chosen = driver
        break

if chosen is None:
    chosen = os.environ.get("WV2_DRIVER") if os.path.isfile(os.environ.get("WV2_DRIVER", "")) else os.environ.get("EDGE_DRIVER", "")
with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as f:
    f.write(f"MSEDGEDRIVER={chosen}\n")
json.dump({"chosen": chosen, "tries": results}, open(os.path.join(OUT, "driver-probe.json"), "w"), indent=1)
print(f"MSEDGEDRIVER={chosen}")
