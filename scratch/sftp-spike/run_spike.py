"""Runs the SFTP engine spike matrix against the paramiko test fixture (throwaway, never merged).

    python -X utf8 scratch/sftp-spike/run_spike.py [--exe <sftp-spike.exe>] [--work <dir>]
                                                   [--big-mb 1024] [--rtt-mb 256] [--only versions,auth,...]

Everything lives in `--work` (default: %TEMP%\\kelpie-sftp-spike): a stand-in ~/.ssh with its own keys,
known_hosts and a config in the format Kelpie generates, the fixture's $HOME, the data files. The real
~/.ssh, ssh-agent, sshd service and firewall are never used or changed: every host sets IdentitiesOnly,
IdentityAgent none and its own UserKnownHostsFile, the fixture binds 127.0.0.1 only, and nothing runs as a
service. The test password is random, kept in a file in `--work` and never printed.

Sections (all by default):
  versions   ssh -V, sftp present, scp -3 offered
  auth       connect with a key, a saved password (askpass), ProxyJump, and an unknown host key (must fail fast)
  direct     1 GB upload and download, SHA-256 compared, A1 (64 and 16 requests), A2 (stream and parallel), sftp CLI
  rtt        the same at 1 ms and 50 ms round trip through net_fault_proxy.py (--rtt-mb)
  resume     upload and download in two parts with a seek, SHA-256 compared
  ext        server extensions, rename over an existing file with and without posix-rename
  names      Unicode, spaces, a leading dash, a long name: do they round-trip
  kill       kill / drop the ssh child mid-download (key host and ProxyJump host): time to error, orphans
  crash      the spike process itself is killed mid-transfer (a daemon crash): is ssh left running
Upload diagnosis (not in the default list; run with --only diag-inproc,diag-child,diag-stdin):
  diag-inproc  A1 (and A2) against a native SFTP sink over an in-memory duplex: no process, no pipe, no disk, no
               Python; also with a simulated 50 ms round trip
  diag-child   the same sink as a child process (`sftp-spike serve`): the daemon's process pipes, no ssh, no Python
  diag-stdin   pipe-only: ssh.exe carrying raw stdin to `cat > /dev/null` on the fixture, from tokio's pipe, a thread
               of our own, an overlapped named pipe and a file; the sftp CLI upload in the same run
  The decision rules are fixed beforehand in plans/reports/spike-261106-sftp-engine.md.
Writes `<work>/results.json` and prints a markdown summary with the gate verdict.
"""
import argparse
import hashlib
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
E2E = os.path.normpath(os.path.join(HERE, "..", "..", "scripts", "e2e"))
SSH_DIR_WIN = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32", "OpenSSH")
PORT, RTT1_PORT, RTT50_PORT = 47901, 47902, 47903

ap = argparse.ArgumentParser()
ap.add_argument("--exe", default=os.environ.get("SPIKE_EXE", r"D:\kelpie-files-target\release\sftp-spike.exe"))
ap.add_argument("--work", default=os.path.join(os.environ.get("TEMP", "/tmp"), "kelpie-sftp-spike"))
ap.add_argument("--big-mb", type=int, default=1024)
ap.add_argument("--rtt-mb", type=int, default=256)
ap.add_argument("--only", default="versions,auth,direct,rtt,resume,ext,names,kill,crash")
ap.add_argument("--keep", action="store_true", help="keep the data files")
args = ap.parse_args()
only = set(args.only.split(","))

tool = lambda name: os.path.join(SSH_DIR_WIN, name + ".exe") if os.name == "nt" and os.path.isfile(os.path.join(SSH_DIR_WIN, name + ".exe")) else name
fwd = lambda p: p.replace("\\", "/")


def posix(p):
    """C:\\x\\y -> /c/x/y, the fixture's (Git Bash style) remote paths."""
    m = re.match(r"^([A-Za-z]):[\\/](.*)$", p)
    return f"/{m.group(1).lower()}/{fwd(m.group(2))}" if m else fwd(p)


work = os.path.abspath(args.work)
ssh_dir, home, data, remote, local = (os.path.join(work, d) for d in ("ssh", "home", "data", "remote", "local"))
for d in (data, remote, local, os.path.join(home, ".ssh")):
    os.makedirs(d, exist_ok=True)
