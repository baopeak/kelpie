"""Can a WebDriver session be opened with the debug app on this runner? Tries tauri-driver with the msedgedriver matching the WebView2
runtime exactly (wrapped so that it writes a verbose log). msedgedriver hands the web view its debugging port through
WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS; when no session opens, the same arguments are tried through the WebView2 loader's registry override
for kelpie.exe (HKCU\\Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments, this runner's own registry), first by hand
with a fixed port (does the web view take it?), then with tauri-driver again. A registry value that made a session work is left for the
GUI steps after this one; otherwise it is removed. Writes MSEDGEDRIVER to GITHUB_ENV. Results: e2e-out/driver-probe.json, the drivers'
logs and pictures of the desktop. Everything runs on an endpoint and data folder of its own.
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
REG_KEY = r"HKCU\Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments"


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


def registry_args(value):
    if value is None:
        subprocess.run(["reg", "delete", REG_KEY, "/v", "kelpie.exe", "/f"], capture_output=True)
    else:
        r = subprocess.run(["reg", "add", REG_KEY, "/v", "kelpie.exe", "/t", "REG_SZ", "/d", value, "/f"], capture_output=True, text=True)
        print(f"registry override for kelpie.exe = {value!r}: {r.stdout.strip()} {r.stderr.strip()}", flush=True)


def try_session(name, driver):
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
    result = {"driver": name, "path": driver, "version": version, "ok": ok, "seconds": round(time.time() - began, 1), "detail": detail}
    print(json.dumps(result), flush=True)
    if not ok and os.path.exists(log):
        print(f"--- last lines of {log}")
        print("\n".join(open(log, encoding="utf-8", errors="replace").read().splitlines()[-12:]))
    return result


def manual_launch(tag, port):
    """The app started by hand, its debugging port given by the registry override only: does the web view's command line carry it,
    and does the port answer?"""
    data = tempfile.mkdtemp(prefix="kelpie-launch-")
    env = dict(os.environ, KELPIE_ENDPOINT=f"kelpie-launch-{tag}", KELPIE_DATA_DIR=data, KELPIE_E2E="1")
    env.pop("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", None)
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
results.append(try_session("webview2-exact", driver))
ok = results[-1]["ok"]
if not ok:
    registry_args("--remote-debugging-port=9333")
    launches.append(manual_launch("registry-port", 9333))
    registry_args("--remote-debugging-port=0")
    results.append(try_session("webview2-exact-registry", driver))
    ok = results[-1]["ok"]
    if not ok:
        registry_args(None)

with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as f:
    f.write(f"MSEDGEDRIVER={driver}\n")
json.dump({"chosen": driver, "session opened": ok, "tries": results, "launches": launches}, open(os.path.join(OUT, "driver-probe.json"), "w"), indent=1)
print(f"MSEDGEDRIVER={driver}; a session opened: {ok}")
