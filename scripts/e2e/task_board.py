"""The cross-project task board, end to end on an isolated daemon (never the user's).

    python scripts/e2e/task_board.py <kelpied.exe> [--ai]

No-AI part (always runs, no model calls): two fake agents (scripts/e2e/fake_board_agent.py) registered as custom
agents, so roster picks see them as installed. Covers: the roster surviving a restart; owner-filed tasks ready at
once while an agent-filed one waits in the inbox; the plan-implement-review lifecycle with a review that fails
once and sends its findings back; a usage-limited seat skipped for the next one, with the reason in policy.roster;
a report from a superseded dispatch ignored after a retry; a race of two agents picked by the owner; costs in the
roster answer.

--ai: real agents on the user's own sign-ins (paid model calls — run only when asked): two scratch git projects,
three small tasks, project A implementing with codex and project B with agy, plan and review on the built-in
roster. Writes plans/reports/e2e-261201-task-board.json and keeps the scratch dirs.
"""
import importlib.util
import json
import os
import subprocess
import re
import sys
import tempfile
import time

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

exe = os.path.abspath(sys.argv[1])
AI = "--ai" in sys.argv
os.environ["KELPIE_ENDPOINT"] = f"kelpie-board-e2e-{os.getpid()}"
os.environ["KELPIE_DATA_DIR"] = tempfile.mkdtemp(prefix="kelpie-boarde2e-")
os.environ["KELPIE_E2E"] = "1"
for k in ("KELPIE_SESSION_ID", "KELPIE_SESSION_TOKEN", "KELPIE_DISPATCH_ID"):
    os.environ.pop(k, None)

spec = importlib.util.spec_from_file_location("kelpie_call", os.path.join(os.path.dirname(__file__), "..", "kelpie-call.py"))
kc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(kc)

results = []


def check(name, ok, detail=""):
    results.append((name, ok))
    detail = str(detail).encode("ascii", "replace").decode()
    print(("PASS " if ok else "FAIL ") + name + (f"  ({detail})" if detail else ""), flush=True)


def until(fn, seconds, gap=0.5):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if fn():
                return True
        except Exception:
            pass
        time.sleep(gap)
    return False


