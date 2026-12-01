"""A fake coding agent for the task-board end-to-end check: no model, no cost, behaves by the prompt's first line.

    python fake_board_agent.py "<the prompt>"   (kelpied starts it with the prompt as an argument)

What it does, by the brief's first line:
- "Plan this task"     → reports done with a short plan.
- "Implement this task"→ writes <state>/impl-<token>.txt into the cwd, git-commits it when the cwd is a git repo,
                         reports done. A rerun (findings in the prompt) works the same.
- "Review the implementation" → the first review of a token reports failed with findings; once <state>/review-<token>
                         exists, it reports done. The token is the `TOKEN=<x>` line the spec carries; the state folder
                         is the `STATE=<path>` line, so implement (in its worktree) and review (in the run folder)
                         share it.
- Any prompt           → reports done (single-template tasks, race runs).
- A prompt with TRIGGER_LIMIT first reports the usage-limit hook (the real path: hook.report StopFailure
  rate_limit) for its own agent kind, then exits without reporting.

Reports use the report command the prompt itself names ("<kelpied>" run report …), inheriting the session's
KELPIE_* environment. Everything it does goes to <state>/fake-log-<kind>.txt so the driver can read it.
"""
import json
import os
import re
import subprocess
import sys
import time

args = sys.argv[1:]
kind = os.environ.get("KELPIE_FAKE_KIND", "fake")
if "--kind" in args:
    i = args.index("--kind")
    if len(args) > i + 1:
        kind = args[i + 1]
        del args[i:i + 2]
prompt = args[-1] if args else ""
first = prompt.strip().splitlines()[0] if prompt.strip() else ""


def field(name):
    m = re.search(rf"^{name}=(.+)$", prompt, re.M)
    return m.group(1).strip() if m else ""


state = field("STATE") or os.environ.get("KELPIE_FAKE_STATE", ".")
token = field("TOKEN") or "plain"
os.makedirs(state, exist_ok=True)


def log(line):
    with open(os.path.join(state, f"fake-log-{kind}.txt"), "a", encoding="utf-8") as f:
        f.write(line + "\n")


def report_exe():
    m = re.search(r'"([^"]+)" run report', prompt)
    if m:
        return m.group(1)
    import shutil
    return os.environ.get("KELPIE_EXE") or shutil.which("kelpied") or "kelpied"


def run_report(status, summary):
    exe = report_exe()
    subprocess.run([exe, "run", "report", status, summary], timeout=60)
    log(f"reported {status}: {summary}")


def hook_limit():
    exe = report_exe()
    # The real hook path: what the agents' own hook configuration runs, authenticating as this session.
    payload = json.dumps({"hook_event_name": "StopFailure", "error": "rate_limit", "last_assistant_message": "You have hit your 5-hour limit, resets 11:59pm (local)"})
    subprocess.run([exe, "hook", kind, payload], timeout=60)
    log("reported the usage limit")


def file_task(project, title, spec_text):
    # Inside the session the CLI authenticates as the session, so the task lands in the inbox for approval.
    exe = report_exe()
    payload = json.dumps({"project": project, "title": title, "spec": spec_text, "template": "single"})
    r = subprocess.run([exe, "call", "task.add", payload], timeout=60, capture_output=True, text=True)
    log(f"filed a task: {r.stdout.strip()[:200]} {r.stderr.strip()[:100]}")


log(f"start cwd={os.getcwd()} first={first[:60]!r}")

if "TRIGGER_LIMIT" in prompt:
    hook_limit()
    # No report: this session ends without a verdict, the way an agent dies at its limit.
    sys.exit(0)

if first.startswith("FILE_TASK"):
    file_task(field("PROJECT"), f"task filed by {kind}", f"TOKEN=filed-{token}\nSTATE={state}\nFiled from inside a session.")
    sys.exit(0)

if first.startswith("Plan this task"):
    time.sleep(0.2)
    run_report("done", f"plan for {token}: step one, step two")
elif first.startswith("Implement this task"):
    with open(f"impl-{token}.txt", "w", encoding="utf-8") as f:
        f.write(f"implemented {token} by {kind}\n")
    if os.path.exists(os.path.join(os.getcwd(), ".git")):
        subprocess.run(["git", "add", "-A"], timeout=30)
        subprocess.run(["git", "-c", "user.email=fake@e2e", "-c", "user.name=fake", "commit", "-m", f"implement {token}"], timeout=30)
    time.sleep(0.2)
    run_report("done", f"implemented {token}")
elif first.startswith("Review the implementation"):
    marker = os.path.join(state, f"review-{token}")
    if os.path.exists(marker):
        run_report("done", f"review of {token}: correct")
    else:
        with open(marker, "w") as f:
            f.write("failed once\n")
        run_report("failed", f"review of {token}: the implementation is missing a test")
else:
    # A single-template or race brief: do the work and report done.
    with open(f"single-{token}-{kind}.txt", "w", encoding="utf-8") as f:
        f.write(f"single {token} by {kind}\n")
    if os.path.exists(os.path.join(os.getcwd(), ".git")):
        subprocess.run(["git", "add", "-A"], timeout=30)
        subprocess.run(["git", "-c", "user.email=fake@e2e", "-c", "user.name=fake", "commit", "-m", f"single {token} by {kind}"], timeout=30)
    time.sleep(0.2)
    if token.startswith("fail"):
        run_report("failed", f"{kind} could not do {token}")
    else:
        run_report("done", f"{kind} did {token}")
