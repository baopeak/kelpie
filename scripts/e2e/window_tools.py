"""The daemon's window tools used by a program running inside a real session (Windows): the program starts Notepad, lists its
windows, reads one as an outline, sets the text of its edit field, reads the text back, takes a picture and closes the window; two
calls the tools refuse are tried too. Then, from the user's side, the audit lists what was done without the text that was set, and a
restricted session is refused.

    python scripts/e2e/window_tools.py <scratch-dir> <app> [--out result.json]

<app> is a built app binary (`target/release/kelpie.exe`) with `kelpied.exe` and `kelpie-window.exe` next to it
(`cargo build --release -p kelpie-window`). The app itself is not started: only its daemon.

How the program acts as the session: a program in a session inherits KELPIE_SESSION_ID, KELPIE_SESSION_TOKEN and
KELPIE_SESSION_ENDPOINT from the daemon, and `kelpied call` authenticates with them (`kelpie_proto::cli_auth_params`), so
`kelpied call window.call '{"tool": ..., "args": ...}'` speaks as that session, with the role the daemon gives it: the scripting surface
for an unrestricted session while "agents control others" is on, its own session only for a restricted one. That is the path an agent's
`kelpie_window_*` tools take (`kelpied mcp` makes the same call), without needing an agent. `scripts/kelpie-call.py` is not used for it:
it only sends the user's token.

Everything runs isolated, set in this process before anything starts: its own daemon endpoint (KELPIE_ENDPOINT) and data folder
(KELPIE_DATA_DIR) under <scratch-dir>. The user's daemon and data are never reached. The script ends only what it started: its two
sessions, its daemon, and any Notepad that was not running when it began.

Meant for a runner, or a desktop nobody is typing on. Prints `ok` / `FAIL` per check and exits 1 when any failed.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time

# The program a session runs. Arguments: kelpied, the folder to write to, the mode (full or restricted), the text to set. It calls the
# window tools as the session (`kelpied call window.call`) and writes what each call answered, bounded, to <folder>/session-<mode>.json.
SESSION_PROGRAM = r'''
import json, os, re, shutil, subprocess, sys, time

kelpied, out_dir, mode, marker = sys.argv[1:5]
steps = []
LIMIT = 3000


def call(tool, args=None, keep=LIMIT):
    """One window.call as this session: the daemon's answer (bounded), or the error it gave."""
    params = {"tool": tool, "args": args or {}}
    try:
        r = subprocess.run([kelpied, "call", "window.call", json.dumps(params)], capture_output=True, text=True,
                           encoding="utf-8", errors="replace", timeout=90, stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired:
        steps.append({"tool": tool, "code": -1, "error": "timed out"})
        return -1, "", {}
    answer = {}
    if r.returncode == 0:
        try:
            answer = json.loads(r.stdout)
        except ValueError:
            answer = {}
    text = answer.get("text", "") if isinstance(answer, dict) else ""
    step = {"tool": tool, "code": r.returncode}
    if r.returncode == 0:
        step["text"] = text[:keep]
        image = answer.get("image") if isinstance(answer, dict) else None
        if image:
            step["image"] = {k: image.get(k) for k in ("mime", "path", "width", "height")}
            step["image"]["data_chars"] = len(image.get("data") or "")
    else:
        step["error"] = (r.stderr or r.stdout).strip()[:LIMIT]
    steps.append(step)
    return r.returncode, text if r.returncode == 0 else step["error"], answer


def finish(extra=None):
    body = {"mode": mode, "steps": steps}
    body.update(extra or {})
    tmp = os.path.join(out_dir, f"session-{mode}.json.tmp")
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(body, f, indent=2)
    os.replace(tmp, os.path.join(out_dir, f"session-{mode}.json"))
    sys.exit(0)


def targets(text):
    return re.findall(r"w:\d+:\d+", text)


if mode == "restricted":
    call("list")
    call("launch", {"program": "notepad.exe"})
    finish()

code, text, _ = call("launch", {"program": "notepad.exe"})
window = (targets(text) or [None])[0]
for _ in range(15):
    if window or code != 0:
        break
    time.sleep(1)
    code, text, _ = call("list")
    window = (targets(text) or [None])[0]
if not window:
    finish({"window": None})

call("list")

# The text field is the line with an id whose actions include set; its outline is kept whole for the record.
field, tree = None, ""
for _ in range(15):
    code, tree, _ = call("tree", {"window": window, "max": 1500}, keep=1000)
    for line in tree.splitlines():
        m = re.search(r"\[([0-9.\-]+)\].*\([^)]*\bset\b", line)
        if m:
            field = m.group(1)
            break
    if field:
        break
    time.sleep(1)
with open(os.path.join(out_dir, "tree-before.txt"), "w", encoding="utf-8") as f:
    f.write(tree)
if not field:
    finish({"window": window, "field": None})

call("act", {"window": window, "id": field, "action": "set", "text": marker})
after = ""
for _ in range(10):
    code, after, _ = call("tree", {"window": window, "max": 1500}, keep=200)
    if marker in after:
        break
    time.sleep(1)
with open(os.path.join(out_dir, "tree-after.txt"), "w", encoding="utf-8") as f:
    f.write(after)

code, _, answer = call("shot", {"window": window})
path = ((answer.get("image") or {}).get("path")) if isinstance(answer, dict) else None
picture = None
if path and os.path.isfile(path):
    picture = os.path.join(out_dir, "notepad.png")
    shutil.copy(path, picture)

# Two calls the tools do not allow: an action that is not offered, and starting Kelpie itself.
call("act", {"window": window, "id": field, "action": "focus"})
call("launch", {"program": "kelpie.exe"})

call("close", {"window": window})
gone = False
for _ in range(15):
    code, text, _ = call("list")
    if window not in text:
        gone = True
        break
    time.sleep(1)
finish({"window": window, "field": field, "picture": picture, "closed": gone})
'''


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("scratch")
    ap.add_argument("app")
    ap.add_argument("--out", help="write the result (checks) as JSON here")
    args = ap.parse_args()
    if sys.platform != "win32":
        raise SystemExit("the window tools run on Windows")

    scratch = os.path.abspath(args.scratch)
    app = os.path.abspath(args.app)
    folder = os.path.dirname(app)
    kelpied = os.path.join(folder, "kelpied.exe")
    helper = os.path.join(folder, "kelpie-window.exe")
    for what, path in (("app", app), ("daemon next to the app", kelpied), ("window helper next to the daemon", helper)):
        if not os.path.exists(path):
            raise SystemExit(f"{what} not found: {path}")
    os.makedirs(scratch, exist_ok=True)
    data = os.path.join(scratch, "data")
    work = os.path.join(scratch, "work")
    for d in (data, work):
        os.makedirs(d, exist_ok=True)
    endpoint = f"kelpie-window-tools-{os.getpid()}"
    marker = f"window-tools-text-{os.getpid()}-{int(time.time())}"

    # Set in this process before anything starts: the daemon and, through it, the sessions inherit them. The user's daemon is never named.
    os.environ.update({"KELPIE_ENDPOINT": endpoint, "KELPIE_DATA_DIR": data, "KELPIE_E2E": "1"})
    for k in ("KELPIE_SESSION_ID", "KELPIE_SESSION_TOKEN", "KELPIE_SESSION_ENDPOINT", "KELPIE_ALLOW_REAL_DAEMON", "KELPIE_WINDOW_DESKTOP", "KELPIE_WINDOW_SCOPE"):
        os.environ.pop(k, None)

    checks = []
    daemon_proc, daemon_log = None, None
    sessions = []

    def check(name, passed, detail=""):
        checks.append({"name": name, "ok": bool(passed), "detail": str(detail)[:400]})
        print(("ok   " if passed else "FAIL ") + name + (f": {detail}" if detail and not passed else ""), flush=True)
        return bool(passed)

    def call(method, params=None, timeout=60):
        """A call of the user's, through `kelpied call` with the user token of this script's own daemon: (exit code, answer or text)."""
        r = subprocess.run([kelpied, "call", method, json.dumps(params or {})], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=timeout, stdin=subprocess.DEVNULL)
        if r.returncode != 0:
            return r.returncode, (r.stderr or r.stdout).strip()
        try:
            return 0, json.loads(r.stdout)
        except ValueError:
            return 0, r.stdout

    def until(fn, seconds, step=0.5):
        end = time.time() + seconds
        while time.time() < end:
            v = fn()
            if v:
                return v
            time.sleep(step)
        return None

    def notepads():
        r = subprocess.run(["powershell", "-NoProfile", "-Command", "(Get-Process -Name notepad -ErrorAction SilentlyContinue).Id -join ' '"], capture_output=True, text=True, timeout=60)
        return {int(p) for p in r.stdout.split() if p.isdigit()}

    def read_json(path):
        try:
            with open(path, encoding="utf-8") as f:
                return json.load(f)
        except (OSError, ValueError):
            return None

    def run_session(name, mode):
        """A session that runs the program, and the program's own record of what each call answered."""
        program = os.path.join(work, "session_program.py")
        with open(program, "w", encoding="utf-8") as f:
            f.write(SESSION_PROGRAM)
        code, info = call("session.create", {
            "kind": "custom", "name": name, "cwd": work, "cols": 120, "rows": 30, "restricted": mode == "restricted",
            "args": [sys.executable, program, kelpied, scratch, mode, marker],
            "env": {"KELPIE_ENDPOINT": endpoint},
        })
        if not check(f"the {mode} session starts", code == 0 and isinstance(info, dict) and info.get("handle") is not None, info):
            return None
        sessions.append(info)
        result_path = os.path.join(scratch, f"session-{mode}.json")

        def alive():
            c, listed = call("session.list")
            return c == 0 and any(s.get("id") == info["id"] and s.get("alive") for s in listed)

        result = until(lambda: read_json(result_path), 240, 1)
        if result is None:
            c, screen = call("session.read", {"handle": info["handle"], "lines": 40})
            with open(os.path.join(scratch, f"session-{mode}-screen.txt"), "w", encoding="utf-8") as f:
                f.write(screen["text"] if c == 0 and isinstance(screen, dict) else str(screen))
            check(f"the {mode} session's program wrote its record", False, f"no record after 240 s; session alive: {alive()}")
        return result

    def step(result, tool, nth=0):
        """The nth record of `tool` the program made."""
        found = [s for s in (result or {}).get("steps", []) if s["tool"] == tool]
        return found[nth] if len(found) > nth else {}

    before = notepads()
    try:
        daemon_log = open(os.path.join(scratch, "daemon.log"), "wb")
        daemon_proc = subprocess.Popen([kelpied, "serve"], stdout=daemon_log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, env=os.environ.copy())
        up = until(lambda: call("daemon.info", timeout=15)[0] == 0, 40)
        if not check("the daemon starts on its own endpoint", up, f"endpoint {endpoint}"):
            raise RuntimeError("no daemon")

        # Window tools on, the person's own desktop off; sessions may script (the default, set so the check does not depend on it).
        code, policy = call("daemon.set_policy", {"window_agents": "on", "window_visible": False, "agents_control_others": True})
        policy = policy if isinstance(policy, dict) else {}
        check("the policy lets agents use windows on the hidden desktop only",
              code == 0 and policy.get("window_agents") == "on" and policy.get("window_visible") is False and policy.get("agents_control_others") is True, policy or code)
        code, seen = call("window.policy")
        check("the daemon offers the window tools", code == 0 and isinstance(seen, dict) and seen.get("mode") == "on", seen)

        # An unrestricted session that uses the tools.
        full = run_session("window-tools", "full")
        if full is not None:
            launched = step(full, "launch")
            check("launch starts Notepad and gives its window", launched.get("code") == 0 and re.search(r"w:\d+:\d+", launched.get("text", "")), launched.get("error") or launched.get("text", "")[:300])
            listed = step(full, "list")
            check("list shows the window", full.get("window") and full["window"] in listed.get("text", ""), listed.get("error") or listed.get("text", "")[:300])
            check("the outline has a field whose text can be set", full.get("field"), step(full, "tree").get("error") or step(full, "tree").get("text", "")[:400])
            sets = step(full, "act")
            check("setting the field's text is taken", sets.get("code") == 0, sets.get("error") or sets.get("text", ""))
            after = ""
            try:
                with open(os.path.join(scratch, "tree-after.txt"), encoding="utf-8") as f:
                    after = f.read()
            except OSError:
                pass
            check("the outline read again holds the text", marker in after, f"{len(after.splitlines())} lines")
            picture = full.get("picture")
            head = b""
            if picture and os.path.isfile(picture):
                with open(picture, "rb") as f:
                    head = f.read(8)
            shot = step(full, "shot")
            check("shot gives a picture", head == b"\x89PNG\r\n\x1a\n" and (shot.get("image") or {}).get("width", 0) > 0 and (shot.get("image") or {}).get("data_chars", 0) > 0, shot.get("error") or shot.get("image"))
            focus = step(full, "act", 1)
            check("an action that is not offered (focus) is refused", focus.get("code") not in (None, 0) and "one of" in focus.get("error", ""), focus.get("error") or focus.get("text"))
            kelpie = step(full, "launch", 1)
            check("starting Kelpie is refused", kelpie.get("code") not in (None, 0) and "Kelpie" in kelpie.get("error", ""), kelpie.get("error") or kelpie.get("text"))
            closed = step(full, "close")
            check("close is taken and the window leaves the list", closed.get("code") == 0 and full.get("closed"), closed.get("error") or closed.get("text", ""))

            # The user's side: what the audit holds.
            code, audit = call("window.audit", {"limit": 100})
            entries = audit.get("entries", []) if code == 0 and isinstance(audit, dict) else []
            ours = [e for e in entries if e.get("session") == full_id(sessions)]
            tools = [(e.get("tool"), e.get("action"), e.get("ok")) for e in ours]
            check("the audit lists the start, the set and the close", ("launch", None, True) in tools and ("act", "set", True) in tools and ("close", None, True) in tools, tools or audit)
            check("the audit lists the refused start of Kelpie", ("launch", None, False) in tools, tools)
            shown = json.dumps(audit)
            on_disk = ""
            try:
                with open(os.path.join(data, "window-audit.jsonl"), encoding="utf-8") as f:
                    on_disk = f.read()
                shutil.copy(os.path.join(data, "window-audit.jsonl"), os.path.join(scratch, "window-audit.jsonl"))
            except OSError:
                pass
            check("the audit never holds the text that was set", marker not in shown and marker not in on_disk and bool(on_disk), f"{len(on_disk)} bytes on disk")

        # A restricted session is refused.
        restricted = run_session("window-tools-restricted", "restricted")
        if restricted is not None:
            first, second = step(restricted, "list"), step(restricted, "launch")
            check("a restricted session is refused the window tools", first.get("code") not in (None, 0) and second.get("code") not in (None, 0) and "not available" in first.get("error", ""), first.get("error") or first.get("text"))
            code, audit = call("window.audit", {"limit": 100})
            mine = [e for e in audit.get("entries", []) if e.get("session") == sessions[-1]["id"]] if code == 0 and isinstance(audit, dict) else None
            check("the refused session left nothing in the audit", mine == [], mine)
    except Exception as e:  # noqa: BLE001 - whatever went wrong is a failed check with its reason
        check("the check ran to its end", False, repr(e))
    finally:
        for info in sessions:
            try:
                call("session.close", {"handle": info["handle"]}, timeout=30)
            except Exception as e:  # noqa: BLE001
                print(f"closing session {info.get('id')}: {e}", flush=True)
        if sessions:
            def all_closed():
                c, listed = call("session.list", timeout=15)
                return c == 0 and not any(s.get("id") in {i["id"] for i in sessions} for s in listed)
            check("both sessions are closed", until(all_closed, 30), "")
        # The daemon was started for this check: it is ended by its own endpoint, and by its process when it does not go.
        try:
            subprocess.run([kelpied, "stop", "--kill-sessions", "--wait"], capture_output=True, timeout=40, stdin=subprocess.DEVNULL)
        except Exception as e:  # noqa: BLE001
            print(f"stopping the daemon: {e}", flush=True)
        if daemon_proc is not None:
            try:
                daemon_proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                subprocess.run(["taskkill", "/PID", str(daemon_proc.pid), "/T", "/F"], capture_output=True)
            check("the daemon is stopped", daemon_proc.poll() is not None, "")
        if daemon_log:
            daemon_log.close()
        # Nothing may stay of what the sessions started: a Notepad that was not running when this began is ended and counted.
        left = until(lambda: not (notepads() - before), 10, 1)
        stray = notepads() - before
        for pid in stray:
            subprocess.run(["taskkill", "/PID", str(pid), "/F"], capture_output=True)
        check("no Notepad is left running", left, f"ended {sorted(stray)}")

    passed = sum(c["ok"] for c in checks)
    result = {"passed": passed, "failed": len(checks) - passed, "checks": checks}
    print(json.dumps({k: result[k] for k in ("passed", "failed")}))
    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            json.dump(result, f, indent=2)
    sys.exit(0 if passed == len(checks) and checks else 1)


def full_id(sessions):
    """The id of the first session started (the one that used the tools)."""
    return sessions[0]["id"] if sessions else None


if __name__ == "__main__":
    main()
