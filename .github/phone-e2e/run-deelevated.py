"""Runs one e2e script as a basic user (medium integrity, `runas /trustlevel:0x20000`) instead of the runner's elevated administrator, with
this process's environment and folder. On the hosted runner an elevated app's WebView2 drops WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS, so
msedgedriver never gets its debugging port; everything a GUI script starts (tauri-driver, the app, its daemon, the script's own windows)
then runs at the same, lower level. Output goes to e2e-out/<name>.log, the exit code and duration to e2e-out/<name>.exit, as run-one.sh.

    python .github/phone-e2e/run-deelevated.py <name> <timeout-seconds> <command...>
"""
import os
import subprocess
import sys
import time

name, timeout, cmd = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
out, work = os.path.abspath("e2e-out"), os.path.abspath("e2e-work")
os.makedirs(out, exist_ok=True)
os.makedirs(work, exist_ok=True)
log, rc = os.path.join(out, f"{name}.log"), os.path.join(work, f"{name}.rc")
for path in (log, rc):
    if os.path.exists(path):
        os.remove(path)
if os.environ.get("E2E_DEELEVATE") != "1":
    # A debug app now hands WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS to WebView2 through its own window options, which an elevated
    # WebView2 keeps: the script runs as the runner's own user, in this process.
    print(f"== {name}: {subprocess.list2cmdline(cmd)}", flush=True)
    began = time.time()
    with open(log, "w", encoding="utf-8") as f:
        try:
            code = subprocess.run(cmd, stdout=f, stderr=subprocess.STDOUT, timeout=timeout).returncode
        except subprocess.TimeoutExpired:
            code = 124
    print(open(log, encoding="utf-8", errors="replace").read()[-20000:], flush=True)
    with open(os.path.join(out, f"{name}.exit"), "w") as f:
        f.write(f"{code} {int(time.time() - began)}\n")
    print(f"== {name}: exit {code}", flush=True)
    sys.exit(code)
bat = os.path.join(work, f"deelevated-{name}.cmd")
with open(bat, "w", encoding="utf-8") as f:
    f.write(f'@echo off\r\ncd /d "{os.getcwd()}"\r\nwhoami /groups | findstr /C:"Mandatory Label" > "{log}"\r\n'
            f'{subprocess.list2cmdline(cmd)} >> "{log}" 2>&1\r\necho %ERRORLEVEL% > "{rc}"\r\n')
print(f"== {name} (basic user): {subprocess.list2cmdline(cmd)}", flush=True)
began = time.time()
started = subprocess.run(["runas", "/trustlevel:0x20000", f'cmd /c "{bat}"'], capture_output=True, text=True)
if started.returncode:
    print(f"runas failed: {started.stdout} {started.stderr}", flush=True)
shown = 0
while not os.path.exists(rc) and time.time() - began < timeout:
    time.sleep(2)
    if os.path.exists(log):
        text = open(log, encoding="utf-8", errors="replace").read()
        print(text[shown:], end="", flush=True)
        shown = len(text)
time.sleep(1)
if os.path.exists(log):
    print(open(log, encoding="utf-8", errors="replace").read()[shown:], flush=True)
code = int(open(rc).read().strip() or 1) if os.path.exists(rc) else 124
with open(os.path.join(out, f"{name}.exit"), "w") as f:
    f.write(f"{code if os.path.exists(rc) else 'timeout'} {int(time.time() - began)}\n")
print(f"== {name}: exit {code}", flush=True)
sys.exit(code)
