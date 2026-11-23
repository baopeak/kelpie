"""Trial: the git panel's merge line on the real app, for a project whose branch has an open pull request (Windows).

    python scripts/e2e/merge_line_trial.py <scratch-dir> <app> <kelpie-window> <repo-dir> [--out result.json]

<repo-dir> is a clone of the repository checked out at a branch that has an open pull request, with `origin` on GitHub and the
base branch fetched; `gh` must be signed in (in CI: `GH_TOKEN`). The app is started isolated (its own daemon endpoint and data
folder) with that clone as its only project, the git panel is opened through the window helper, and the line next to the pull
request is read from the accessibility outline: it must say whether the pull request can be merged.
"""
import argparse
import json
import os
import subprocess
import sys
import time


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("scratch")
    ap.add_argument("app")
    ap.add_argument("helper")
    ap.add_argument("repo")
    ap.add_argument("--out")
    args = ap.parse_args()
    scratch, app, helper, repo = (os.path.abspath(p) for p in (args.scratch, args.app, args.helper, args.repo))
    os.makedirs(os.path.join(scratch, "data"), exist_ok=True)
    kelpied = os.path.join(os.path.dirname(app), "kelpied.exe")
    tag = f"merge-line-{os.getpid()}"
    env = dict(os.environ, KELPIE_ENDPOINT=f"kelpie-{tag}", KELPIE_DATA_DIR=os.path.join(scratch, "data"), KELPIE_DAEMON_PATH=kelpied, KELPIE_E2E="1", KELPIE_WINDOW_SCOPE=tag)
    env.pop("KELPIE_WINDOW_DESKTOP", None)
    project = "p-merge-line"
    state = {
        "version": 3, "projects": [{"id": project, "name": "repo", "path": repo.replace("\\", "/"), "color": "#4f8cff"}], "activeProject": project, "workspaces": {},
        "settings": {}, "recent": [], "collapsed": {}, "keymap": {}, "approvedSetups": {}, "hibernated": [], "inbox": [],
        "reviewNotes": {}, "floating": {"sessions": [], "active": None, "open": False},
    }
    with open(os.path.join(scratch, "data", "app-state.json"), "w", encoding="utf-8") as f:
        json.dump(state, f)

    def kw(*a):
        r = subprocess.run([helper, *a], env=env, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120)
        return r.stdout

    checks = []

    def check(name, passed, detail=""):
        checks.append({"name": name, "ok": bool(passed), "detail": detail})
        print(("ok   " if passed else "FAIL ") + name + ("" if passed else f": {detail}"))
        return passed

    def outline_until(words, seconds):
        until, text = time.time() + seconds, ""
        while time.time() < until:
            text = kw("tree", window, "--max", "2000")
            if all(w.lower() in text.lower() for w in words):
                break
            time.sleep(1)
        return text

    def button_id(text, starts):
        for line in text.splitlines():
            s = line.strip()
            if s.lower().startswith(('button "' + starts).lower()) and "[" in s:
                return s[s.index("[") + 1 : s.index("]")]
        return None

    window = None
    try:
        started = kw("launch", app)
        mains = [l.split()[0] for l in started.splitlines() if '"Kelpie' in l and " dialog " not in l]
        if not check("the app shows its window", mains, started.strip()):
            raise RuntimeError("no window")
        window = mains[0]
        first = outline_until(['button "Source control'], 60)
        kw("shot", window, os.path.join(scratch, "merge-line-first.png"))
        with open(os.path.join(scratch, "outline-first.txt"), "w", encoding="utf-8") as f:
            f.write(first)
        toggle = button_id(first, "Source control")
        if not check("the git panel's toggle is in the outline", toggle, f"{len(first.splitlines())} lines"):
            raise RuntimeError("no toggle")
        kw("act", window, toggle, "invoke")
        # The pull request is read through gh after the panel opens: the line comes when that answer does.
        panel = outline_until(["merge"], 60)
        with open(os.path.join(scratch, "outline-panel.txt"), "w", encoding="utf-8") as f:
            f.write(panel)
        kw("shot", window, os.path.join(scratch, "merge-line-panel.png"))
        lines = [l.strip() for l in panel.splitlines() if "merge" in l.lower()]
        check("the panel shows the pull request's merge line", any("can merge" in l.lower() or "cannot merge" in l.lower() for l in lines), " | ".join(lines)[:400])
        print("merge lines:", json.dumps(lines[:6]))
        low = panel.lower()
        check("a change to a workflow holds the merge", "a change needs a look" in low, " | ".join(lines)[:300])
        check("the flagged file is listed as a workflow", "ci.yml" in low and "workflow" in low, "")
        accept = button_id(panel, "Accept for this commit")
        if check("the flags can be accepted for this commit", accept, ""):
            kw("act", window, accept, "invoke")
            after = outline_until(["it is a draft"], 20)
            with open(os.path.join(scratch, "outline-accepted.txt"), "w", encoding="utf-8") as f:
                f.write(after)
            kw("shot", window, os.path.join(scratch, "merge-line-accepted.png"))
            gone = "a change needs a look" not in after.lower() and "it is a draft" in after.lower()
            check("once accepted the line moves on to the next reason (a draft)", gone, " | ".join(l.strip() for l in after.splitlines() if "merge" in l.lower())[:300])
    except Exception as e:  # noqa: BLE001 - a failed step is a failed check with its reason
        check("the trial ran to its end", False, str(e))
    finally:
        if window:
            kw("close", window)
            time.sleep(3)
        subprocess.run([kelpied, "stop"], env=env, capture_output=True, timeout=30)
    passed = sum(c["ok"] for c in checks)
    result = {"passed": passed, "failed": len(checks) - passed, "checks": checks}
    print(json.dumps({"passed": passed, "failed": len(checks) - passed}))
    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            json.dump(result, f, indent=2)
    sys.exit(0 if checks and passed == len(checks) else 1)


if __name__ == "__main__":
    main()
