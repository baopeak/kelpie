"""GUI e2e: a Claude session that hits its usage limit moves to another account by itself and continues the same conversation.

    python -X utf8 scripts/e2e/account_auto_switch.py <screenshot-dir> <scratch-dir> [app.exe]

Windows. Needs a debug app and daemon, or a release build with `kelpied.exe` beside it, `tauri-driver` on PATH and
`msedgedriver.exe` matching the installed WebView2 (on PATH, or in MSEDGEDRIVER). Its own daemon, data folder and tauri-driver. No
real agent, sign-in or model call: `claude` is a stand-in that writes down how it was started, the accounts hold made-up
credentials, their quota comes from the files Claude Code's status line would leave, and HTTPS goes to a closed port.

1. Settings: the switch is off until its question is answered with OK; order, exclusion and "move up" work by clicking.
2. A terminal on screen: other account, same conversation, `continue` once, a notice with "Switch back" that works.
3. A terminal in a background tab, and one with "Continue after a usage limit" off (it switches and says nothing).
4. A chat on screen and a chat in a background tab.
5. Every account used up: one notice, no switch, then a switch when the first account comes back.
6. The setting off: nothing moves. The usage popover lists every account in tidy rows.
"""
import importlib.util
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import uuid

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from smoke_support import Run, daemon, default_app  # noqa: E402

if len(sys.argv) < 3:
    raise SystemExit(__doc__)
shots, scratch = sys.argv[1], os.path.abspath(sys.argv[2])
APP = os.path.abspath(sys.argv[3]) if len(sys.argv) > 3 else default_app()
KELPIED = os.path.join(os.path.dirname(APP), "kelpied.exe")
os.makedirs(scratch, exist_ok=True)
WORK = os.path.realpath(tempfile.mkdtemp(prefix="auto-switch-", dir=scratch))
DATA = os.path.join(WORK, "data")


def folder(name):
    p = os.path.join(WORK, name)
    os.makedirs(p, exist_ok=True)
    return p


PROJ, OTHER, BIN, STARTS, HOME = (folder(n) for n in ("proj", "other", "bin", "starts", "claude-home"))
for k in list(os.environ):
    if k.startswith(("KELPIE_", "CLAUDE", "ANTHROPIC_")):
        os.environ.pop(k)
ENDPOINT = f"kelpie-autoswitch-{os.getpid()}"
os.environ.update({
    "KELPIE_ENDPOINT": ENDPOINT, "KELPIE_DATA_DIR": DATA, "KELPIE_E2E": "1", "KELPIE_DAEMON_PATH": KELPIED,
    "KELPIE_ACCOUNTS_LIVE_DIR": folder("live"), "KELPIE_AGENT_CONFIG_HOME": folder("agent-config"), "CLAUDE_CONFIG_DIR": HOME,
    "CODEX_HOME": folder("codex-home"), "HTTPS_PROXY": "http://127.0.0.1:9", "https_proxy": "http://127.0.0.1:9",
    "PATH": BIN + os.pathsep + os.environ.get("PATH", ""),
})
NATIVE = os.environ.get("MSEDGEDRIVER") or shutil.which("msedgedriver")
if not NATIVE or not shutil.which("tauri-driver"):
    raise SystemExit("needs tauri-driver and msedgedriver (PATH or MSEDGEDRIVER)")
if not os.path.exists(KELPIED):
    raise SystemExit(f"no daemon next to the app: {KELPIED}")

spec = importlib.util.spec_from_file_location("kelpie_call", os.path.join(HERE, "..", "kelpie-call.py"))
kc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(kc)