shutil.rmtree(ssh_dir, ignore_errors=True)
os.makedirs(ssh_dir)
if os.name == "nt":
    # Windows' OpenSSH refuses a config or keys that others may write (as scripts/e2e/ssh_hosts.py does).
    subprocess.run(["icacls", ssh_dir, "/inheritance:r", "/grant:r", f"{os.environ['USERNAME']}:(OI)(CI)F", "/grant:r", "SYSTEM:(OI)(CI)F", "/grant:r", "Administrators:(OI)(CI)F"], capture_output=True, check=True)

key, other, agent_key = (os.path.join(ssh_dir, n) for n in ("id_spike", "id_other", "id_agent"))
for k in (key, other, agent_key):
    subprocess.run([tool("ssh-keygen"), "-q", "-t", "ed25519", "-N", "", "-C", "kelpie-sftp-spike", "-f", k], check=True)
# The fixture also accepts keys in its $HOME's authorized_keys: the agent key logs in from there.
with open(os.path.join(home, ".ssh", "authorized_keys"), "w") as f:
    f.write(open(agent_key + ".pub").read())
AGENT_PIPE = r"\\.\pipe\openssh-ssh-agent"
AGENT_ENV = dict(os.environ, SSH_AUTH_SOCK=AGENT_PIPE)


def agent_running():
    """Only an agent service that is already running is used: the spike never starts or changes a service."""
    if os.name != "nt":
        return False
    out = subprocess.run(["sc.exe", "query", "ssh-agent"], capture_output=True, text=True).stdout
    return "RUNNING" in out


def agent_has_key():
    """Whether the spike's key is in the agent. Compares in memory; the agent's key list is never printed."""
    blob = open(agent_key + ".pub").read().split()[1]
    out = subprocess.run([tool("ssh-add"), "-L"], capture_output=True, text=True, env=AGENT_ENV).stdout
    return any(len(l.split()) > 1 and l.split()[1] == blob for l in out.splitlines())


def agent_remove():
    """Removes exactly the spike's key (by its public half), never any other."""
    subprocess.run([tool("ssh-add"), "-d", agent_key + ".pub"], capture_output=True, env=AGENT_ENV)
    return not agent_has_key()
pw_file = os.path.join(ssh_dir, "password")
with open(pw_file, "w") as f:
    f.write(secrets.token_urlsafe(18))
host_key = os.path.join(work, "host_key")
import paramiko  # noqa: E402  (the fixture needs it too)
if not os.path.exists(host_key):
    paramiko.RSAKey.generate(2048).write_private_key_file(host_key)
known = os.path.join(ssh_dir, "known_hosts")
with open(known, "w") as f:
    hk = paramiko.RSAKey(filename=host_key).get_base64()
    f.write(f"[127.0.0.1]:{PORT} ssh-rsa {hk}\nspike-proxied ssh-rsa {hk}\n")
empty_known = os.path.join(ssh_dir, "known_hosts_empty")
open(empty_known, "w").close()
user_config = os.path.join(ssh_dir, "user_config")
open(user_config, "w").close()

q = lambda p: f'"{fwd(p)}"'
key_auth = f"  User tester\n  IdentityFile {q(key)}\n  IdentitiesOnly yes\n  IdentityAgent none\n"
cfg = os.path.join(ssh_dir, "config")
with open(cfg, "w") as f:
    f.write("# Same shape as the config Kelpie generates from hosts.json.\n")
    f.write(f"\nHost spike-key\n  HostName 127.0.0.1\n  Port {PORT}\n{key_auth}")
    f.write(f"\nHost spike-pw\n  HostName 127.0.0.1\n  Port {PORT}\n  User tester\n  IdentityFile {q(other)}\n  IdentitiesOnly yes\n  IdentityAgent none\n"
            "  PreferredAuthentications password,keyboard-interactive,publickey\n")
    f.write(f"\nHost spike-jump\n  HostName 127.0.0.1\n  Port {PORT}\n{key_auth}  ProxyJump spike-key\n")
    for name, port in (("spike-rtt1", RTT1_PORT), ("spike-rtt50", RTT50_PORT)):
        f.write(f"\nHost {name}\n  HostName 127.0.0.1\n  Port {port}\n  HostKeyAlias spike-proxied\n{key_auth}")
    # The key lives only in the Windows ssh-agent service (added for this run, removed after it).
    f.write(f"\nHost spike-agent\n  HostName 127.0.0.1\n  Port {PORT}\n  User tester\n  IdentityFile {q(agent_key + '.pub')}\n  IdentitiesOnly yes\n"
            f"  IdentityAgent {AGENT_PIPE}\n")
    f.write(f"\nHost spike-unknown\n  HostName 127.0.0.1\n  Port {PORT}\n{key_auth}  UserKnownHostsFile {q(empty_known)}\n")
    f.write(f"\nMatch all\n  UserKnownHostsFile {q(known)}\n  GlobalKnownHostsFile {q(empty_known)}\nInclude {q(user_config)}\n")

