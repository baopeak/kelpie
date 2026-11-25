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

def powershell(command):
    return subprocess.run(["powershell", "-NoProfile", "-Command", command], capture_output=True, text=True).stdout


def manual_launch(tag, extra_env):
    """The app started by hand with a fixed debugging port in WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS, as msedgedriver does with port 0:
    does the web view take the argument, does its port answer, and where is DevToolsActivePort written?"""
    import urllib.request

    port = 9333
    data = tempfile.mkdtemp(prefix="kelpie-launch-")
    env = dict(os.environ, KELPIE_ENDPOINT=f"kelpie-launch-{tag}", KELPIE_DATA_DIR=data, KELPIE_E2E="1",
               WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=f"--remote-debugging-port={port} --enable-logging --log-level=0", **extra_env)
    out = open(os.path.join(OUT, f"launch-{tag}-app.log"), "w", encoding="utf-8")
    app_proc = subprocess.Popen([app], env=env, stdout=out, stderr=subprocess.STDOUT)
    answer, began = None, time.time()
    while time.time() - began < 45 and answer is None:
        time.sleep(1)
        if app_proc.poll() is not None:
            answer = f"the app ended with {app_proc.returncode}"
            break
        try:
            answer = urllib.request.urlopen(f"http://127.0.0.1:{port}/json/version", timeout=2).read().decode()[:300]
        except Exception:  # noqa: BLE001 - not up yet
            pass
    report = {"tag": tag, "debug port answer": answer, "seconds": round(time.time() - began, 1)}
    desktop_picture(os.path.join(OUT, f"launch-{tag}-desktop.png"))
    report["webview processes"] = powershell(
        "Get-CimInstance Win32_Process -Filter \"Name='msedgewebview2.exe' or Name='kelpie.exe'\" | "
        "ForEach-Object { '{0} {1} {2}' -f $_.ProcessId, $_.ParentProcessId, $_.CommandLine }")[:6000]
    report["DevToolsActivePort files"] = powershell(
        "Get-ChildItem -Path $env:LOCALAPPDATA, $env:TEMP, '" + data + "' -Recurse -Filter DevToolsActivePort -ErrorAction SilentlyContinue | "
        "ForEach-Object { $_.FullName + ' ' + $_.LastWriteTime }")
    subprocess.run(["taskkill", "/F", "/T", "/PID", str(app_proc.pid)], capture_output=True)
    kill("kelpie.exe", "kelpied.exe", "msedgewebview2.exe")
    out.close()
    print(json.dumps(report, indent=1), flush=True)
    return report


launches = []
if chosen is None:
    launches.append(manual_launch("plain", {}))
    launches.append(manual_launch("own-profile", {"WEBVIEW2_USER_DATA_FOLDER": tempfile.mkdtemp(prefix="wv2-profile-")}))
    launches.append({"policies": powershell("reg query HKLM\\SOFTWARE\\Policies\\Microsoft /s 2>&1 | Out-String; reg query HKCU\\SOFTWARE\\Policies\\Microsoft /s 2>&1 | Out-String")[:6000]})
    launches.append({"webview2 runtimes": powershell("Get-ChildItem 'C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application' | Select-Object -ExpandProperty Name | Out-String")})
    print(launches[-2]["policies"], flush=True)

if chosen is None:
    chosen =os.environ.get("WV2_DRIVER") if os.path.isfile(os.environ.get("WV2_DRIVER", "")) else os.environ.get("EDGE_DRIVER", "")
with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as f:
    f.write(f"MSEDGEDRIVER={chosen}\n")
json.dump({"chosen": chosen, "tries": results, "launches": launches},open(os.path.join(OUT, "driver-probe.json"), "w"), indent=1)
print(f"MSEDGEDRIVER={chosen}")
