"""Merges a real (sample) pull request from an emulated phone through a real daemon.

    python -X utf8 scripts/e2e/phone_merge.py <kelpied.exe> <clone folder> [--number 106] [--method squash] [--out result.json]

`kelpied.exe` is a DEBUG build with the phone client embedded (`KELPIE_REQUIRE_PHONE=1 cargo build -p kelpied`): only that build takes this
script for the Kelpie app (approving a pairing, raising a phone to control) and answers the person's verification itself
(`KELPIE_TEST_USER_PRESENCE=approve`, checked through `daemon.info`). The clone folder is a git checkout of the sample's head branch with
`origin` on github.com. `gh` must be signed in (in CI: `GH_TOKEN`, which the daemon passes on to the `gh` it runs).

The sample pull request is really merged, once: a merged one cannot be merged again, so the person makes a new sample first. Everything the
script starts is its own: a daemon with its own endpoint and data folder, phone access on 127.0.0.1, a stand-in for the Tailscale program
(never the real one). Needs Python's `websockets` and `cryptography`. No app, no browser. Windows (the daemon's keys live in the
credential store under the run's own endpoint name, and are deleted when the script ends).

What it does, in order:
1. Starts the daemon, turns phone access on, pairs a read-only phone, gives the daemon a launch catalogue (`mobile.set_launch`, plain user
   token) with one project: the clone.
2. Pairs a second phone through the Tailscale stand-in (a secure origin), sets up its app lock with a software passkey, raises it to
   control (as the app does), reconnects and unlocks it with that passkey.
3. `pr_get`: the reply names the repository, the number, the head commit, and says it can be merged.
4. Refusals, each of which must merge nothing (GitHub is asked after each): `pr_merge` with no challenge, with a challenge but an assertion
   over another pull request's number, with a challenge already spent; the read-only phone asking for a challenge and for a merge.
5. The real one: `pr_challenge`, whose line must be the one `pr_get` led to; the passkey signs it as the phone does; `pr_merge` answers
   `merged`; GitHub says MERGED; the daemon's phone audit holds one `pr_merge` line with the number and no title.
"""
import argparse
import asyncio
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phone_support as ps  # noqa: E402

results = []  # (name, ok, detail)


def check(name, ok, detail=""):
    results.append((name, bool(ok), str(detail)))
    shown = str(detail).encode("ascii", "replace").decode()
    print(("ok   " if ok else "FAIL ") + name + (f"  ({shown})" if shown and not ok else ""), flush=True)
    return bool(ok)


class Stop(Exception):
    """What follows cannot run: the check that said why has already failed."""


def need(name, ok, detail=""):
    if not check(name, ok, detail):
        raise Stop(name)


def gh_json(repo, number, fields):
    """`gh pr view` of the sample, from this script, as the daemon would read it: the sign-in is `GH_TOKEN` in the environment (or gh's own)."""
    done = subprocess.run(["gh", "pr", "view", str(number), "-R", f"github.com/{repo}", "--json", fields], capture_output=True, text=True, timeout=90, check=False)
    if done.returncode != 0:
        raise RuntimeError("gh pr view failed: " + (done.stderr or done.stdout).strip()[:300])
    return json.loads(done.stdout)


def git_out(folder, *args):
    done = subprocess.run(["git", "-C", folder, *args], capture_output=True, text=True, timeout=30, check=False)
    if done.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed: {done.stderr.strip()[:300]}")
    return done.stdout.strip()


def repo_of_origin(folder):
    url = git_out(folder, "remote", "get-url", "origin")
    found = re.match(r"^(?:https://(?:[^/@]+@)?github\.com/|git@github\.com:|ssh://git@github\.com/)([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?/?$", url)
    if not found:
        raise RuntimeError("the clone's origin is not a repository on github.com")
    return f"{found.group(1)}/{found.group(2)}"


def merge_challenge(request, command, expiry):
    """The 32 bytes a merge's passkey signs (`webauthn::recheck_challenge`): SHA-256 of the request id, a zero byte, SHA-256 of the line, and the expiry in
    milliseconds as decimal text. The phone builds the same (`recheckChallenge` in app/phone/src/lock.ts)."""
    h = hashlib.sha256()
    h.update(request.encode())
    h.update(b"\0")
    h.update(hashlib.sha256(command.encode()).digest())
    h.update(str(expiry).encode())
    return h.digest()


def assertion(passkey, nonce, command, expiry):
    """What goes in `pr_merge`'s `recheck`: the expiry the daemon gave, and the authenticator's assertion over the merge's own request id (`merge:<nonce>`)."""
    return {"expiry": expiry, **passkey.get(ps.b64url(merge_challenge(f"merge:{nonce}", command, expiry)))}