# The stand-in: writes down its arguments and account; as a chat it hits the limit on the accounts named in LIMITED, else answers.
LIMITED = os.path.join(WORK, "limited.json")
FAKE = os.path.join(WORK, "fake_claude.py")
with open(FAKE, "w", encoding="utf-8") as f:
    f.write(f"""import json, os, sys, time
home = os.environ.get('CLAUDE_CONFIG_DIR', '')
said = os.path.join({STARTS!r}, str(time.time_ns()) + '.json')
def note(**kw):
    with open(said + '.tmp', 'w') as f: json.dump({{'args': sys.argv[1:], 'home': home, **kw}}, f)
    for _ in range(100):  # Windows refuses while the scenario reads the file.
        try: return os.replace(said + '.tmp', said)
        except PermissionError: time.sleep(0.02)
note(said=[])
if 'stream-json' not in sys.argv:
    print('READY', flush=True)
    while True: time.sleep(1)
def out(o): sys.stdout.write(json.dumps(o) + '\\n'); sys.stdout.flush()
sid = next((sys.argv[i + 1] for i, a in enumerate(sys.argv) if a in ('--resume', '--session-id')), os.environ.get('FAKE_SID', 'none'))
got = []
for line in sys.stdin:
    try: m = json.loads(line)
    except ValueError: continue
    if m.get('type') == 'control_request':
        out({{'type': 'control_response', 'response': {{'subtype': 'success', 'request_id': m.get('request_id'), 'response': {{}}}}}}); continue
    if m.get('type') != 'user': continue
    c = m.get('message', {{}}).get('content')
    text = c if isinstance(c, str) else ' '.join(b.get('text', '') for b in c or [] if isinstance(b, dict))
    got.append(text.strip()); note(said=got)
    out({{'type': 'system', 'subtype': 'init', 'session_id': sid, 'model': 'claude-test', 'tools': []}})
    if os.path.normcase(home) in json.load(open({LIMITED!r})):
        reset = int(time.time()) + 7200
        words = "You've hit your 5-hour limit"
        out({{'type': 'rate_limit_event', 'rate_limit_info': {{'status': 'rejected', 'resetsAt': reset, 'rateLimitType': 'five_hour'}}, 'session_id': sid}})
        out({{'type': 'assistant', 'error': 'rate_limit', 'session_id': sid, 'message': {{'id': 'm1', 'model': '<synthetic>', 'role': 'assistant', 'content': [{{'type': 'text', 'text': words}}]}}}})
        out({{'type': 'result', 'subtype': 'success', 'is_error': True, 'result': words, 'session_id': sid}})
    else:
        out({{'type': 'assistant', 'session_id': sid, 'message': {{'id': 'm2', 'model': 'claude-test', 'role': 'assistant', 'content': [{{'type': 'text', 'text': 'Carried on.'}}]}}}})
        out({{'type': 'result', 'subtype': 'success', 'is_error': False, 'result': 'Carried on.', 'session_id': sid}})
""")
with open(os.path.join(BIN, "claude.cmd"), "w", encoding="utf-8") as f:
    f.write(f'@echo off\r\n"{sys.executable}" "{FAKE}" %*\r\n')


def until(fn, timeout, step=0.25):
    end = time.time() + timeout
    while time.time() < end:
        v = fn()
        if v:
            return v
        time.sleep(step)
    return None


def stays(fn, seconds):
    return until(lambda: not fn(), seconds) is None


def same(a, b):
    return os.path.normcase(os.path.normpath(a or "")) == os.path.normcase(os.path.normpath(b or ""))


def sign_in(home, email):
    with open(os.path.join(home, ".credentials.json"), "w", encoding="utf-8") as f:
        json.dump({"claudeAiOauth": {"accessToken": "test-not-a-token", "subscriptionType": "max"}}, f)
    path = os.path.join(home, ".claude.json")
    doc = json.load(open(path, encoding="utf-8")) if os.path.exists(path) else {}
    with open(path, "w", encoding="utf-8") as f:
        json.dump({**doc, "oauthAccount": {"emailAddress": email}}, f)


def quota(home, used, reset):
    """What Claude Code's status line leaves for this account (kelpie_proto::claude_limits)."""
    h = 0xCBF29CE484222325
    for b in home.replace("\\", "/").rstrip("/").lower().encode():
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    os.makedirs(os.path.join(DATA, "claude-limits"), exist_ok=True)
    with open(os.path.join(DATA, "claude-limits", f"{h:016x}.json"), "w") as f:
        json.dump({"limits": {"five_hour": {"used_percentage": used, "resets_at": int(reset)}, "seven_day": {"used_percentage": 20, "resets_at": int(time.time()) + 5 * 86400}}, "at": int(time.time() * 1000)}, f)