started = []  # every process this script starts, stopped by its own handle at the end
py = os.environ.get("KELPIE_SSH_TEST_PYTHON", sys.executable)
server = subprocess.Popen([py, os.path.join(E2E, "ssh_test_server.py"), str(PORT), key + ".pub", host_key],
                          env=dict(os.environ, KELPIE_TEST_SSH_PASSWORD=open(pw_file).read(), KELPIE_TEST_HOME=home),
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
started.append(server)
server.stdout.readline()
for port, latency in ((RTT1_PORT, 0.0005), (RTT50_PORT, 0.025)):  # each way: RTT 1 ms and 50 ms
    p = subprocess.Popen([py, os.path.join(E2E, "net_fault_proxy.py"), "--target", str(PORT), "--listen", str(port), "--latency", str(latency)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    started.append(p)
    p.stdout.readline()

env = dict(os.environ, SPIKE_PASSWORD_FILE=pw_file)
results = {"started": time.strftime("%Y-%m-%d %H:%M:%S"), "work": work, "rows": []}


def spike(engine, op, dest="spike-key", timeout=1800, **kv):
    argv = [args.exe, engine, op, f"cfg={cfg}", f"dest={dest}", *[f"{k}={v}" for k, v in kv.items()]]
    try:
        out = subprocess.run(argv, capture_output=True, text=True, timeout=timeout, env=env)
        lines = [l for l in out.stdout.splitlines() if l.startswith("{")]
        row = json.loads(lines[-1]) if lines else {"ok": False, "error": f"no result (exit {out.returncode}): {out.stderr[-2000:]}"}
    except subprocess.TimeoutExpired:
        row = {"ok": False, "error": f"timed out after {timeout} s"}
    except OSError as e:
        row = {"ok": False, "error": f"cannot run the spike binary: {e}"}
    row.update(engine=engine, op=op, dest=dest)
    results["rows"].append(row)
    print(json.dumps(row)[:600], flush=True)
    return row


def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def make(path, mb):
    if os.path.exists(path) and os.path.getsize(path) == mb << 20:
        return
    with open(path, "wb") as f:
        for _ in range(mb):
            f.write(os.urandom(1 << 20))


def cli(direction, dest, src, dst):
    """The sftp CLI's own speed (defaults: 64 requests of 32 KB), minus its connect time."""
    batch = os.path.join(work, "batch.txt")
    def timed(lines):
        with open(batch, "w") as f:
            f.write("\n".join(lines) + "\n")
        t = time.monotonic()
        r = subprocess.run([tool("sftp"), "-F", cfg, "-o", "NumberOfPasswordPrompts=1", "-o", "ConnectTimeout=15", "-o", "LogLevel=ERROR", "-b", batch, dest],
                           capture_output=True, text=True, timeout=1800, env=dict(env, SSH_ASKPASS=args.exe, SSH_ASKPASS_REQUIRE="force", KELPIE_SPIKE_ASKPASS=pw_file))
        return time.monotonic() - t, r
    connect = min(timed(["pwd"])[0] for _ in range(2))
    secs, r = timed([f'{"put" if direction == "up" else "get"} "{fwd(src)}" "{fwd(dst)}"'])
    size = os.path.getsize(src if direction == "up" else dst) if r.returncode == 0 else 0
    secs = max(secs - connect, 1e-6)
    row = {"engine": "cli", "op": "upload" if direction == "up" else "download", "dest": dest, "ok": r.returncode == 0, "bytes": size, "secs": secs, "mbps": size / secs / 1e6, "connect_s": connect, "error": r.stderr.strip()[-500:] if r.returncode else None}
    results["rows"].append(row)
    print(json.dumps(row), flush=True)
    return row


def checked(row, a, b):
    row["sha_ok"] = row.get("ok") and os.path.exists(a) and os.path.exists(b) and sha(a) == sha(b)
    print(f"  sha256 equal: {row['sha_ok']}", flush=True)
    return row


def matrix(label, dest, src_local, mb):
    src_remote = os.path.join(remote, f"src-{mb}.bin")
    if not os.path.exists(src_remote) or os.path.getsize(src_remote) != os.path.getsize(src_local):
        shutil.copyfile(src_local, src_remote)
    up, down = os.path.join(remote, "up.bin"), os.path.join(local, "down.bin")
    variants = [("a1", {}), ("a1", {"requests": 16}), ("a2", {})]
    for engine, extra in variants:
        variant = ",".join(f"{k}={v}" for k, v in extra.items()) or None
        r = spike(engine, "upload", dest, local=src_local, remote=posix(up), **extra)
        r.update(section=label, variant=variant)
        checked(r, src_local, up)
        r = spike(engine, "download", dest, remote=posix(src_remote), local=down, **extra)
        r.update(section=label, variant=variant)
        checked(r, src_remote, down)
    r = spike("a2", "download-par", dest, remote=posix(src_remote), local=down, par=16)
    r["section"] = label
    checked(r, src_remote, down)
    r = cli("up", dest, src_local, posix(up))
    r["section"] = label
    checked(r, src_local, up)
    r = cli("down", dest, posix(src_remote), down)
    r["section"] = label
    checked(r, src_remote, down)
    for p in (up, down):
        if os.path.exists(p):
            os.remove(p)


def processes():
    """pid -> (parent pid, name), from the OS process table."""
    if os.name != "nt":
        out = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,comm="], capture_output=True, text=True).stdout
        return {int(a): (int(b), c) for a, b, c in (l.split(None, 2) for l in out.splitlines() if l.strip())}
    out = subprocess.run(["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.ParentProcessId) $($_.Name)\" }"], capture_output=True, text=True).stdout
    return {int(a): (int(b), c) for a, b, c in (l.split(None, 2) for l in out.splitlines() if len(l.split(None, 2)) == 3)}


def tree(pid):
    table = processes()
    found, todo = [], [pid]
    while todo:
        p = todo.pop()
        if p in table:
            found.append((p, table[p][1]))
            todo.extend(c for c, (parent, _) in table.items() if parent == p)
    return found


def alive(pids):
    table = processes()
    return [p for p in pids if p in table]


def stop_orphans(pids):
    """Orphans are ssh processes this run started: stopped by PID, gently first."""
    for p in pids:
        subprocess.run(["taskkill", "/PID", str(p)] if os.name == "nt" else ["kill", str(p)], capture_output=True)
    time.sleep(1)
    for p in alive(pids):
        subprocess.run(["taskkill", "/F", "/PID", str(p)] if os.name == "nt" else ["kill", "-9", str(p)], capture_output=True)


def kill_case(engine, how, dest, src_remote):
    down = os.path.join(local, "kill.bin")
    p = subprocess.Popen([args.exe, engine, "kill", f"cfg={cfg}", f"dest={dest}", f"remote={posix(src_remote)}", f"local={down}", f"how={how}", "after=67108864"],
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env)
    procs = []
    for line in p.stderr:
        if '"ready-to-kill"' in line:
            procs = tree(json.loads(line)["pid"])
            break
    out, _ = p.communicate(timeout=300)
    time.sleep(2)
    left = alive([pid for pid, _ in procs])
    lines = [l for l in out.splitlines() if l.startswith("{")]
    row = json.loads(lines[-1]) if lines else {"ok": False}
    row.update(engine=engine, op="kill", dest=dest, section="kill", tree=[n for _, n in procs], orphans=len(left))
    stop_orphans(left)
    results["rows"].append(row)
    print(json.dumps(row), flush=True)


def crash_case(engine, dest, src_remote):
    """The process owning the session dies without unwinding (TerminateProcess)."""
    down = os.path.join(local, "crash.bin")
    p = subprocess.Popen([args.exe, engine, "download", f"cfg={cfg}", f"dest={dest}", f"remote={posix(src_remote)}", f"local={down}"],
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env)
    pid = None
    for line in p.stderr:
        if '"event": "ssh"' in line or '"event":"ssh"' in line:
            pid = json.loads(line)["pid"]
            break
    time.sleep(2)
    procs = tree(pid) if pid else []
    p.kill()
    p.wait()
    time.sleep(2)
    left = alive([x for x, _ in procs])
    row = {"engine": engine, "op": "crash", "dest": dest, "section": "crash", "ok": True, "tree": [n for _, n in procs], "orphans": len(left)}
    stop_orphans(left)
    results["rows"].append(row)
    print(json.dumps(row), flush=True)


GIB, MIB256 = 1 << 30, 256 << 20
REPS = 3


def median_of(engine, op, dest, label, variant, **kv):
    """`REPS` runs of one measurement; the median MB/s is kept on the first row (all rows are in results)."""
    rows = []
    for _ in range(REPS):
        r = spike(engine, op, dest, timeout=900, **kv)
        r.update(section=label, variant=variant)
        rows.append(r)
        if not r.get("ok"):
            break
    ok = [r["mbps"] for r in rows if r.get("ok")]
    m = sorted(ok)[len(ok) // 2] if len(ok) == len(rows) else 0.0
    rows[0]["median_mbps"] = m
    print(f"  {label} {engine} {op} {variant or ''}: median {m:.1f} MB/s", flush=True)
    return m


def diagnose():
    """Where the upload limit lives. Decision rules are fixed in plans/reports/spike-261106-sftp-engine.md
    ("Upload diagnosis plan") before the run; this prints which one fired."""
    d = results.setdefault("diag", {})
    sink_remote = "/sink/file.bin"
    if "diag-inproc" in only:
        # No process, no OS pipe, no disk: the crate against a native sink.
        d["I0"] = median_of("a1", "upload", "none", "diag-inproc", "rtt0", via="inproc", mem=GIB, remote=sink_remote)
        d["D0"] = median_of("a1", "download", "none", "diag-inproc", "rtt0", via="inproc", mem=1, size=GIB, remote=sink_remote)
        d["I50"] = median_of("a1", "upload", "none", "diag-inproc", "rtt50", via="inproc", mem=MIB256, rtt_ms=50, remote=sink_remote)
        d["I0_a2"] = median_of("a2", "upload", "none", "diag-inproc", "rtt0", via="inproc", mem=GIB, remote=sink_remote)
    if "diag-child" in only:
        # The same sink in a child process: exactly the process pipes the daemon would use, no ssh, no Python.
        d["P"] = median_of("a1", "upload", "none", "diag-child", "pipes", via="child", mem=GIB, remote=sink_remote)
        d["P_npipe"] = median_of("a1", "upload", "none", "diag-child", "npipe", via="child", npipe=1 << 20, mem=GIB, remote=sink_remote)
        d["PD"] = median_of("a1", "download", "none", "diag-child", "pipes", via="child", mem=1, size=GIB, remote=sink_remote)
    if "diag-stdin" in only:
        # Pipe-only: ssh.exe carrying raw stdin to `cat > /dev/null` on the fixture (no SFTP at all).
        src = os.path.join(data, "stdin-256.bin")
        make(src, 256)
        for writer, extra in (("tokio", {}), ("thread", {}), ("npipe", {"npipe": 1 << 20}), ("file", {"stdin_file": src})):
            d[f"S_{writer}"] = median_of("raw", "stdin", "spike-key", "diag-stdin", writer, writer="tokio" if writer == "npipe" else writer, mem=MIB256, **extra)
        rows_c = []
        for _ in range(REPS):
            r = cli("up", "spike-key", src, posix(os.path.join(remote, "up.bin")))
            r["section"] = "diag-stdin"
            rows_c.append(r["mbps"] if r["ok"] else 0.0)
        d["C"] = sorted(rows_c)[len(rows_c) // 2]
        print(f"  diag-stdin cli upload: median {d['C']:.1f} MB/s", flush=True)
    print("\n## Diagnosis\n" + json.dumps(d, indent=1), flush=True)
    d["verdict"] = verdict(d)
    print(f"\nDiagnosis rule fired: {d['verdict']}", flush=True)


def verdict(d):
    """The rules written down before the run. Missing figures (a section not run) leave the verdict open."""
    I0, I50, P, Pn, St = (d.get(k) for k in ("I0", "I50", "P", "P_npipe", "S_tokio"))
    best_stdin = max((v for k, v in d.items() if k.startswith("S_")), default=None)
    if I0 is not None and (I0 < 30 or (I50 is not None and I50 < 29)):
        return "R1 -> B: russh-sftp cannot upload fast even with no I/O at all"
    if None in (I0, I50, P, St):
        return "open: run diag-inproc, diag-child and diag-stdin"
    if I0 >= 100 and I50 >= 29:
        if P < 70:
            if Pn is not None and Pn >= 70:
                return "R2 -> A1 with an overlapped named pipe for the child's stdin (phase 2 pool)"
            return "R2 -> B: the Windows process pipes cap uploads and no tested plumbing lifts them"
        if St < 60:
            if best_stdin is not None and best_stdin >= 60:
                return "R3 -> A1 with the stdin writer that reached 60 MB/s into ssh.exe (phase 2 pool)"
            return "open: ssh.exe takes stdin slowly from every writer; the fixture's exec path may be the limit"
        return "R4 -> A1: the crate, the pipes and ssh.exe's stdin all carry far more; the limit is the Python fixture"
    return "open: between the thresholds; numbers go to the owner"


try:
    if "versions" in only:
        v = subprocess.run([tool("ssh"), "-V"], capture_output=True, text=True)
        s3 = subprocess.run([tool("scp")], capture_output=True, text=True)
        results["versions"] = {"ssh": (v.stderr or v.stdout).strip(), "sftp": shutil.which(tool("sftp")) is not None or os.path.isfile(tool("sftp")),
                               "scp_has_-3": "-3" in (s3.stderr + s3.stdout), "platform": sys.platform, "windows": " ".join(map(str, sys.getwindowsversion()[:3])) if os.name == "nt" else None}
        print(json.dumps(results["versions"]), flush=True)

    if "smoke" in only:
        # The fixture and config alone (no spike binary needed): the sftp CLI logs in through each route.
        batch = os.path.join(work, "batch.txt")
        with open(batch, "w") as f:
            f.write("pwd\n")
        for dest in ("spike-key", "spike-jump", "spike-rtt1", "spike-rtt50", "spike-unknown"):
            t = time.monotonic()
            r = subprocess.run([tool("sftp"), "-F", cfg, "-o", "LogLevel=ERROR", "-o", "BatchMode=yes", "-b", batch, dest], capture_output=True, text=True, timeout=60)
            print(json.dumps({"smoke": dest, "exit": r.returncode, "secs": round(time.monotonic() - t, 2), "out": (r.stdout + r.stderr).strip()[-200:]}), flush=True)

    if "auth" in only:
        for engine in ("a1", "a2"):
            for dest in ("spike-key", "spike-pw", "spike-jump", "spike-unknown"):
                spike(engine, "connect", dest, timeout=120)["section"] = "auth"
        if agent_running():
            added = False
            try:
                r = subprocess.run([tool("ssh-add"), agent_key], capture_output=True, text=True, env=AGENT_ENV)
                added = r.returncode == 0
                if added:
                    for engine in ("a1", "a2"):
                        spike(engine, "connect", "spike-agent", timeout=120)["section"] = "auth"
                else:
                    results["agent"] = "ssh-add failed: " + r.stderr.strip()[-200:]
            finally:
                # Also after a failure or Ctrl+C: the spike's key never stays in the agent.
                results["agent_key_removed"] = agent_remove()
                print(json.dumps({"agent_key_added": added, "agent_key_removed": results["agent_key_removed"]}), flush=True)
        else:
            results["agent"] = "skipped: the Windows ssh-agent service is not running (the spike does not start services)"
            print(json.dumps({"agent": results["agent"]}), flush=True)

    big = os.path.join(data, f"big-{args.big_mb}.bin")
    small = os.path.join(data, f"rtt-{args.rtt_mb}.bin")
    if only & {"direct", "kill", "crash"}:
        make(big, args.big_mb)
    if only & {"rtt", "resume", "tune"}:
        make(small, args.rtt_mb)

    if "direct" in only:
        matrix("direct", "spike-key", big, args.big_mb)
    if "rtt" in only:
        matrix("rtt1", "spike-rtt1", small, args.rtt_mb)
        matrix("rtt50", "spike-rtt50", small, args.rtt_mb)

    if "tune" in only:
        # Uploads trail the CLI in both crates: try fewer, larger pipe writes (same run, same baseline).
        up = os.path.join(remote, "up.bin")
        for dest in ("spike-key", "spike-rtt50"):
            # (A write buffer before the pipe deadlocks: russh-sftp never flushes. Measured once, dropped.)
            # (A 1 MiB anonymous stdin pipe changed nothing either: measured once, dropped.)
            for engine, extra in (("a1", {}), ("a1", {"npipe": 1048576}), ("a1", {"npipe": 1048576, "wpkt": 261120}), ("a2", {"npipe": 1048576})):
                r = spike(engine, "upload", dest, timeout=600, local=small, remote=posix(up), **extra)
                r.update(section="tune-" + dest, variant=",".join(f"{k}={v}" for k, v in extra.items()) or None)
                checked(r, small, up)
            r = cli("up", dest, small, posix(up))
            r["section"] = "tune-" + dest
            checked(r, small, up)

    if only & {"diag-inproc", "diag-child", "diag-stdin"}:
        diagnose()

    if "resume" in only:
        src_remote = os.path.join(remote, f"src-{args.rtt_mb}.bin")
        if not os.path.exists(src_remote):
            shutil.copyfile(small, src_remote)
        split = (args.rtt_mb << 20) // 3 + 12345  # not on a chunk boundary
        for engine in ("a1", "a2"):
            up, down = os.path.join(remote, "resume-up.bin"), os.path.join(local, "resume-down.bin")
            r = spike(engine, "resume-up", local=small, remote=posix(up), split=split)
            r["section"] = "resume"
            checked(r, small, up)
            r = spike(engine, "resume-down", remote=posix(src_remote), local=down, split=split)
            r["section"] = "resume"
            checked(r, src_remote, down)

    if "ext" in only:
        spike("a1", "ext", dir=posix(remote))["section"] = "ext"
        spike("a2", "ext")["section"] = "ext"

    if "names" in only:
        names_dir = os.path.join(remote, "names")
        shutil.rmtree(names_dir, ignore_errors=True)
        os.makedirs(names_dir)
        wanted = ["plain.txt", "ünïcødé.txt", "日本語.txt", "emoji-😀.txt", "space name.txt", "-dash.txt", "semi;colon 'q'.txt", "x" * 200 + ".txt"]
        for n in wanted:
            open(os.path.join(names_dir, n), "w").close()
        r = spike("a1", "list", remote=posix(names_dir))
        r["section"] = "names"
        got = {e["name"] for e in r.get("entries", [])}
        r["round_trip"] = {n: n in got for n in wanted}
        r["not_testable_here"] = "non-UTF-8 bytes, a backslash and a newline in a name need a Linux host (NTFS cannot hold them)"
        print(json.dumps(r["round_trip"], ensure_ascii=False), flush=True)

    if "kill" in only or "crash" in only:
        src_remote = os.path.join(remote, f"src-{args.big_mb}.bin")
        if not os.path.exists(src_remote):
            shutil.copyfile(big, src_remote)
        if "kill" in only:
            for engine in ("a1", "a2"):
                for how in ("kill", "drop"):
                    for dest in ("spike-key", "spike-jump"):
                        kill_case(engine, how, dest, src_remote)
        if "crash" in only:
            for engine in ("a1", "a2"):
                for dest in ("spike-key", "spike-jump"):
                    crash_case(engine, dest, src_remote)
finally:
    if agent_running() and agent_has_key():
        results["agent_key_removed"] = agent_remove()
    for p in started:
        p.terminate()
    for p in started:
        try:
            p.wait(5)
        except subprocess.TimeoutExpired:
            p.kill()
    with open(os.path.join(work, "results.json"), "w", encoding="utf-8") as f:
        json.dump(results, f, indent=1, ensure_ascii=False)
    if not args.keep:
        for d in (data, remote, local):
            shutil.rmtree(d, ignore_errors=True)
    os.remove(pw_file)

# ---- summary and gate ----
rows = results["rows"]
if not only & {"direct", "rtt", "auth", "resume", "kill", "tune"}:
    # A diagnosis-only run has no gate rows; its verdict was printed above.
    sys.exit(0)


def find(section, engine, op, variant=None, **match):
    """The first row of `engine`/`op` in `section`; the engine's default variant unless one is named."""
    for r in rows:
        if r.get("section") == section and r.get("engine") == engine and r.get("op") == op and r.get("variant") == variant and all(r.get(k) == v for k, v in match.items()):
            return r
    return None


print("\n## Throughput (MB/s)\n\n| section | engine | variant | op | MB/s | sha ok | error |\n|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("section") in ("direct", "rtt1", "rtt50") or str(r.get("section")).startswith("tune"):
        print(f"| {r['section']} | {r['engine']} | {r.get('variant') or ''} | {r['op']} | {round(r.get('mbps', 0), 1)} | {r.get('sha_ok')} | {str(r.get('error') or '')[:80]} |")


def passes(engine):
    def ok(section, op):
        r = find(section, engine, op)
        return bool(r and r.get("ok") and r.get("sha_ok", True))
    g1 = ok("direct", "upload") and ok("direct", "download")
    g3 = ok("resume", "resume-up") and ok("resume", "resume-down")
    auth = {d: find("auth", engine, "connect", dest=d) for d in ("spike-key", "spike-pw", "spike-jump", "spike-unknown")}
    unknown = auth["spike-unknown"]
    agent = find("auth", engine, "connect", dest="spike-agent")  # absent when the agent service is not running
    g4 = all(auth[d] and auth[d].get("ok") for d in ("spike-key", "spike-pw", "spike-jump")) and (agent is None or bool(agent.get("ok"))) and bool(unknown and not unknown.get("ok") and unknown.get("wall_s", 99) < 20 and "host key" in str(unknown.get("error", "")).lower())
    kills = [r for r in rows if r.get("section") == "kill" and r.get("engine") == engine]
    # The engine must notice a dead child at once. Orphans (a ProxyJump's inner ssh) are the same child for
    # both engines: reported, and fixed by the daemon's process tree, not by the engine.
    g8 = bool(kills) and all(r.get("detect_s", 99) < 5 and str(r.get("outcome", "")).startswith(("error", "eof")) for r in kills)
    cli_u, cli_d = find("rtt50", "cli", "upload"), find("rtt50", "cli", "download")
    u, d = find("rtt50", engine, "upload"), find("rtt50", engine, "download")
    ratio = min((u or {}).get("mbps", 0) / max((cli_u or {}).get("mbps", 1e-9), 1e-9), (d or {}).get("mbps", 0) / max((cli_d or {}).get("mbps", 1e-9), 1e-9))
    orphans = sum(r.get("orphans", 0) for r in kills)
    return {"1_transfer": g1, "3_resume": g3, "4_auth": g4, "8_kill": g8, "kill_orphans": orphans, "rtt50_ratio_vs_cli": round(ratio, 2), "throughput": ratio >= 0.7}


gate = {e: passes(e) for e in ("a1", "a2")}
results["gate"] = gate
print("\n## Gate\n")
for e, g in gate.items():
    print(f"- {e}: {g}")
verdict = "A1" if all(gate["a1"][k] for k in ("1_transfer", "3_resume", "4_auth", "8_kill", "throughput")) else ("A2" if all(gate["a2"][k] for k in ("1_transfer", "3_resume", "4_auth", "8_kill", "throughput")) else "B (ask the owner first)")
print(f"\nVerdict on this machine: **{verdict}**")
print("Basis: Windows 10 and the paramiko (Python) fixture only. No Windows 11, macOS or real OpenSSH server was measured; "
      "the throughput gate compares engines against a Python server.")
print(f"Agent-only key: {results.get('agent') or ('tested, key removed afterwards: ' + str(results.get('agent_key_removed')))}")
crash = [r for r in rows if r.get("section") == "crash"]
if crash:
    print("Crash orphans (not a gate; decides whether phase 2 needs a job object):", [(r["engine"], r["dest"], r["orphans"], r["tree"]) for r in crash])
with open(os.path.join(work, "results.json"), "w", encoding="utf-8") as f:
    json.dump(results, f, indent=1, ensure_ascii=False)