async def ask(phone, **msg):
    """A request answered later (git and gh run behind it); asked again, a few seconds on, while the daemon says wait."""
    reply = None
    for _ in range(5):
        reply = await phone.ask(timeout=120, **msg)
        if reply and reply.get("code") == "rate_limited":
            await asyncio.sleep(6)
            continue
        break
    return reply or {}


def code_of(reply):
    return reply.get("code") if reply.get("type") == "error" else None


async def scenario(d, args, repo, project, paths):
    base, port, ts_bin_state, ts_log = paths["base"], paths["port"], paths["ts_state"], paths["ts_log"]
    number, method = args.number, args.method
    head_local = git_out(args.clone, "rev-parse", "HEAD")
    before = gh_json(repo, number, "state,title,headRefOid")
    need("the sample pull request is open, at the clone's head commit", before["state"] == "OPEN" and before["headRefOid"] == head_local, f"{before['state']} {before['headRefOid']} vs {head_local}")
    title = before["title"]
    d_info = d.call("daemon.info")
    need("the daemon answers the person's verification itself (a debug build)", d_info.get("test_user_presence") == "approve", d_info.get("test_user_presence"))

    # ---------- 1. phone access, a read-only phone, the launch catalogue ----------
    st = d.call("mobile.enable", {"ip": "127.0.0.1", "port": port})
    need("phone access serves on the chosen address", st.get("running") and st.get("url") == base, st.get("url"))
    reader_device, reader_id = ps.pair(d, base, "Reader", False)
    plain = ps.kc.Conn()
    try:
        plain.call("mobile.set_launch", {"projects": [{"id": project, "name": "Sample", "path": os.path.abspath(args.clone)}], "agents": []})
    finally:
        plain.close()
    check("the launch catalogue is accepted from the user token, with the clone as the one project", True)

    # ---------- 2. a phone that may take control: secure origin, passkey, raised by the app, unlocked ----------
    ps.fake_tailscale_says(ts_bin_state, status=ps.FAKE_TAILSCALE_READY)
    told = d.call("mobile.set_tailscale", {"on": True})
    origin = told["origin"]
    calls = [c for c in ps.fake_tailscale_calls(ts_log) if c.startswith("serve --bg")]
    need("the Tailscale stand-in published a loopback listener", origin == f"{ps.FAKE_TAILNET_NAME}:8443" and bool(calls), (origin, calls))
    ts_port = int(calls[0].rsplit(":", 1)[1])
    made = d.call("mobile.pair_start")
    through = dict(host="127.0.0.1", port=ts_port, origin=f"https://{origin}", additional_headers={"X-Forwarded-For": "100.101.102.103"})
    asking = await ps.PairAttempt(f"http://{origin}/", made["url"], "Phone", "write", **through).start()
    need("the phone gets through the handshake on the secure origin", asking.session is not None, (asking.closed, asking.silent))
    request = ps.pending_request(d, "Phone")
    # The script is the app here: only a connection that authenticated as `app` (the debug daemon trusts this Python through KELPIE_TRUSTED_APP) may approve.
    d.call("mobile.approve", {"id": request["id"], "allow": True, "code": asking.code(), "permission": "write"})
    paired = await asking.outcome(30)
    need("the phone is paired", (paired or {}).get("type") == "paired", paired)
    phone_id = paired["device"]["id"]
    listed = next(x for x in d.call("mobile.status")["devices"] if x["id"] == phone_id)
    need("…on a secure origin, with the record allowed to type", listed.get("secure_origin") is True and listed.get("permission") == "write", listed)
    me = ps.Device(asking.priv, asking.pub, asking.dpk, phone_id)
    held = dict(host="127.0.0.1", port=ts_port, additional_headers={"X-Forwarded-For": "100.101.102.103"})
    page = f"https://{origin}"

    def connect():
        return ps.Phone(f"http://{origin}/", me, origin=page, **held)

    phone = connect()
    hello = await phone.open()
    need("it starts locked, with a passkey to set up", hello.get("locked") is True and hello["lock"]["state"] == "enrol", hello.get("lock"))
    passkey = ps.SoftPasskey(page)
    mark = phone.mark()
    enrolled = await phone.ask(type="lock_enrol", **passkey.create(hello["lock"]["challenge"]))
    need("a software passkey is set up with a real ceremony's fields", (enrolled or {}).get("result") == "ok", enrolled)
    await phone.wait(lambda m: m["type"] == "hello" and m.get("locked") is False, 10, mark)
    d.call("mobile.set_permission", {"id": phone_id, "permission": "control"})
    listed = next(x for x in d.call("mobile.status")["devices"] if x["id"] == phone_id)
    need("the app raises the phone to control (past the verification the daemon answers itself)", listed.get("permission") == "control", listed.get("permission"))
    await phone.close()

    phone = connect()
    hello = await phone.open()
    if hello.get("locked"):
        mark = phone.mark()
        lock = hello["lock"]
        challenge = lock.get("challenge") or (await phone.ask(type="lock_challenge"))["lock"]["challenge"]
        opened = await phone.ask(type="lock_unlock", **passkey.get(challenge))
        need("the passkey unlocks the reconnected phone", (opened or {}).get("result") == "ok", opened)
        hello = await phone.wait(lambda m: m["type"] == "hello" and m.get("locked") is False, 10, mark) or {}
    need("the daemon says this connection may take control", (hello.get("device") or {}).get("control") == "ok", hello.get("device"))

    # The read-only phone, on the plain address.
    reader = ps.Phone(base, reader_device)
    need("the read-only phone connects", await reader.open() is not None)

    # ---------- 3. pr_get ----------
    got = {}
    for attempt in range(6):
        got = await ask(phone, type="pr_get", project=project)
        line = ((got.get("pr") or {}).get("line")) or {}
        if line.get("can"):
            break
        await asyncio.sleep(6)  # GitHub works out the merge state lazily
    pr = got.get("pr") or {}
    line = pr.get("line") or {}
    need("pr_get names the repository, the number and a head commit", got.get("type") == "ack" and pr.get("repo") == repo and pr.get("number") == number and bool(re.fullmatch(r"[0-9a-f]{40}", str(pr.get("head")))), got)
    need("…the head is the one GitHub and the clone have", pr["head"] == head_local, (pr["head"], head_local))
    need("…and its line says it can be merged", line.get("can") is True, line)
    check("…and nothing in the reply names the clone's folder", os.path.abspath(args.clone) not in json.dumps(got) and args.clone not in json.dumps(got))
    head = pr["head"]
    command = f"merge github.com {repo} #{number} {head} {method}"

    async def merged_nothing(what):
        state = gh_json(repo, number, "state")["state"]
        return check(f"{what}: nothing was merged", state == "OPEN", state)

    # ---------- 4. refusals, each merging nothing ----------
    def merge_message(nonce, recheck, cid, **over):
        msg = {"type": "pr_merge", "project": project, "repo": repo, "number": number, "head": head, "method": method, "nonce": nonce, "cid": cid, **over}
        if recheck is not None:
            msg["recheck"] = recheck
        return msg

    r = await ask(phone, **merge_message("0" * 32, None, "no-challenge"))
    check("pr_merge with no challenge is refused", code_of(r) == "challenge", r)
    await merged_nothing("…")
    bare = merge_message("0" * 32, None, "no-nonce")
    del bare["nonce"]
    r = await ask(phone, **bare)
    check("pr_merge with no nonce is refused", code_of(r) == "bad_request", r)

    spent = await ask(phone, type="pr_challenge", project=project, method=method)
    need("a challenge is given", spent.get("result") == "ok" and spent.get("command") == command, spent)
    other = f"merge github.com {repo} #{number + 1} {head} {method}"
    r = await ask(phone, **merge_message(spent["nonce"], assertion(passkey, spent["nonce"], other, spent["expiry"]), "other-number"))
    check("a challenge with an assertion over another pull request's number is refused", code_of(r) == "lock_refused", r)
    await merged_nothing("…")
    r = await ask(phone, **merge_message(spent["nonce"], assertion(passkey, spent["nonce"], command, spent["expiry"]), "reused"))
    check("the same challenge, used once already, cannot be used again (even with a right assertion)", code_of(r) == "challenge", r)
    await merged_nothing("…")

    r = await ask(reader, type="pr_challenge", project=project, method=method)
    check("a read-only phone asking for a challenge is refused", code_of(r) == "no_control", r)
    r = await ask(reader, **merge_message("0" * 32, None, "reader-merge"))
    check("…and asking for a merge", code_of(r) == "no_control", r)
    await merged_nothing("the read-only phone")

    # ---------- 5. the real merge ----------
    ch = await ask(phone, type="pr_challenge", project=project, method=method)
    need("pr_challenge gives a challenge", ch.get("result") == "ok" and bool(ch.get("nonce")), ch)
    check("its pull request, head and method are what pr_get showed", (ch.get("repo"), ch.get("number"), ch.get("head"), ch.get("method")) == (pr["repo"], pr["number"], pr["head"], method), ch)
    need("…and the line to sign is the bound one", ch.get("command") == command, ch.get("command"))
    proof = assertion(passkey, ch["nonce"], ch["command"], ch["expiry"])
    done = await ask(phone, **merge_message(ch["nonce"], proof, "merge-1"))
    need("pr_merge answers merged", done.get("type") == "ack" and done.get("result") == "merged" and done.get("number") == number, done)

    state = ""
    for _ in range(10):
        state = gh_json(repo, number, "state")["state"]
        if state == "MERGED":
            break
        await asyncio.sleep(3)
    check("GitHub says the pull request is MERGED", state == "MERGED", state)

    log = d.call("mobile.audit", {"limit": 50, "action": "pr_merge"})
    lines = [e["summary"] for e in log["entries"]]
    expected = f"{repo} #{number} head {head} ({method}) by Phone: merged"
    check("the phone audit holds the merge, with the number and the head", expected in lines, lines)
    check("…and the line is exactly what the daemon writes: no title text beyond it", all(title not in line for line in lines), title)
    await reader.close()
    await phone.close()
    return {"repo": repo, "number": number, "head": head, "state": state, "audit": lines}


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("kelpied", help="a debug kelpied with the phone client embedded")
    ap.add_argument("clone", help="a git checkout of the sample pull request's head branch, origin on github.com")
    ap.add_argument("--number", type=int, default=106, help="the sample pull request's number")
    ap.add_argument("--method", default="squash", choices=["squash", "merge", "rebase"])
    ap.add_argument("--out", help="write the JSON result here; the daemon's log goes next to it")
    args = ap.parse_args()
    args.kelpied = os.path.abspath(args.kelpied)
    args.clone = os.path.abspath(args.clone)
    if not os.path.isfile(args.kelpied):
        raise SystemExit(f"no such daemon: {args.kelpied}")
    if not os.path.isdir(os.path.join(args.clone, ".git")):
        raise SystemExit(f"not a git checkout: {args.clone}")

    # Everything below is this process's own: its endpoint, its data folder, its daemon, its stand-in for Tailscale.
    data_dir = ps.isolate("phone-merge")
    work = tempfile.mkdtemp(prefix="kelpie-phone-merge-")
    port = 48000 + os.getpid() % 1000
    paths = {"base": f"http://127.0.0.1:{port}/", "port": port}
    paths["ts_bin"], paths["ts_state"], paths["ts_log"] = ps.write_fake_tailscale(work)
    summary = {}
    d = None
    try:
        if not os.environ.get("GH_TOKEN"):
            print("note: GH_TOKEN is not set; gh's own sign-in is used (the daemon runs gh with this same environment)", flush=True)
        repo = repo_of_origin(args.clone)
        d = ps.Daemon(args.kelpied, env={"KELPIE_LOAD_FORCE": "L0:calm", "KELPIE_E2E": "1", "KELPIE_TAILSCALE_BIN": paths["ts_bin"]}).start()
        summary = asyncio.run(scenario(d, args, repo, "sample-project", paths)) or {}
    except Stop as e:
        print(f"stopped: {e}", flush=True)
    except Exception:  # noqa: BLE001
        import traceback
        traceback.print_exc()
        check("scenario ran to completion", False, "see the traceback above")
    finally:
        if d is not None:
            d.stop()
        failed = [r for r in results if not r[1]]
        print(f"{len(results) - len(failed)} ok, {len(failed)} failed", flush=True)
        log_file = os.path.join(data_dir, "logs", "kelpied.log")
        if args.out:
            out = os.path.abspath(args.out)
            os.makedirs(os.path.dirname(out), exist_ok=True)
            with open(out, "w", encoding="utf-8") as f:
                json.dump({"ok": not failed and bool(results), "checks": [{"name": n, "ok": ok, "detail": detail[:500]} for n, ok, detail in results], **summary}, f, indent=2)
            if os.path.isfile(log_file):
                shutil.copyfile(log_file, os.path.splitext(out)[0] + ".daemon.log")
            else:
                print(f"no daemon log at {log_file}", flush=True)
        elif failed and os.path.isfile(log_file):
            with open(log_file, encoding="utf-8", errors="replace") as f:
                print("daemon log (tail):\n" + "".join(f.readlines()[-40:]), flush=True)
        shutil.rmtree(work, ignore_errors=True)
        time.sleep(0.2)
        shutil.rmtree(data_dir, ignore_errors=True)
    sys.exit(1 if failed or not results else 0)


if __name__ == "__main__":
    main()