def save_conversation(home, conv):
    d = os.path.join(home, "projects", "".join(c if c.isalnum() else "-" for c in PROJ))
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, conv + ".jsonl"), "w", encoding="utf-8") as f:
        f.write(json.dumps({"type": "user", "sessionId": conv, "cwd": PROJ, "timestamp": "2026-10-21T01:00:00.000Z", "message": {"role": "user", "content": "do the work"}}, separators=(",", ":")) + "\n")


def has_conversation(home, conv):
    return any(conv + ".jsonl" in files for _, _, files in os.walk(os.path.join(home, "projects")))


def starts(conv):
    """How the stand-in was started for this conversation, oldest first."""
    docs = [json.load(open(os.path.join(STARTS, n), encoding="utf-8")) for n in sorted(os.listdir(STARTS)) if n.endswith(".json")]
    return [x for x in docs if conv in x["args"]]


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


drv, native = free_port(), free_port()
os.environ["KELPIE_E2E_DRIVER"] = f"http://127.0.0.1:{drv}"
driver = subprocess.Popen(["tauri-driver", "--port", str(drv), "--native-port", str(native), "--native-driver", NATIVE], env=os.environ.copy(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(2)
S, A = "window.__kelpie.store", "window.__kelpie.accounts"
conn = None


def rpc(method, params=None):
    global conn
    conn = conn or kc.Conn()
    return conn.call(method, params or {})


def info(sid):
    return next((s for s in rpc("session.list") if s["id"] == sid), None)


run = Run(shots, APP)
d = run.d


def wait_js(expr, *args):
    return d.js_async(f"const done = arguments[arguments.length-1]; Promise.resolve().then(() => {expr}).then(v => done(v === undefined ? null : v), e => done({{err: String(e)}}));", *args)


def toast():
    return d.js("return document.querySelector('.toast')?.innerText ?? ''")


def notes():
    return d.js(f"return {S}.state.inbox?.map(i => i.title) ?? []") or []


def refresh():
    wait_js(f"{A}.refreshAccountQuotas('claude', true)")


try:
    run.boot()
    d.set_window_size(1400, 900)
    d.js(f"const s = {S}; for (const p of [...s.state.projects]) s.removeProject(p.id); s.setSettings({{ shortcutHints: false }}); window.__asks = []; window.__answer = false; window.confirm = (m) => {{ window.__asks.push(m); return Promise.resolve(window.__answer); }};")
    pid = d.js(f"return {S}.addProject(arguments[0])", PROJ)
    other = d.js(f"return {S}.addProject(arguments[0])", OTHER)
    d.js(f"{S}.switchProject(arguments[0])", pid)
    work = wait_js(f"{A}.addAccount('claude', 'Work')")
    spare = wait_js(f"{A}.addAccount('claude', 'Spare')")
    third = wait_js(f"{A}.addAccount('claude', 'Third')")
    for home, mail in ((HOME, "default@example.test"), (work["dir"], "work@example.test"), (spare["dir"], "spare@example.test"), (third["dir"], "third@example.test")):
        sign_in(home, mail)
    later = time.time() + 7200
    quota(HOME, 5, later), quota(work["dir"], 100, later), quota(spare["dir"], 30, later), quota(third["dir"], 60, later)
    with open(LIMITED, "w") as f:
        json.dump([os.path.normcase(work["dir"])], f)
    refresh()

    # ---------- 1: settings ----------
    d.js(f"{S}.openSettings('accounts')")
    d.wait("return document.querySelectorAll('.accounts-agent[data-agent=claude] .account-row').length === 4", 15)
    TOGGLE = "[...document.querySelectorAll('.accounts-global-toggles .accounts-autopick')].find(l => l.innerText.includes('Auto-switch on usage limit')).querySelector('.switch')"
    on = lambda: bool(d.js(f"return {S}.state.settings.autoSwitchOnLimit"))  # noqa: E731
    run.check("automatic switching is off by default", not on() and not d.js("return !!document.querySelector('.accounts-global-toggles select')"))
    d.js(TOGGLE + ".click()")
    until(lambda: d.js("return window.__asks.length"), 5)
    asked = d.js("return window.__asks")
    time.sleep(0.5)
    run.check("turning it on asks first, naming the terms; Cancel leaves it off", len(asked) == 1 and "terms" in asked[0] and not on(), str(asked))
    run.check("…and the toggle shows off", d.js(f"const t = {TOGGLE}; return t.getAttribute('aria-checked') !== 'true' && !t.classList.contains('on')"))
    d.js("window.__answer = true; " + TOGGLE + ".click()")
    run.check("OK turns it on", bool(until(on, 5)))
    run.check("every account has its own Auto-switch toggle", d.js("return document.querySelectorAll('.accounts-agent[data-agent=claude] .account-row .accounts-autopick').length") == 4)
    d.js("const s = document.querySelector('.accounts-global-toggles select'); s.value = 'list'; s.dispatchEvent(new Event('change', {bubbles: true}))")
    run.check("the order can follow the list", d.js(f"return {S}.state.settings.autoSwitchOrder") == "list")
    d.js("document.querySelector(`[data-account='${arguments[0]}'] [title='Move up in the switching order']`).click()", third["id"])
    names = d.js("return [...document.querySelectorAll('.accounts-agent[data-agent=claude] .account-row input.text-input')].map(i => i.value)")
    run.check("Move up reorders the list", names == ["Work", "Third", "Spare"], str(names))
    run.check("the first account has no Move up", not d.js("return !!document.querySelector(`[data-account='${arguments[0]}'] [title='Move up in the switching order']`)", work["id"]))
    d.js("document.querySelector(`.accounts-agent[data-agent=claude] [data-account='default'] .accounts-autopick .switch`).click()")
    run.check("Default is left out by its toggle", d.js(f"return {S}.state.settings.autoSwitchSkip") == ["claude"])
    over = d.js("const b = document.querySelector('.accounts').getBoundingClientRect(); return [...document.querySelectorAll('.accounts *')].filter(e => e.getBoundingClientRect().right > b.right + 1).length")
    run.check("nothing sticks out of the accounts list", over == 0, str(over))
    run.shot("01-settings")
    d.js(f"{S}.setOverlay(null)")

    # ---------- 2: terminals ----------
    def terminal(name, project=pid):
        s = wait_js(f"{S}.newSession(arguments[0], 'claude', {{ name: arguments[1], account: arguments[2] }})", project, name, work["id"])
        conv = s["agent_session_id"]
        until(lambda: starts(conv), 20)
        save_conversation(work["dir"], conv)
        return s["id"], conv

    def stop_on_limit(sid, conv):
        for event, extra in (("UserPromptSubmit", {}), ("StopFailure", {"error": "rate_limit", "last_assistant_message": "You've hit your 5-hour limit"})):
            rpc("hook.report", {"session_id": sid, "agent": "claude", "payload": {"hook_event_name": event, "session_id": conv, **extra}})
            time.sleep(0.5)

    def switched(conv, home, said=1):
        """Started once more, on `home`, resuming the conversation, with `continue` `said` times."""
        got = until(lambda: len(starts(conv)) >= 2 and starts(conv), 30) or []
        time.sleep(2)
        got = starts(conv)
        last = got[-1] if got else {"args": [], "home": ""}
        ok = len(got) == 2 and same(last["home"], home) and "--resume" in last["args"] and last["args"].count("continue") == said
        return ok, f"{len(got)} starts, {last['home'][-14:]}, {last['args'][-3:]}"

    sid, conv = terminal("on-screen")
    stop_on_limit(sid, conv)
    ok, why = switched(conv, third["dir"])
    run.check("terminal: moved to the next account in the list, same conversation, `continue` once", ok, why)
    text = toast()
    run.check("the notice names both accounts and offers the way back", "Work" in text and "Third" in text and "Switch back" in text, text)
    run.shot("02-terminal-switched")
    run.check("the conversation is on the new account", has_conversation(third["dir"], conv))
    run.check("the session runs, without a banner or a left-over timer", bool(until(lambda: info(sid)["alive"] and not info(sid).get("limited") and not d.js("return !!document.querySelector('[data-limit-banner]')"), 10)) and not rpc("session.scheduled")["timers"])
    run.check("no inbox note says `continue` was not sent", not [n for n in notes() if "not sent" in n], str(notes()))
    clicked = d.js("const b = document.querySelector('.toast button'); if (b) b.click(); return !!b")
    back = until(lambda: len(starts(conv)) == 3 and starts(conv)[-1], 30)
    run.check("Switch back returns to the first account and says nothing", clicked and bool(back) and same(back["home"], work["dir"]) and "continue" not in back["args"], str(back and back["args"][-3:]))
    rpc("session.kill", {"handle": info(sid)["handle"]})

    # ---------- 3: background, and without continuing ----------
    sid, conv = terminal("in-background")
    d.js(f"{S}.switchProject(arguments[0])", other)
    time.sleep(1)
    stop_on_limit(sid, conv)
    ok, why = switched(conv, third["dir"])
    run.check("terminal in a background project: switched and continued", ok, why)
    d.js(f"{S}.switchProject(arguments[0]); {S}.setSettings({{ autoContinue: false, autoSwitchOrder: 'most' }})", pid)
    until(lambda: daemon(d, "daemon.policy").get("auto_continue") is False, 10)
    sid, conv = terminal("no-continue")
    stop_on_limit(sid, conv)
    ok, why = switched(conv, spare["dir"], said=0)
    run.check("continuing off, most quota left: switched to Spare and nothing was said", ok, why)
    d.js(f"{S}.setSettings({{ autoContinue: true }})")
    until(lambda: daemon(d, "daemon.policy").get("auto_continue") is True, 10)

    # ---------- 4: chats ----------
    def chat(name, background):
        conv = str(uuid.uuid4())
        save_conversation(work["dir"], conv)
        s = wait_js("window.__kelpie.chat.newChat(arguments[0], 'claude', 'tab', { name: arguments[1], account: arguments[2], resume: arguments[3] })", pid, name, work["id"], conv)
        sid = s["id"]
        C = f"window.__kelpie.chat.getController({S}.sessions[arguments[0]])"
        until(lambda: d.js(f"return {C}.state.ready", sid), 30)
        d.js(f"{C}.send('do the work')", sid)
        if background:
            d.js(f"{S}.switchProject(arguments[0])", other)
        got = until(lambda: (x := starts(conv)) and len(x) >= 2 and x[-1]["said"] and x, 40) or starts(conv)
        time.sleep(2)
        got = starts(conv)
        last = got[-1]
        run.check(f"{name}: moved to Spare, same conversation, `continue` once", len(got) == 2 and same(last["home"], spare["dir"]) and last["said"] == ["continue"], f"{len(got)} starts, {last['home'][-14:]}, said {last['said']}")
        if background:
            d.js(f"{S}.switchProject(arguments[0])", pid)
        shown = until(lambda: d.js("return [...document.querySelectorAll('.pane')].some(p => p.innerText.includes('Carried on.'))"), 15)
        run.check(f"{name}: the answer is on screen", bool(shown))
        alive = [s for s in rpc("session.list") if s.get("agent_session_id") == conv and s["alive"]]
        run.check(f"{name}: one live session has the conversation, not limited", len(alive) == 1 and not alive[0].get("limited"), str([(s["id"][:6], s.get("limited")) for s in alive]))

    chat("chat-on-screen", False)
    run.shot("03-chat-switched")
    chat("chat-in-background", True)

    # ---------- 5: every account used up ----------
    soon = int(time.time()) + 25
    quota(HOME, 100, later), quota(work["dir"], 100, later), quota(spare["dir"], 100, soon), quota(third["dir"], 100, later)
    refresh()
    sid, conv = terminal("all-used-up")
    stop_on_limit(sid, conv)
    said = until(lambda: "Every" in toast() and toast(), 10) or toast()
    run.check("with every account used up Kelpie says when it looks again", "Every Claude Code account" in said, said)
    run.shot("04-all-used-up")
    run.check("…and does not switch before that", stays(lambda: len(starts(conv)) == 1, max(1, soon - time.time())))
    got = until(lambda: len(starts(conv)) >= 2, 60)
    ok, why = switched(conv, spare["dir"])
    run.check("when the first account comes back the session moves there and continues", bool(got) and ok and time.time() > soon, why)

    # ---------- 6: off, and the popover ----------
    quota(work["dir"], 100, later), quota(spare["dir"], 30, later)
    refresh()
    d.js(f"{S}.setSettings({{ autoSwitchOnLimit: false }})")
    sid, conv = terminal("switch-off")
    stop_on_limit(sid, conv)
    run.check("with the setting off nothing moves", stays(lambda: len(starts(conv)) == 1, 6) and bool(info(sid).get("limited")))
    d.js("[...document.querySelectorAll('[data-limit-banner] .btn.primary')].find(b => b.innerText.startsWith('Switch to'))?.click()")
    ok, why = switched(conv, spare["dir"])
    run.check("the banner's own button switches and continues", ok, why)
    # The meter read the sign-ins at the start, before there were any: its own Refresh finds them.
    d.js("document.querySelector('.quota-chip').click()")
    time.sleep(0.5)
    d.js("[...document.querySelectorAll('.quota-pop button')].find(b => b.innerText.includes('Refresh')).click()")
    until(lambda: d.js("return !!document.querySelector('.quota-chips .quota-chip:not(.quota-empty)')"), 15)
    d.js("document.body.dispatchEvent(new PointerEvent('pointerdown', {bubbles: true})); window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true}))")
    until(lambda: not d.js("return !!document.querySelector('.quota-pop')"), 3)
    chip = d.js("const c = document.querySelector('.quota-chips .quota-chip:not(.quota-empty)'); if (c && !document.querySelector('.quota-pop')) c.click(); return !!c")
    rows = until(lambda: d.js("""const pop = document.querySelector('.quota-pop'); if (!pop) return null; const p = pop.getBoundingClientRect();
      const r = [...pop.querySelectorAll('.quota-account-row')].map(e => { const b = e.getBoundingClientRect();
        const lines = [...e.querySelectorAll('.quota-line')].map(l => [...l.children].map(c => { const x = c.getBoundingClientRect(); return [(x.top + x.bottom) / 2, x.left, x.right, x.bottom]; }));
        return { height: b.height, tidy: lines.every(l => Math.max(...l.map(c => c[0])) - Math.min(...l.map(c => c[0])) < 4 && l.every((c, i) => !i || c[1] >= l[i - 1][2] - 1) && l.every(c => c[2] <= p.right && c[3] <= b.bottom + 1)), lines: lines.length }; });
      return r.some(x => x.lines) ? r : null;"""), 15) or []
    run.shot("05-usage-popover")
    run.check("usage popover: each window of each account is one line inside its row", chip and len(rows) == 4 and all(r["tidy"] and r["height"] < 60 for r in rows), str(rows))
    # The same views in the light theme and in Vietnamese, whose labels are longer.
    d.js(f"{S}.setSettings({{ theme: 'light' }})")
    time.sleep(1)
    run.shot("06-usage-popover-light")
    d.js(f"{S}.setSettings({{ language: 'vi', autoSwitchOnLimit: true }}); {S}.openSettings('accounts')")
    d.wait("return document.querySelectorAll('.accounts-agent[data-agent=claude] .account-row').length === 4", 15)
    time.sleep(1)
    over = d.js("const b = document.querySelector('.accounts').getBoundingClientRect(); return [...document.querySelectorAll('.accounts *')].filter(e => e.getBoundingClientRect().right > b.right + 1).length")
    run.check("nothing sticks out in Vietnamese either", over == 0, str(over))
    run.shot("07-settings-light-vi")
except Exception:
    import traceback
    traceback.print_exc()
    run.shot("99-failed")
    run.check("scenario ran to completion", False)
finally:
    try:
        daemon(d, "daemon.shutdown", {"kill_sessions": True})
    except Exception:
        pass
    try:
        run.finish()
    finally:
        subprocess.run(["taskkill", "/PID", str(driver.pid), "/T", "/F"], capture_output=True)
        shutil.rmtree(WORK, ignore_errors=True)