def start():
    env = dict(os.environ)
    d = subprocess.Popen([exe, "serve"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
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


ROOT = tempfile.mkdtemp(prefix="kelpie-board-e2e-scratch-")
STATE = os.path.join(ROOT, "state")
os.makedirs(STATE, exist_ok=True)
FAKE_PY = os.path.join(os.path.dirname(__file__), "fake_board_agent.py")


def make_repo(name):
    path = os.path.join(ROOT, name)
    os.makedirs(path)
    subprocess.run(["git", "init", "-b", "main"], cwd=path, capture_output=True)
    with open(os.path.join(path, "README.md"), "w") as f:
        f.write(f"# {name}\n")
    subprocess.run(["git", "add", "-A"], cwd=path, capture_output=True)
    subprocess.run(["git", "-c", "user.email=e@e", "-c", "user.name=e", "commit", "-m", "start"], cwd=path, capture_output=True)
    return path


REPO_A = make_repo("project-a")
REPO_B = make_repo("project-b")


def fake(kind):
    return {"id": kind, "label": f"Fake {kind}", "bin": sys.executable, "launch": ["-X", "utf8", FAKE_PY, "--kind", kind], "yolo": [], "resume_latest": [], "prompt": "argv", "acp": []}


def spec_text(token):
    return f"TOKEN={token}\nSTATE={STATE}\nDo the work this token names."


def board_tasks(c):
    return {t["id"]: t for t in c.call("task.list", {})}


def runs(c):
    return {r["id"]: r for r in c.call("run.list", {})}


def status_of(c, tid):
    return board_tasks(c).get(tid, {}).get("status")


daemon, c = start()
try:
    check("daemon starts on its own endpoint", c is not None)
    c.call("agent.set_custom", {"agents": [fake("fakea"), fake("fakeb")]})
    c.call("mobile.set_launch", {"projects": [{"id": "proj-a", "name": "project-a", "path": REPO_A}, {"id": "proj-b", "name": "project-b", "path": REPO_B}], "agents": [{"kind": "fakea", "label": "Fake fakea", "args": [], "env": {"KELPIE_EXE": exe}}, {"kind": "fakeb", "label": "Fake fakeb", "args": [], "env": {"KELPIE_EXE": exe}}]})
    roster = {
        "plan": [{"agent": "fakea"}, {"agent": "fakeb"}],
        "implement": [{"agent": "fakea"}, {"agent": "fakeb"}],
        "review": [{"agent": "fakeb"}, {"agent": "fakea"}],
        "research": [{"agent": "fakea"}],
    }
    c.call("policy.resources.set", {"projects": {"proj-a": {"roster": roster, "roster_only": True}, "proj-b": {"roster": roster, "roster_only": True}}})
    stop(daemon, c)
    daemon, c = start()
    c.call("mobile.set_launch", {"projects": [{"id": "proj-a", "name": "project-a", "path": REPO_A}, {"id": "proj-b", "name": "project-b", "path": REPO_B}], "agents": [{"kind": "fakea", "label": "Fake fakea", "args": [], "env": {"KELPIE_EXE": exe}}, {"kind": "fakeb", "label": "Fake fakeb", "args": [], "env": {"KELPIE_EXE": exe}}]})
    seats = c.call("policy.roster", {"project": "proj-a"})
    impl = seats["roster"]["implement"]
    check("the roster survives a daemon restart", len(impl) == 2 and impl[0]["agent"] == "fakea", impl)

    # A task the owner files is ready at once; one filed from inside a session waits in the inbox.
    c.call("task.add", {"project": "proj-a", "title": "owner task", "spec": spec_text("owner1"), "template": "single"})
    check("an owner-filed task is ready at once", status_of(c, "k-1") == "ready", status_of(c, "k-1"))
    s = c.call("session.create", {"kind": "fakea", "cwd": REPO_A, "name": "filer", "env": {"KELPIE_EXE": exe}, "prompt": f"FILE_TASK\nPROJECT=proj-a\nSTATE={STATE}\nTOKEN=filer1"})
    check("the filer session starts", bool(s.get("id")), s)

    # The plan-implement-review lifecycle: the first review fails and sends its findings back, the second passes.
    life_id = c.call("task.add", {"project": "proj-a", "title": "lifecycle task", "spec": spec_text("life1"), "template": "plan_implement_review"})["id"]
    life_done = until(lambda: status_of(c, life_id) == "done", 180)
    check("plan-implement-review with one send-back ends done", life_done, status_of(c, life_id))
    task2 = board_tasks(c).get(life_id, {})
    check("the board task has the implement branch", bool((task2.get("result") or {}).get("branch")), task2.get("result"))
    check("the result is the review's verdict", "review" in ((task2.get("result") or {}).get("summary") or ""), task2.get("result"))
    run_id = task2.get("run_id")
    if run_id and run_id in runs(c):
        run = runs(c)[run_id]
        impl_task = next((t for t in run["tasks"] if t["id"] == "implement"), {})
        check("the send-back ran the implement task twice", (impl_task.get("attempts") or 0) >= 2, impl_task.get("attempts"))
        review_task = next((t for t in run["tasks"] if t["id"] == "review"), {})
        check("the review passed after the send-back", review_task.get("status") == "done", review_task.get("status"))

    # A race of the two fakes: both finish, the owner picks one.
    race_id = c.call("task.add", {"project": "proj-a", "title": "race task", "spec": spec_text("race1"), "template": "single", "race": True})["id"]
    raced = until(lambda: status_of(c, race_id) == "needs_you", 180)
    check("both race runs done - the task waits for the pick", raced, status_of(c, race_id))
    t6 = board_tasks(c).get(race_id, {})
    note = t6.get("note") or ""
    check("the pick note names both branches", "pick the result" in note and " or " in note, note)
    winner = t6.get("run_id")
    if winner:
        c.call("task.pick", {"id": race_id, "run_id": winner})
        check("the picked race task is done", until(lambda: status_of(c, race_id) == "done", 20), status_of(c, race_id))
        loser = (t6.get("race_runs") or [None])[0]
        if loser and loser in runs(c):
            check("the loser run is finished or cancelled", runs(c).get(loser, {}).get("status") in ("done", "cancelled", "failed"), runs(c).get(loser, {}).get("status"))


    # A seat at its usage limit is skipped for the next one, and policy.roster says why.
    c.call("session.create", {"kind": "fakea", "cwd": REPO_A, "name": "limiter", "env": {"KELPIE_EXE": exe}, "prompt": f"TRIGGER_LIMIT\nSTATE={STATE}\nTOKEN=limit1"})

    def limit_seen():
        sk = c.call("policy.roster", {"project": "proj-a"})["picks"]["implement"]["skipped"]
        return any("fakea" in json.dumps(x.get("seat")) and "limit" in x.get("reason", "") for x in sk)
    limit_registered = until(limit_seen, 30)
    check("the limit hook of the fake registers", limit_registered, c.call("policy.roster", {"project": "proj-a"})["picks"]["implement"])
    lim_id = c.call("task.add", {"project": "proj-b", "title": "limited seat task", "spec": spec_text("lim1"), "template": "single"})["id"]
    picked_b = until(lambda: status_of(c, lim_id) in ("dispatched", "done"), 60)
    check("the task of the limited seat's project still dispatches", picked_b, status_of(c, lim_id))
    seats = c.call("policy.roster", {"project": "proj-b"})
    skipped = seats["picks"]["implement"]["skipped"]
    check("policy.roster says the limited seat is skipped", any("fakea" in json.dumps(sk.get("seat")) and "limit" in sk.get("reason", "") for sk in skipped), skipped)
    pick = seats["picks"]["implement"]["seat"]
    check("the next seat is picked instead", pick and pick["agent"] == "fakeb", pick)

    # A report of a superseded dispatch (the task was retried) is ignored.
    retry_id = c.call("task.add", {"project": "proj-b", "title": "retry task", "spec": spec_text("failme"), "template": "single"})["id"]
    until(lambda: status_of(c, retry_id) == "dispatched", 60)
    t5 = board_tasks(c).get(retry_id, {})
    rid5 = t5.get("run_id")
    old_dispatch = None
    old_session = None
    if rid5:
        def got_session():
            r = runs(c).get(rid5)
            if r and r["tasks"][0].get("session_id"):
                return True
            return False
        until(got_session, 30)
        r = runs(c).get(rid5)
        if r:
            old_dispatch = r["tasks"][0].get("dispatch_id")
            old_session = r["tasks"][0].get("session_id")
    check("the first attempt has a dispatch id and a session", bool(old_dispatch and old_session), (old_dispatch, old_session))
    if old_dispatch:
        until(lambda: status_of(c, retry_id) == "failed", 60)
        # A retry inside the same run supersedes the dispatch; a board retry would file a whole new run.
        c.call("run.retry", {"id": rid5, "task": runs(c)[rid5]["tasks"][0]["id"]})

        def redispatched():
            r = c.call("run.get", {"id": rid5})
            return r["tasks"][0].get("dispatch_id") not in (None, old_dispatch)
        redid = until(redispatched, 60)
        check("the retried task redispatches inside its run", redid, c.call("run.get", {"id": rid5})["tasks"][0].get("dispatch_id"))
        time.sleep(0.5)
        ans = None
        try:
            ans = c.call("run.report", {"session_id": old_session, "status": "done", "summary": "stale", "dispatch_id": old_dispatch})
        except BaseException as e:
            ans = {"error": str(e)}
        check("the superseded dispatch's report is ignored", isinstance(ans, dict) and ans.get("ignored") is True, ans)

    # Costs of the finished work are in the roster answer.
    def costs_there():
        seats = c.call("policy.roster", {"project": "proj-a"})
        return len(seats.get("costs", {}).get("implement", [])) > 0
    check("the roster answer carries implement costs", until(costs_there, 30), c.call("policy.roster", {"project": "proj-a"}).get("costs", {}).keys())

    # What the agent filed waits in the inbox.
    check("a task filed from inside a session waits in the inbox", until(lambda: any(t.get("created_by", "").startswith("session:") and t.get("status") == "inbox" for t in board_tasks(c).values()), 60),
          [(t["id"], t.get("status"), t.get("created_by")) for t in board_tasks(c).values()])

finally:
    stop(daemon, c)



def run_ai():
    """Real agents on the user's own sign-ins: three small tasks across two scratch projects, then the report."""
    root = tempfile.mkdtemp(prefix="kelpie-board-ai-")
    repos = {}
    for name, files in {
        "ai-a": {"calc.py": "def add(a, b):\n    return a + b\n", "test_calc.py": "from calc import add\n\n\ndef test_add():\n    assert add(1, 2) == 3\n"},
        "ai-b": {"textutil.py": "def shout(s):\n    return s.upper()\n", "test_textutil.py": "from textutil import shout\n\n\ndef test_shout():\n    assert shout('hi') == 'HI'\n"},
    }.items():
        path = os.path.join(root, name)
        os.makedirs(path)
        subprocess.run(["git", "init", "-b", "main"], cwd=path, capture_output=True)
        for fn, content in files.items():
            with open(os.path.join(path, fn), "w") as f:
                f.write(content)
        subprocess.run(["git", "add", "-A"], cwd=path, capture_output=True)
        subprocess.run(["git", "-c", "user.email=e@e", "-c", "user.name=e", "commit", "-m", "start"], cwd=path, capture_output=True)
        repos[name] = path
    daemon, c = start()
    try:
        # The launch catalogue as the window would push it: the agents with the person's permission flags (the yolo
        # preset of each — the real app profile is not readable here, and these are what its "skip permissions" mode sends).
        c.call("mobile.set_launch", {"projects": [{"id": "ai-a", "name": "ai-a", "path": repos["ai-a"]}, {"id": "ai-b", "name": "ai-b", "path": repos["ai-b"]}], "agents": [
            {"kind": "claude", "label": "Claude Code", "args": ["--dangerously-skip-permissions"], "env": {}},
            {"kind": "codex", "label": "Codex", "args": ["--dangerously-bypass-approvals-and-sandbox"], "env": {}},
            {"kind": "agy", "label": "Antigravity", "args": ["--dangerously-skip-permissions"], "env": {}},
        ]})
        c.call("policy.resources.set", {"projects": {
            "ai-a": {"roster": {"implement": [{"agent": "codex"}]}, "roster_only": False},
            "ai-b": {"roster": {"implement": [{"agent": "agy", "model": "gemini-4-hydrogen-low"}]}, "roster_only": False},
        }})
        filed = []
        specs = [
            ("ai-a", "subtract with a test", "In calc.py add a function subtract(a, b) returning a - b, and in test_calc.py a test test_subtract asserting subtract(5, 3) == 2. Run the tests."),
            ("ai-a", "multiply with a test", "In calc.py add a function multiply(a, b) returning a * b, and in test_calc.py a test test_multiply asserting multiply(2, 4) == 8. Run the tests."),
            ("ai-b", "whisper with a test", "In textutil.py add a function whisper(s) returning s.lower(), and in test_textutil.py a test test_whisper asserting whisper('HI') == 'hi'. Run the tests."),
        ]
        for project, title, spec_text in specs:
            c.call("task.add", {"project": project, "title": title, "spec": spec_text, "template": "plan_implement_review"})
            filed.append(title)
        def answer_trust_prompts():
            # What the person would do on the first dispatch into a fresh project: the agent asks to trust the
            # folder once (claude and codex key the answer on the repository's main root, so once covers the
            # worktrees that come after). The harness answers as the person would.
            try:
                sessions = {x["id"]: x for x in c.call("session.list")}
                for r in runs(c).values():
                    if r["status"] != "running":
                        continue
                    for t in r["tasks"]:
                        sid = t.get("session_id")
                        if not sid or sid not in sessions or t.get("status") != "running":
                            continue
                        text = c.call("session.read", {"handle": sessions[sid]["handle"], "lines": 40})["text"]
                        if not re.search(r"trust (this|the contents)|Do you trust|Trust this folder", text, re.I):
                            continue
                        handle = sessions[sid]["handle"]
                        if "No, exit" in text and text.find("No, exit") < text.find("Yes"):
                            c.call("session.input", {"handle": handle, "data": "\x1b[B"})
                            time.sleep(0.4)
                        c.call("session.input", {"handle": handle, "data": "\r"})
                        print(f"answered a trust prompt for {t.get('kind')} in run {r['id'][:8]}", flush=True)
            except Exception as e:
                print("trust watch hiccup:", str(e)[:120], flush=True)

        deadline = time.time() + 40 * 60
        while time.time() < deadline:
            tasks = board_tasks(c)
            states = {t["title"]: t["status"] for t in tasks.values() if t["title"] in filed}
            if len(states) == 3 and all(st in ("done", "failed", "cancelled", "needs_you") for st in states.values()):
                break
            answer_trust_prompts()
            time.sleep(20)
        seats = c.call("policy.roster", {"project": "ai-a"}).get("costs", {})
        seats_b = c.call("policy.roster", {"project": "ai-b"}).get("costs", {})
        report = {"scratched_at": root, "projects": {k: repos[k] for k in repos}, "tasks": []}
        for t in board_tasks(c).values():
            if t["title"] not in filed:
                continue
            entry = {"title": t["title"], "project": t.get("project_id"), "status": t.get("status"), "note": t.get("note"),
                     "branch": (t.get("result") or {}).get("branch"), "summary": (t.get("result") or {}).get("summary")}
            rid = t.get("run_id")
            if rid and rid in runs(c):
                run = runs(c)[rid]
                review = next((x for x in run["tasks"] if x["id"] == "review"), {})
                entry["review_verdict"] = review.get("status")
                entry["run_tasks"] = [{"id": x["id"], "role": x.get("role"), "status": x.get("status"), "attempts": x.get("attempts")} for x in run["tasks"]]
            report["tasks"].append(entry)
        report["seat_costs"] = {"ai-a": seats, "ai-b": seats_b}
        out = os.path.join(os.path.dirname(__file__), "..", "..", "plans", "reports", "e2e-261201-task-board.json")
        os.makedirs(os.path.dirname(out), exist_ok=True)
        with open(out, "w", encoding="utf-8") as f:
            json.dump(report, f, indent=2)
        print(f"report at {os.path.abspath(out)}")
        print(json.dumps(report, indent=1)[:3000])
        print(f"scratch kept at {root}")
    finally:
        stop(daemon, c)


if AI:
    run_ai()

print(f"scratch kept at {ROOT}")
failed = [n for n, ok in results if not ok]
print(f"{len(results) - len(failed)} passed, {len(failed)} failed" + (": " + "; ".join(failed) if failed else ""))
sys.exit(1 if failed else 0)
