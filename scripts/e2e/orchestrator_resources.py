"""The orchestrator's settings and views, end to end on an isolated daemon (never the user's).

    python scripts/e2e/orchestrator_resources.py <kelpied.exe>

No agent runs (none is paid for): what needs one, the queue, the mail hold, the ledger's reads and the review loop, is
covered by the daemon's own tests. This checks, through the daemon's socket as the window uses it:
- a project's tier, rank, budget and pair, and a tier's model, are kept across a restart of the daemon;
- a reservation larger than the computer can keep free is refused with the numbers, and one that fits is kept;
- `usage.get` lists a project with a budget, its standing `ok` before anything was spent;
- `gate.holds` answers (nothing held) and `gate.run_now` of a command not held is refused;
- `sub.deliver_now` answers for a session with nothing waiting.
That a program in a session is refused the person's methods (usage, holds, deliver now, policy) is the daemon's auth tests'.
"""
import importlib.util
import os
import subprocess
import sys
import tempfile
import time

exe = os.path.abspath(sys.argv[1])
os.environ["KELPIE_ENDPOINT"] = f"kelpie-orch-test-{os.getpid()}"
os.environ["KELPIE_DATA_DIR"] = tempfile.mkdtemp(prefix="kelpie-orch-")
os.environ["KELPIE_E2E"] = "1"
for k in ("KELPIE_SESSION_ID", "KELPIE_SESSION_TOKEN"):
    os.environ.pop(k, None)

spec = importlib.util.spec_from_file_location("kelpie_call", os.path.join(os.path.dirname(__file__), "..", "kelpie-call.py"))
kc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(kc)

results = []


def check(name, ok, detail=""):
    results.append((name, ok))
    detail = str(detail).encode("ascii", "replace").decode()
    print(("PASS " if ok else "FAIL ") + name + (f"  ({detail})" if detail else ""), flush=True)


def start():
    d = subprocess.Popen([exe, "serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(100):
        try:
            return d, kc.Conn()
        except OSError:
            time.sleep(0.1)
    return d, None


def stop(d, c):
    try:
        c.call("daemon.shutdown", {})
    except Exception:
        pass
    try:
        d.wait(15)
    except subprocess.TimeoutExpired:
        d.terminate()
        d.wait(10)


def refused(fn):
    try:
        fn()
        return None
    # The call helper ends a refused call with SystemExit and the daemon's message.
    except (Exception, SystemExit) as e:
        return str(e)


daemon, c = start()
try:
    check("daemon starts on its own endpoint", c is not None)
    pair = {"lead": {"agent": "claude", "model": "opus"}, "sidekick": {"agent": "codex", "model": "gpt-mini"}}
    c.call("policy.resources.set", {
        "projects": {"web": {"tier": "critical"}, "docs": {"tier": "background", "budget": {"day_usd": 5, "window_usd": 2}, "pair": pair}},
        "models": {"background": {"claude": "haiku"}},
    })
    stop(daemon, c)
    daemon, c = start()
    got = c.call("policy.resources.get", {})
    projects = got["policy"]["projects"]
    check("tiers are kept across a restart", projects["web"]["tier"] == "critical" and projects["docs"]["tier"] == "background", projects)
    check("a budget is kept", projects["docs"].get("budget") == {"day_usd": 5.0, "window_usd": 2.0}, projects["docs"].get("budget"))
    check("a pair is kept", projects["docs"].get("pair") == pair, projects["docs"].get("pair"))
    check("a tier's model is kept", got["policy"].get("models") == {"background": {"claude": "haiku"}}, got["policy"].get("models"))

    too_big = refused(lambda: c.call("policy.resources.set", {"projects": {"web": {"reserve": {"cores": 4096, "ram_mb": 10_000_000, "vram_mb": 0}}}}))
    check("a reservation that does not fit is refused with the numbers", too_big is not None and any(ch.isdigit() for ch in too_big), too_big)
    c.call("policy.resources.set", {"projects": {"web": {"reserve": {"cores": 1, "ram_mb": 512, "vram_mb": 0}}}})
    kept = c.call("policy.resources.get", {})["policy"]["projects"]["web"].get("reserve")
    check("a reservation that fits is kept", kept and kept["ram_mb"] == 512, kept)

    usage = c.call("usage.get", {})
    docs = usage["projects"].get("docs")
    check("usage lists a project with a budget, standing ok", docs and docs["standing"]["level"] == "ok" and docs["budget"]["day_usd"] == 5.0, docs)
    check("nothing is held", c.call("gate.holds", {}) == {"holds": []})
    check("running a command that is not held is refused", refused(lambda: c.call("gate.run_now", {"session": "x", "call": "y"})) is not None)

    tmp = tempfile.mkdtemp(prefix="kelpie-orch-cwd-")
    s = c.call("session.create", {"kind": "shell", "cwd": tmp, "name": "probe", "project_id": "docs"})
    check("deliver now answers for a session with nothing waiting", c.call("sub.deliver_now", {"to": s["id"]}) == {"mails": 0})

    c.call("session.close", {"handle": s["handle"]})
finally:
    if c:
        stop(daemon, c)
    else:
        daemon.terminate()

failed = [n for n, ok in results if not ok]
print(f"\n{len(results) - len(failed)}/{len(results)} passed")
sys.exit(1 if failed else 0)
