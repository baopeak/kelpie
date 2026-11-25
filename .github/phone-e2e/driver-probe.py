"""Can a WebDriver session be opened with the debug app on this runner? Tries tauri-driver with the msedgedriver matching the WebView2
runtime exactly (wrapped so that it writes a verbose log), then the attach stand-in (scripts/e2e/tauri-driver.cmd, which starts the app
itself with a debugging port and attaches msedgedriver). Writes MSEDGEDRIVER and TAURI_DRIVER to GITHUB_ENV, and puts the stand-in first
on PATH when only it works. When neither works, the app is started by hand with a fixed port in WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS to
show whether the web view takes it. Results: e2e-out/driver-probe.json, the drivers' logs and pictures of the desktop. Everything runs on
an endpoint and data folder of its own.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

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


def powershell(command):
    return subprocess.run(["powershell", "-NoProfile", "-Command", command], capture_output=True, text=True).stdout


def try_session(name, driver, program=None):
    version = subprocess.run([driver, "--version"], capture_output=True, text=True).stdout.strip()
    log = os.path.join(OUT, f"probe-{name}-msedgedriver.log")
    wrapper = os.path.join(WORK, f"probe-{name}.cmd")
    with open(wrapper, "w", encoding="ascii") as f:
        f.write(f'@"{driver}" --verbose --log-path="{log}" %*\r\n')
    env = dict(os.environ, KELPIE_ENDPOINT=f"kelpie-probe-{name}", KELPIE_DATA_DIR=tempfile.mkdtemp(prefix="kelpie-probe-"), KELPIE_E2E="1")
    driver_log = open(os.path.join(OUT, f"probe-{name}-tauri-driver.log"), "w", encoding="utf-8")
    td = subprocess.Popen([program or tauri_driver, "--port", "4444", "--native-driver", wrapper], env=env, stdout=driver_log, stderr=subprocess.STDOUT)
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
    result = {"driver": name, "path": driver, "version": version, "ok": ok, "seconds": round(time.time() - began, 1), "detail": detail}
    print(json.dumps(result), flush=True)
    if not ok and os.path.exists(log):
        print(f"--- last lines of {log}")
        print("\n".join(open(log, encoding="utf-8", errors="replace").read().splitlines()[-12:]))
    return result


def manual_launch(tag, port, extra_env=None):
    """The app started by hand, its debugging port given in `extra_env`: does the web view's command line carry it,
    and does the port answer?"""
    data = tempfile.mkdtemp(prefix="kelpie-launch-")
    env = dict(os.environ, KELPIE_ENDPOINT=f"kelpie-launch-{tag}", KELPIE_DATA_DIR=data, KELPIE_E2E="1")
    env.pop("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", None)
    env.update(extra_env or {})
    out = open(os.path.join(OUT, f"launch-{tag}-app.log"), "w", encoding="utf-8")
    app_proc = subprocess.Popen([app], env=env, stdout=out, stderr=subprocess.STDOUT)
    answer, began = None, time.time()
    while time.time() - began < 40 and answer is None:
        time.sleep(1)
        if app_proc.poll() is not None:
            answer = f"the app ended with {app_proc.returncode}"
            break
        try:
            answer = urllib.request.urlopen(f"http://127.0.0.1:{port}/json/version", timeout=2).read().decode()[:300]
        except Exception:  # noqa: BLE001 - not up yet
            pass
    lines = powershell("Get-CimInstance Win32_Process -Filter \"Name='msedgewebview2.exe'\" | ForEach-Object { $_.CommandLine }").splitlines()
    browser = next((line for line in lines if "--embedded-browser-webview=1" in line and "--type=" not in line), "")
    report = {"tag": tag, "debug port answer": answer, "seconds": round(time.time() - began, 1), "browser process": browser[:1500]}
    subprocess.run(["taskkill", "/F", "/T", "/PID", str(app_proc.pid)], capture_output=True)
    kill("kelpie.exe", "kelpied.exe", "msedgewebview2.exe")
    out.close()
    print(json.dumps(report, indent=1), flush=True)
    return report


results, launches = [], []
exact = os.environ.get("WV2_DRIVER", "")
driver = exact if os.path.isfile(exact) else os.environ.get("EDGE_DRIVER", "")
program = tauri_driver
results.append(try_session("webview2-exact", driver))
ok = results[-1]["ok"]
if not ok:
    # The attach stand-in (scripts/e2e/attach_driver.py behind tauri-driver.cmd) starts the app itself with a debugging port.
    shim = os.path.join(os.getcwd(), "scripts", "e2e", "tauri-driver.cmd")
    results.append(try_session("attach-shim", driver, shim))
    ok = results[-1]["ok"]
    if ok:
        program = shim
        with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as f:
            f.write(os.path.dirname(shim) + "\n")  # the scripts' shutil.which("tauri-driver") finds the stand-in first
    else:
        launches.append(manual_launch("env-port", 9333, {"WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS": "--remote-debugging-port=9333"}))

with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as f:
    f.write(f"MSEDGEDRIVER={driver}\nTAURI_DRIVER={program}\n")
json.dump({"chosen": driver, "tauri-driver": program, "session opened": ok, "tries": results, "launches": launches}, open(os.path.join(OUT, "driver-probe.json"), "w"), indent=1)
print(f"MSEDGEDRIVER={driver}; TAURI_DRIVER={program}; a session opened: {ok}")