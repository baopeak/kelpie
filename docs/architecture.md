# Kelpie architecture

Kelpie is a desktop workbench for running many coding-agent CLIs (Claude Code, Codex, OMP,
shells) across many projects at once. Performance comes from one rule: **the UI owns
nothing that must keep running**. Every PTY and agent process lives in a background daemon,
and the UI renders only what is on screen.

## Processes

```
Kelpie (Tauri app)                        kelpied (session daemon, one per user)
├─ WebView: SolidJS UI, xterm.js, CM6     ├─ Session × N  (PTY + VT state + ring buffer)
├─ child webviews (browser panes)         ├─ ChatSession × N (agent stdio JSON relay)
├─ Rust core: daemon client, fs, git,     ├─ status ticker (250 ms) + persistence (30 s)
│  search, file watcher, transcript       ├─ runs engine, automations
│  history, usage, accounts, plugins,     ├─ phone server (opt-in: LAN, Tailscale, relay)
│  integrations, remote (ssh), voice      │
├─ local socket ◄──────────────────────►  └─ local socket server
├─ stdin/stdout ◄──► kelpie-stt (speech)  kelpied hook  ◄── agent hooks (Claude/Codex)
└─ stdin/stdout ◄──► kelpie-screen (a phone's view of the screen, Windows)
```

| Process | Lifetime | Owns |
|---|---|---|
| `Kelpie` | while the window is open | layout, settings (`app-state.json`), saved chat replies (`chat-bookmarks.json`), views |
| `kelpied` | until Kelpie closes (Settings → Session Daemon → *When Kelpie closes*: stop, the default, or keep running), it is stopped explicitly, or logoff; an update never stops it | PTYs, agent processes, terminal state, `sessions.json`, snapshots |
| `kelpie-stt` | while dictation is used (exits after 10 idle minutes) | the loaded speech model, the microphone stream |
| `kelpie-screen` | while a phone sees the screen (exits 30 s after the last viewer) | capture, the H.264 encoder, the phone's input into `SendInput`, the sharing border |
| agent CLIs | per session | — |

`app-state.json` carries a format `version` (currently 3: n-ary pane splits). A file damaged by a sudden
shutdown is restored from its previous save (see "Crash-safe files"), and the window says so. A file with an
older version, an unknown format, or one that cannot be read with no usable previous save is first copied to
`app-state.<label>-<time>.bak.json`; if that copy fails, or the file comes from a newer Kelpie,
the app runs without saving rather than overwrite it.

`chat-bookmarks.json` holds saved replies with their full text, so they outlast their session. Every
change is applied by a native command to the file as it is at that moment and written atomically, so
another running Kelpie's changes, a restored copy and entries this build does not understand all stay.
A damaged file comes back from its previous version. One that cannot be read with no usable previous
version is an error: it stays byte-identical, the feature is read-only until the next start, and the user
is told once.

Closing Kelpie stops `kelpied` too unless *When Kelpie closes* keeps it running. The close is held natively
(`quit.rs`: the main window's close request, or an exit without a code such as Cmd+Q, while the main window
exists) and handed to the window as `quit-requested`; when sessions, file transfers or run tasks still run it asks
first ("Don't ask again" is a setting), then `quit_app` stops the daemon with `daemon.shutdown {kill_sessions:
false}`, keeps the app from starting another, and exits. Nothing is waited for. An exit with a code
(`app.restart()` after an update), the Windows installer (it ends the process directly, or through Restart
Manager's `WM_ENDSESSION`), a crash, a UI that never listened or stopped answering (a second close after 5 s goes
through) and other windows never take this path, so they leave the daemon running. If `kelpied` stops, sessions that
were running are restored *interrupted* with their last screen; the app resumes them when they
are shown, all at once, or on request (Settings → Agents). Agents resume their conversation
(`--resume <id>` / `resume <id>`); shells restart below their old output. A new Claude Code
terminal session gets its id from Kelpie (`claude --session-id <uuid>`, unless the user's own
arguments pick the conversation), so the id is known before any hook runs — also on an SSH
host, where hooks never run. Hooks still follow it when it changes (`/clear`, `/resume` inside
Claude). An id never saved to a transcript (nothing sent yet) starts again under the same id;
on an SSH host the remote shell checks for the transcript and runs `--resume` or
`--session-id`. Other agents' ids come from hooks or are recovered from transcripts.

Data: `%LOCALAPPDATA%\Kelpie` (Windows), `~/Library/Application Support/Kelpie` (macOS),
`$XDG_DATA_HOME/Kelpie`, else `~/.local/share/Kelpie` (Linux; an empty or relative `XDG_DATA_HOME`
is ignored, as the XDG spec says). `KELPIE_DATA_DIR` and `KELPIE_ENDPOINT` override both (used by
the dev scripts and tests).

### Crash-safe files

A power cut can keep a rename but not the data written before it: on 2026-11-16 three files came back at
their full size with every byte zero. Every file Kelpie owns is therefore written through
`kelpie_proto::durable` (app and daemon alike): a uniquely named temporary file beside the target, `sync_all`,
then one atomic replace (on Windows a POSIX-semantics rename on the open handle, so readers of the old file
keep reading it, flushed again afterwards, with `MoveFileEx` write-through on file systems without POSIX
renames; on Unix `rename` and an fsync of the folder, the temporary file created with the target's
permissions). A refused replace (a scanner holding the file) is retried for up to about a second; a failed
one removes its temporary file and leaves the target as it was. The daemon's ticker hands its periodic saves
(`sessions.json`, snapshots) to a blocking task and never waits on them; saves run one at a time, and the
shutdown's last save waits for one under way. The window's app-state saves are queued the same way.

State files also keep their last good version as `<name>.prev` (`write_with_prev`). The current file is
copied there (itself atomically) only when it is whole and valid JSON, and only then is the target
replaced, so at every instant at least one of the two is complete, and a damaged file never replaces a good
previous one. `durable::load` reads the file and falls back to `.prev` when it is missing, empty, all zero
bytes or does not parse. It keeps a copy of the damaged file as `<name>.damaged-<ms>` (the newest three,
not repeated for the same bytes), sweeps temporary files older than a day, and reports which one it used. A
read that fails for another reason (a scanner holding the file) is tried again for about 300 ms; a file that
still cannot be read is an error, never a fallback, handled as before: the window copies the file aside
before it starts fresh, or saves nothing; saved replies turn read-only; the mobile store, automations and the
transfer journal write nothing over it; the daemon's other stores start empty. Only when both are unusable does each caller do what it did before (the window's
backup-and-fresh-start, the mobile store's `unreadable` copy with phone access off, the automations file set
aside, the transfer journal's damaged copy, an empty store for the rest).

The previous version is one save behind, so a restore undoes the last change. Where that change can be a
revocation or a started action, a removed file stays removed (`load_unless_removed`: removing it is a reset)
and a restore fails closed: `mobile.v2.json` comes back with phone access off and every phone to be paired
again, `notify.json` without a Telegram approval binding (back to alert links), `automations.json` with
automatic runs paused, and a run in `runs.json` starts none of its unstarted tasks without approval.
`policy.json` also stays removed when removed; a damaged one comes back as it was. Plugin approvals keep no previous version:
a damaged file approves nothing.

| Kept with `.prev` | Durable only, and why |
|---|---|
| App: `app-state.json`, `chat-bookmarks.json`, `ssh/hosts.json` (also read with its previous version by `askpass` and the host-id lookup). Daemon: `sessions.json`, `policy.json`, `custom-agents.json`, `automations.json`, `workspace-meta.json`, `review-notes.json`, `runs.json`, `scheduled.json` (both removed when empty), the sub-session outcome record, `checkpoints/config.json`, `notify.json`, `mobile.v2.json`, `transfers.json` | Rebuilt or rewritten anyway: `usage-cache.json` and `history-cache.json` (caches), `snapshots/<id>.ansi` (the last screen, rewritten on every save), checkpoint logs (rebuilt from their git refs), `automations.json.v2` (a copy itself), generated agent settings and MCP config, the generated SSH config, the daemon slot's files, the auth token (new at each daemon start; written private). Transient: the notify outbox (an older version would send delivered alerts again). Security: `plugins/approvals.json` (above). Copies kept once: `automations.json.bak`, `known_hosts.old`, installed plugin files. The user's or an agent's files: the editor's saves, agent configuration and its backups, `known_hosts`, imported SSH keys, exports and settings backups, account homes, moved transcripts, the data-folder migration |

Not changed: append-only logs (daemon log, phone audit log, browser-agent log), pid files and the empty
data-folder migration markers, browser screenshots and pasted attachments (each a new file), and file
transfers, which have their own partial file, rename and fsync option. A restored `scheduled.json` can report
a timer that was cancelled in the lost save as lost; such timers are only reported, never fired.

### Platforms

| | Windows | macOS | Linux |
|---|---|---|---|
| Data folder | `%LOCALAPPDATA%\Kelpie` | `~/Library/Application Support/Kelpie`, 0700 | `$XDG_DATA_HOME/Kelpie` or `~/.local/share/Kelpie`, 0700 (`ensure_private_dir`; an existing folder of ours is narrowed) |
| Daemon endpoint | named pipe `\\.\pipe\kelpie-<user>-v1` | `kelpied-v1.sock` (0600) in the data folder | same as macOS |
| Daemon runs from | a copy in `<data>/daemon/a` or `b` (release builds) | the app bundle | the install (`/usr/bin`, .deb) or, from an AppImage (whose mount ends with the app), a copy in `<data>/daemon/a`, rewritten for each new build (a running daemon keeps its unlinked file; `b` only when `a` cannot be written). The daemon, and every program the app starts (editors, `xdg-open`, git, ssh, user commands), gets the app's environment without the AppImage runtime and GTK hook variables (`daemon_runtime::clean_env`), so sessions and those programs never see the mount |
| Session processes | Job Object per session, sideloaded ConPTY | process groups, `killpg` | same as macOS |
| Verifying the person (phone access) | Windows Hello, else the password prompt; text is Kelpie's | Touch ID or the login password; text is Kelpie's | polkit (`pkcheck`); text is polkit's own. Refused with no polkit or no agent. Not yet run on a real desktop |
| Agent PATH | PATH + PATHEXT, npm shims unwrapped | login shell: `$SHELL -l -c 'exec …'` | same as macOS; without `SHELL`, the account's shell from the user database, else `/bin/sh` |
| Keep awake | `SetThreadExecutionState` | `caffeinate -i -w <daemon pid>` | `systemd-inhibit --what=idle:sleep --mode=block sleep infinity` (whichever lock a desktop's automatic suspend honours; a menu suspend waits, the lid follows logind's `LidSwitchIgnoreInhibited`), `PR_SET_PDEATHSIG` ties it to the daemon; none without systemd (logged, also when logind refuses later) |
| Secrets (`keyring`) | Credential Manager | Keychain | Secret Service over D-Bus (`sync-secret-service`, `crypto-rust`); no service = an error naming what to install, never a fallback |
| Notifications | `tauri-plugin-notification` | same | same (freedesktop notifications over D-Bus) |
| Packages | NSIS (`-setup.exe`) | `.app` + `.dmg`, universal | AppImage + `.deb`, built on Ubuntu 22.04 |
| Updater entry (`latest.json`) | `windows-x86_64` | `darwin-aarch64`, `darwin-x86_64` | `linux-x86_64` (the `.AppImage` + `.sig`); `linux-x86_64-deb` when the bundler signed the `.deb` |
| CI | `windows-latest` | `macos-latest` | `ubuntu-22.04`: tests, package checks (`dpkg-deb`, AppImage contents), `scripts/e2e/boot_smoke.py` under Xvfb with WebKitWebDriver |

Daemon state is published through unique same-directory temporary files. Windows uses
`FileRenameInfoEx` with POSIX replacement semantics: existing readers keep their old file
while a newly opened reader sees the replacement
([Windows contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)).
Unix keeps atomic rename. A publication error is returned without deleting the destination;
only the failed write's own temporary is cleaned. Alternate filesystems and redirected or
network data directories require separate validation of the native operation.

## Transport

Local socket only — no TCP port. Windows: named pipe `\\.\pipe\kelpie-<user>-v1` with a
protected DACL (SYSTEM + owner). macOS and Linux: `kelpied-v1.sock` (mode 0600) in the data dir.
Single instance is enforced with an exclusive lock file.

**Callers** (`crates/kelpied/src/auth.rs`). A connection names itself with `auth` before
anything but `daemon.info` answers:
- the **user token**, written at start to `<data base>/Kelpie/auth/<endpoint>.token` (owner-only,
  new per daemon run, keyed by endpoint so a dev app and dev daemon agree): the app, `kelpied`
  outside a session, `scripts/kelpie-call.py`. Full access; raw Input frames are accepted from it only.
- the **verified app** (`Role::App`): the user token, `client: "app"`, *and* the connection's peer process runs the Kelpie
  app's executable (`crates/kelpied/src/peer_identity.rs`: `kelpie` next to the daemon, or in the folder named by a runtime slot's
  `source.txt`, which an AppImage rewrites at every start because its mount moves while the daemon lives; on macOS a path check only, no code-signature check, a known weakening to fix or accept before macOS ships). Only
  it may ask for the phone decisions `mobile.approve`, `mobile.set_permission`, `mobile.set_write`, `mobile.reset`, `mobile.set_tailscale`,
  `mobile.set_lock`, `mobile.reset_lock` and for approvals from Telegram, `notify.telegram_bind` (`auth::APP_ONLY`), and for a `mobile.set_options` that keeps unused phones longer. Those that raise access take effect only
  after **the daemon itself** asked the operating system to verify the person (`crates/kelpied/src/user_presence.rs`: Windows
  Hello, else the Windows password prompt checked with `LogonUserW` and required to be this user's account; macOS Touch ID or the
  login password; Linux polkit, by running `pkcheck --action-id org.freedesktop.policykit.exec --process <own pid>
  --allow-user-interaction`, which runs nothing as root). That is the gate. **On Linux polkit's agent shows polkit's own generic text, not the daemon's: it
  cannot say which phone this is about.** The app's approval dialog names the device, its key and what it asks for before the
  prompt comes up, so that is what the person reads. That action's default asks for an administrator's password, so an account that is
  not an administrator cannot pass, and a distribution's polkit rules can change what it asks. With no polkit, or no agent to ask through
  (a headless login), it is refused with a message saying what to do, which does not count as the person refusing; past the time limit `pkcheck` is ended. What `pkcheck` wrote to stderr goes to the debug log. This has not yet run on a real Linux desktop. Declining a phone and lowering a permission ask nobody; `mobile.reset` always asks. What
  the prompt says is built by the daemon from its own records, with a phone's name in quotes; a caller supplies no text. The
  prompt runs on a thread of its own (`Daemon::after_verifying`), the request is answered when it ends, one prompt at a time, for at
  most 280 s: then the caller gets an error, Hello and macOS's prompt are cancelled, a password dialog (which cannot be) is ignored, and whatever it says
  later can no longer do anything. While such a dialog is still up a new prompt is refused ("close the earlier dialog first"), so a person
  never faces a stack of them (should no such dialog exist, a thread that never ended, the message says to restart the daemon; a prompt up past 10 minutes is an audit line, `verify_stuck`). Each refused or failed verification is an audit line (`verify_failed`, with what it was about);
  three within 5 minutes, or three left unanswered within 20, stop new prompts for 5 minutes (`verify_paused`), in memory only, so a
  restart of the daemon ends the pause. What the daemon tells the person is English, translated by the app (`locales/vi/backend.json`).
  Prompts are written in English and Vietnamese in the daemon's own table (`Prompt::text`); the app sends a language code, nothing else
  of the text. **Open:** whether Windows Hello's face recognition passes with no deliberate act has not been tried; if it does, a
  person looking at the screen would approve whatever is asked. In the
  app `mobile_secure_call` lets the daemon's dialog come to the front (`AllowSetForegroundWindow`) and passes the window as a
  hint for parenting it, which the daemon checks (`IsWindow`). **On Windows the app's window is locked while the dialog is up,** as a window
  behind its dialog is: it takes no click or key, while requests and sessions keep going. The app enables it again as soon as the call
  ends, however it ends (an answer, an error, the time limit, or the daemon going away, which ends the call at once), so it is never left
  locked. `daemon_call` refuses the app-only methods. A debug build also
  trusts `KELPIE_TRUSTED_APP` and answers verifications from `KELPIE_TEST_USER_PRESENCE` (both read by the daemon); a release build has
  neither path, and unit tests answer through an injected decision and refuse when there is none, so they cannot raise a real
  prompt. `mobile.revoke_all` only removes access, so the plain user token may call it with no verification.
- a **session token** (`KELPIE_SESSION_ID` + `KELPIE_SESSION_TOKEN`, derived from a per-daemon
  secret, set in each session's environment with `KELPIE_SESSION_ENDPOINT`): `kelpied` inside a
  session of that daemon (against another endpoint it uses that daemon's user token). The scripting
  surface (`session.list|read|input|create`, `meta.*`, `run.*` except `approve` — approval gates wait
  for the user — and `delete`, `hook.report`, and from API 13 `note.add|list`, kept to the session's own
  worktree even when scripting is off); `hook.report` and `run.report` always speak for the
  caller's own session, and `session.list` leaves other sessions' `env` out. With *Agents can control
  other sessions* off (`daemon.set_policy`, saved in `policy.json`) or a session created `restricted`,
  only its own session (`meta.set` compared on canonical paths, `..` refused). Everything else
  (settings, custom agents, automations, phone access, closing sessions) is the user's.
  Sub-sessions add `sub.spawn|message|report|inbox|close` to the scripting surface and only
  `sub.report|inbox` to a restricted session's; `owed.list|open` (API 47) are on both; `page.open` (API 35) and `browser.call|policy` (API 39) are on both; `window.call|policy` (API 48) are on the scripting surface only, never a restricted session's (nor one with scripting turned off); `authorize` overwrites their `session_id` (`browser.call`'s and `window.call`'s too) with the caller's,
  and `sub.answer|pending` are the user's, as is `pr.status` (API 49). From a session, `session.create` and `run.create` are not
  the old direct calls: they pass the same gate as `sub.spawn` (see "Sub-sessions"): a linked child,
  the policy (`off` refuses, `ask` asks the user, `allow`), the caps, only installed agent kinds
  (`shell`/`custom` refused: a shell could run anything, so a child could exceed its parent), `args`
  limited to a model (`--model X`, `subs::only_model`), `id`, `env`, `chat_argv`, `remote`,
  `agent_session_id` and `lineage_from` refused, `host` and `env` refused in a run, and the child's
  Yolo flags only when the caller itself runs in full bypass. User, app and run-engine callers
  still call `create` directly.
- a **claimed** session (`KELPIE_SESSION_ID` without its token, which some agents strip from the
  programs they run): hook reports for that session only. `kelpied` never falls back to the user
  token inside a session.

Programs run as the same OS user and could read the user token if not sandboxed: this scopes
what agents do through Kelpie by default; it is not a boundary against deliberate same-user code. For phone access the gate is the
OS verification in the daemon. `Role::App` is a speed bump in front of it: writing a file where `peer_identity` looks and running
it defeats the role, and all that gains is the right to raise a prompt with the daemon's text, which the person can refuse.
The verification stops a program that asks the daemon, and nothing more: deliberate same-user code can go around it without
raising a prompt or leaving an audit line. **The file route:** a program of this user can read `mobile-device-key` from the OS
credential store (it has no access control within the user), write a correctly sealed `write` record into `mobile.v2.json`, and
have the daemon restart with the user token, which then loads that record. `dormant_days` in the same file is outside any MAC, so
it can simply be edited. It can also replace `kelpied.exe` on disk (the daemon's runtime slot and the install folder are the
user's to write). These are accepted: the OS gives one user's programs no boundary between them.

Broadcast events are scoped before they enter a client's outgoing queue. Anonymous and
claimed connections receive none; restricted sessions receive their own session lifecycle
events and scoped metadata. Scripting sessions can observe other sessions only while policy
allows it, with their `env` omitted. Administrative and unknown broadcast events are user-only.
The close event keeps its handle-only wire shape; its removed session's identity is passed
privately to the authorization check so the owner can still receive it.

Text Kelpie types into a session as a prompt, and every paste into a terminal view (clipboard,
drops, inserted paths, quick commands), drops control characters first (`session::typed_text`,
`typedText` in `typed-text.ts`, applied in `TerminalHost.paste`), so quoted content cannot end a
bracketed paste early. Text sent out of a
session (hand-off, Copy Context, notes or issues sent to an agent) passes `kelpie_proto::redact`.

Frames (`crates/kelpie-proto`): `u32 LE length | u8 kind | payload`

| kind | direction | payload |
|---|---|---|
| 1 JSON | both | `{"id","method","params"}` / `{"id","result"\|"error"}` / `{"event","params"}` |
| 2 Output | daemon → app | `u32 handle \| u64 seq \| bytes` (`seq` = stream offset after the bytes) |
| 3 Input | app → daemon | `u32 handle \| bytes` |

RPC methods: `auth`, `daemon.info|set_theme|set_awake|set_priority|policy|set_policy|shutdown`, `session.list|create|attach|detach|input|answer|resize|focus|kill|close|restart|update|read|set_unread`, `sub.spawn|message|report|inbox|close|answer|pending` (API 30; per caller above), `page.open {url, title?}` (API 35: a program in a session asks the app's windows to show an http(s) page in a background tab of its project; the address is parsed and normalized by the WHATWG rules (`url` crate), so the daemon sends nothing the window's `new URL()` refuses; at most 10 a minute per session; refused without a project or with no window connected. Fire-and-forget: the window does not answer, and tells the person when it cannot open a page it was sent. Only local sessions get the tool, so `localhost` is the window's computer), `browser.call {tool, args}` (API 39: a program in a session uses the browser panes the window lets it use; `tool` is one of `tabs|snapshot|click|type|press|navigate|wait|screenshot|console|network|eval`, read tools, act tools (`click|type|press|navigate`) and `eval`. The daemon refuses before the window is asked: policy `browser_agents` off (every tool), `read` (act tools and `eval`), `eval` without `browser_eval`; more than 10 calls a second per session (burst 20); arguments not of the tool's schema (`browser_agent::check_args`, unknown keys refused, defaults filled in). It then asks the `browser` provider `browser.agent {session: {id, name, kind, cwd, parent, restricted}, tool, args, policy: {mode, eval, sites}}` (`restricted`: the window offers such a session only the panes opened for it, not shared ones), waiting 15 s (`wait`: its `timeout_s` + 5, `navigate`: its `timeout_s` + 5) and answers with the window's reply `{text, data?, page?: {title, url}, image?: {mime, data, path, width, height}, audit?: {host, target}}`; no window, or one that went away, is "Kelpie's window is not open…", `unknown request` "This Kelpie app is older than its daemon…"; the window's own refusals are passed on redacted, without any address's query or fragment. Act and `eval` calls that pass the daemon's checks add a line `{at, session, label, tool, host, target, ok, error}` to `<data>/browser-audit.jsonl` whatever the window then does, written (off the event loop) before the answer; calls the daemon refuses add none, so a loop of refusals cannot push the record out. The file moves to `.1` at 1 MiB; `target` (60 characters) and `error` (120) are redacted and lose any address's query and fragment, and no line holds typed text or a script), `browser.policy` (API 39: `{mode, eval, sub_sessions}`, for sessions; `kelpied mcp` lists the sub-session tools only while `sub_sessions` is not `off` (or missing, from an older daemon), the `kelpie_browser_*` tools only while `mode` is not `off`, and `kelpie_open_page` while either is), `browser.audit {limit}` (API 39, the user's: `{entries}`, newest last, default 50, at most 500), `window.call {tool, args}` (API 48: a program in a session uses the windows of programs it started; `tool` is one of `launch|list|tree|act|shot|close`, carried out by the daemon running the `kelpie-window` helper, see "Agent window tools"), `window.policy` (API 48: `{mode, visible}`, for sessions; `mode` is `off` on a computer that is not Windows; `kelpied mcp` lists the `kelpie_window_*` tools only while `mode` is `on`), `window.audit {limit}` (API 48, the user's: `{entries}`, newest last, default 50, at most 500), `chat.close_stdin`, `chat.send|write_turn|queue_op` (API 21: the chat's message queue, below), `hook.report`, `agent.presets|run|set_custom`, `meta.list|get|set`, `automation.list|state|save|delete|run|approve|set_paused|event` (API 15 for the last four and `state`), `run.list|get|create|approve|retry|task_done|task_skip|cancel|delete|report`, `note.add|list` (sessions: own worktree only) and `note.clear` (the user's) since API 13, `owed.list|open|close` (API 47: the record of real-world checks a change still owes, below; a session lists and opens its own project's and never closes), `mobile.status|enable|disable|pair_start|approve|revoke|revoke_all|set_permission|set_write|set_options|audit|reset|set_projects` (API 22 for `revoke_all`, `set_permission`, `set_options`, `audit`, `reset`), `mobile.load` (API 17: the machine-load level, lag percentiles; `{reset: true}` restarts the percentiles), and since API 12 `ui.focus`, `notify.get|set|test|rotate_topic|clear|report`, `session.schedule_continue|cancel_scheduled|scheduled|set_env_restart` (all the user's: no session token reaches them), and since API 16 `process.list|ports|port_owner|kill|kill_children` (the user's only; see "Processes and ports" under "Daemon services beyond sessions"), and since API 51 `resources.get|ledger` (the user's only; see "Resources" there), and since API 52 `policy.resources.get|set` and `session.priority.set` (the user's only; see "Priorities" there).
API 39 adds the `daemon.policy|set_policy` keys `browser_agents` (`off|read|act`, default `off`), `browser_eval` (default false) and `browser_sites` (origins `scheme://host[:port]`, http(s) only, at most 50, normalised); a bad value in a `set_policy` changes nothing, the other keys in it included.
API 30 also adds: `session.create {lineage_from}` (user path only; hands a conversation's place in the tree to the new session), `session.update {handover}` (user only), `daemon.policy|set_policy` keys `sub_sessions` (`off|ask|allow`), `sub_max` (0 = auto) and, read only, `sub_auto_max`, and `agent.presets[].outcomes` (`sub_stats::AgentStats`: `{agent, count, judged, done_share, median_minutes}`; `done_share` (done among judged outcomes) and `median_minutes` are null without a verdict or a known time; the field is null before any sub-session of that agent finished). `session.updated` rows carry `parent`, `depth`, `report` and, while a view switch is under way, `switching`.
`daemon.info` reports an `api` feature level (`kelpie_proto::API_LEVEL`); an app built for a
higher level offers to restart an older daemon still running from a previous version.
Events: `session.updated` (coalesced, 250 ms), `session.turn` (API 9: `{session, event, transcript_path?, agent_session_id?}`, from every agent hook and when a session leaves `working`; built by the daemon from the hook payload, so no program can publish one — the app reads a session's usage on it, see "Context, tokens and cost"), `session.closed`, `session.resync`, `session.clipboard`, `meta.updated`, `notes.changed` (API 13: `{path, notes}`, a worktree's whole list), `owed.changed` (API 47: `{project, owed}`, a project's whole list, to the user's connections only), `automation.ran` (API 15 adds `dry_run` and `note`), `automation.changed`, `run.updated`, `mobile.pair_request` (API 22 adds `fingerprint`, `want`, `address`), `mobile.device_changed` and `mobile.lockout` (API 22: a phone was added, changed or removed; too many failed attempts, `{reason, address?}`), `daemon.unresponsive` (API 17: `{seconds}`, the event loop has been silent for 30 s; sent by the watchdog, delivered when the loop runs again), `chat.resolved` (API 17: `{handle, id, request_id, by, dropped, answered_by, at}`, to the clients attached to a chat when a request of its agent is answered; see "Phone protocol (v2)"), `chat.queue` and `chat.turn_ready` (API 21: the chat's message queue and the offer of its next message to the window that queued it; see "Chat mode"), `sub.request` and `sub.request_done` (API 30, the user's only: a spawn waits for approval; `{id, decision}` once it is answered, timed out or cancelled), since API 12 `notify.event` and `scheduled.updated` (see "Notifications and limit actions"), and `page.open` (API 35: `{session_id, project_id, url, title}`, sent only to the connections that identified as the app at `auth` (`client: "app"`, `lib/agent-web-pages.ts`), which includes a user-token connection that says so without being the verified `Role::App`; never to sessions or to user-token scripts that do not say so).

## Session threading (daemon)

Per terminal session:
- **reader thread** — blocking PTY read (64 KiB) → `Session::ingest`: feed `alacritty_terminal`
  (the only VT parser in the system), append to a 1 MiB ring, fan out to subscribers.
  It never blocks on consumers.
- **writer thread** — owns the PTY master; input and resizes are serialised here, so a large
  paste can never deadlock against the reader (ConPTY requirement).
- **waiter thread** — waits for exit, closes the pseudoconsole, records the exit code.

Each subscriber has a 4 MiB unsent-byte budget. A slow view is marked stalled and told to
`resync`; the PTY keeps draining and the other sessions are unaffected.

Terminal queries (DA, DSR, OSC 10/11 colours) are answered by the daemon only while no
interactive view is attached; an attached xterm answers itself. The daemon answers colour
queries with the palette of the app's current theme (`daemon.set_theme`).

Windows: each session runs in its own Job Object (kill-on-close, owned by the daemon) so a
kill reaches the whole process tree; the daemon (started by the app in a new process group,
which Windows marks as ignoring Ctrl+C) clears that mark at start so sessions still get Ctrl+C; a modern `conpty.dll`/`OpenConsole.exe` is sideloaded
(see `third_party/conpty`). macOS and Linux: process groups (`killpg`) and a login shell (`$SHELL -l -c
exec …`) so agents see the user's PATH (GUI-launched apps do not inherit it).

## Attach semantics

`session.attach {handle, since_seq?}` replies (inline, under the session lock, so no output
can slip between the reply and the live stream) with one of:

| mode | when | client action |
|---|---|---|
| `delta` raw | `since_seq` still in the ring, ≤ 256 KiB behind, no resize since | append bytes |
| `reset` raw | whole stream ≤ 256 KiB and never resized | reset, write bytes |
| `reset` snapshot | otherwise | reset, write ANSI snapshot (scrollback ≤ 2000 lines, SGR, wide chars, cursor, modes, title) |

Raw replays may contain terminal queries, so the view suppresses its own replies while
writing them.

## UI rendering policy

- Only the active project's active tab is mounted. Hidden terminals are *parked*: daemon
  subscription dropped, xterm buffer kept, element moved to a hidden holder that stays in the
  document (detaching a live WebGL canvas costs Chromium 100–200 ms). The 6 most recently
  hidden views keep their WebGL context (creating one costs 100–400 ms); older ones drop it,
  since browsers cap live contexts at ~16. Re-showing is a delta replay of what was missed. At
  most 16 parked views are kept; older ones are rebuilt from a snapshot.
- Output reaches the webview through one binary `Channel` per visible terminal, coalesced
  every 4 ms (`daemon_client.rs`).
- Solid's fine-grained stores mean a status change on one session re-renders only its dot.
- The file watcher and git status only run for the active project; git commands are capped
  at 3 concurrent processes and debounced (300 ms).
- A browser pane nobody has seen for 5 s asks WebView2 for its low memory target (Windows,
  `webview_memory.rs`): hidden, or in the minimised main window. WebView2 trims its working set;
  shown again, the pane returns to the normal target at once. The delay spares a pane that a menu
  or dialog covers for a moment. The app's own view (terminals, chat) keeps the normal target: a
  window that ran for about a day with it trimmed while minimised showed stale text in its panes.
- Every live chunk of output carries its stream offset; terminal and chat panes apply one only
  where it continues what they have, and attach again on a gap (`stream-continuity.ts`).

## Agent status

Priority: agent hooks → bell → prompt on screen → output activity.
- Claude Code: launched with `--settings <kelpie hooks file>` (and `--session-id`, see above);
  every hook runs `kelpied hook claude`, which reports the event (and the Claude session id,
  which changes on `/clear`) over the socket. The same file sets the status line to
  `kelpied hook claude-status`, which keeps the plan limits and shows the person's own status line
  (see "Plan usage sources").
  Its generated settings use compare-before-write and atomic replacement, so concurrent
  launches never expose truncated JSON to a newly-starting agent.
- Codex: `-c notify=[kelpied, hook, codex]` (turn completion + thread id). Codex also runs
  unsaved background threads of its own that notify too; `kelpied hook` keeps a thread id only
  when Codex saved that thread (`$CODEX_HOME/sessions/YYYY/MM/DD/rollout-…-<id>.jsonl`, the day
  read from the UUIDv7 id), so a restart resumes the conversation, not a helper thread.
- Others: output activity (≥ 1.5 s of output after the echo window = working) and BEL.
- Any terminal session (agents without hooks above all — Codex approvals, Gemini, Aider,
  OpenCode — and shells): once output has been quiet 700 ms and the screen changed since the
  last look, `choices::detect` reads its last 14 lines for a prompt waiting at the cursor
  (a numbered menu starting at 1 with a marker or a question above it, `(y/n)` / `[Y/n]`,
  `(Y)es/(N)o`, `Yes (y)`…). Found → `waiting` until input or new output; `waiting_since`
  (wall-clock ms) is kept while it waits. `session.read` returns the prompt (`keys`,
  `question`, `line` = needs Enter). `session.answer {handle, waiting_since, data|key, enter}`
  types only while the session still waits on that same prompt, text through `typed_text`,
  Enter as a separate write; programs in a session may not call it. The app hides quick
  answers on daemons below API 7.

States: `working`, `waiting` (needs you), `idle` (+ `unread` after ≥ 3 s of work while not
visible), `exited`. What a status change turns into (inbox entry, desktop notification, phone
message) is decided by the daemon: see "Notifications and limit actions".

## Notifications and limit actions

One source decides "this is worth telling the user" (`notify.rs`, API 12). The ticker hands every
changed session to `Notifier::observe`, which compares it with the previous state of that session
(seeded when a session is created or restored, so a first sighting is not an event):

| Event (`notify.event.kind`) | When | Inbox kind |
|---|---|---|
| `waiting` | working → waiting | waiting |
| `finished` | working → idle | finished |
| `error` | a turn or process newly failed, whatever it was doing (once) | error |
| `automation` | an automation run started or failed to start | automation / error |
| `approval` | a run task began waiting for approval | waiting |
| `cost` | the app reports a session over its cost cap (`notify.report`; only the app reads usage) | cost (the app adds it itself) |

The app no longer classifies anything from API 12 on: it shows `notify.event` in its inbox and as a
desktop notification, worded in the interface language (`lib/notify-events.ts`). Against an older
daemon it keeps the old window-side rule (`store.legacyNotify()`), so notifications still work.

**What is in front of the user is not an event.** The app reports its window with `ui.focus
{focused, visible: [session ids]}` (per connection; dropped when the connection ends, so a closed
window shows nothing). A status event for a session that a focused window shows is neither broadcast
nor sent to the phone; automation and approval events are never suppressed. A computer idle for 5 minutes
is not being looked at, whatever the window shows. The desktop and the phone therefore agree by
construction.

**Destinations** (`notify/destinations.rs`). Each channel that is on and each phone with alerts on has its own bounded queue (32), thread and outbox, started by its first message and ended with it, so one that hangs delays nothing else. `Notifier::active` counts subscribed phones too; with no destination there is no thread, socket or timer. The classifier's thread only hands the message over (`Notifier::send`, under a millisecond), and the rest happens on the destination's thread.

**Outbox** (`notify/outbox.rs`, `<data>/notify-outbox/`, written atomically, at most 50 entries, an older daemon ignores the folder). Before every attempt each entry is looked at again: a wait the person answered goes without a word, and an approval is asked of the run. Failures on the way there (name, route, connection or TLS, and a timeout in resolving or connecting, each with 5 s of its own), 5xx and 429 retry after 1, 2, 4, 8, 16, 32, then 60 s with full jitter, and at least `Retry-After`; other 4xx do not retry. A send that ended without a word (any other timeout, a connection cut) may have reached the receiver, which acts on each one: a channel gets it twice at most, the second at least 3 s later, what it did before the outbox, and then it is dropped and counted; a phone goes on, since its tries take each other's place. A webhook's 5xx other than 502 and 503 counts the same: a flow can act and then fail. An entry goes at 10 minutes, unless it says someone still waits. After a real outage (three failures in a row, or what is ready a minute old) several entries leave as one message ("N sessions need you, and M more updates"), and one failed attempt merges nothing. A webhook's `event` carries `id`, the same on every try, and for a message that stands for several, `status` `needs_you` when someone waits, `failed` when something in it failed, else `summary`. At load L1 a phone's entries about what wants no answer (finished, automation, cost) wait 1 s to leave with the others, from L2 5 s; needs-you, failed and approval are never held, and a channel's messages never are, so each keeps its title, text and link. A channel's entry holds its redacted text until it is sent; a phone's holds none. A file it cannot use is moved aside; one it cannot read is not written over.

**Web Push** (`notify/web_push.rs`, API 24). The daemon is its own application server: no server of ours, no Apple or Google account. `push_info` makes the VAPID key on first need, kept with `kelpie_proto::secret_*` (`mobile-push-vapid`; a reset makes a new one; a failed read is an error and makes none), and `hello` carries its public half on a connection that may have alerts. `push_sub {endpoint, p256dh, auth, lang}` stores the subscription on the device record with its own HMAC, and `auth` in the credential store (`mobile-push-auth-<device>`). An alert is `{web_push: 8030, notification: {title: "Kelpie", body, navigate, tag}}`: Declarative Web Push, which iOS 18.4 and later shows by itself and `sw.ts` shows elsewhere. `body` is a fixed sentence per kind (EN or VI from `lang`), `navigate` is `<page origin>/#s=<session id>` (with `&a=1` when someone was waited for: a tap then says when that is over), the origin being the one the page named in `push_sub`, refused unless it is the `Origin` of the connection it came over (which the route has checked against `Host`, and which on a TLS listener the browser has checked against the certificate) and kept under the record's HMAC, since that is where the phone's pairing is. A name counts as well as an address, so a certificate of the person's own works. A subscription from before this has none and uses the running address, and waits rather than naming this network's address while Tailscale mode is on with its origin not back. `tag` and `Topic` name the kind, the session and the wait, so only the same thing replaces itself; a summary and a test alert are each their own, and nothing else from a session is ever an input to it. It is encrypted to the subscription (RFC 8291, `aes128gcm`) and signed (RFC 8292: `aud` the endpoint's origin, 12 h, `sub` the project's address, no person's), and sent with `TTL: 600`, `Urgency: high` for what waits or failed, and `Topic`. The RustCrypto crates do this, since the `web-push` crate needs OpenSSL through `ece`.

The endpoint comes from a phone and the daemon POSTs to it, so it is held to a closed list: `https`, no port, no login, `fcm.googleapis.com`, `*.push.apple.com`, `*.push.services.mozilla.com`, `*.notify.windows.com` (the last two from the browsers' documentation, not yet seen from a real phone), no redirects. It is checked when it arrives and again before every request, and no error says it back. Only with `KELPIE_E2E` set may `KELPIE_PUSH_TEST_BASE` name one loopback address besides. A 404 or 410 ends the subscription; a revoke, reset, expiry or the kill switch ends it before returning, with its secret and what it had left to send; phone access off stops sending and keeps it for when access is back. The browser's side is looked at every time the app opens, and renewed with no tap once permission is given. A failed read of `notify.json`, the device store or its key deletes no outbox file at the start. A phone may change its subscription 10 times a minute.

**Each phone's choices** (API 37). `push_prefs {kinds, quiet}` (read permission, secure transport, like `push_sub`) sets which alerts this phone wants: `kinds` is a subset of `needs_you`, `approval`, `failed`, `done`, `automation`, `cost`, or null for whatever the computer sends, and `quiet` is `{from: "HH:MM", to: "HH:MM", tz_min, needs_you_through}` or null. `tz_min` is the phone's offset east of UTC (−840 to 840), and anything else is `bad_request`. The reply carries the stored `prefs`. They are kept as `alerts` on the device record, unsealed and outside every HMAC, because they can only narrow what the computer sends: a well-formed edit of the file at worst changes which alerts arrive, and an older daemon ignores the field and sends everything. A value of the wrong type stops the device store from loading, as one in `push` or `lock` does, so phone access stays off until it is fixed or reset. A phone may change its choices 30 times a minute (`rate_limited` past that); saying again what the computer already has costs no write and is never refused. They outlive turning alerts off and on and go with the record. The hello's `push` adds `prefs` and `events` (the kinds the `Events` switches send at all, so the phone greys out the rest), and `mobile.status` lists `alerts` on each device. `Notifier::send` filters before enqueueing, so a skipped event never reaches the phone's outbox or a summary: a phone is left out when its `kinds` exclude the event, or when the time there (UTC plus `tz_min`) is inside its quiet hours (`from` after `to` spans midnight; equal times are no window). The choices are applied when an alert is queued, not when it is sent, so one queued just before quiet hours start (held back for load, or retried as the push service asks) may still arrive during them. Quiet hours hold every alert unless `needs_you_through` lets "needs you" through; a test alert ignores the choices. The phone sends its choices again whenever a hello's `tz_min` differs from its own offset now (daylight saving, travel).

A computer that is asleep sends nothing, and a computer that lost contact cannot say so: that needs someone else's server, and stays deferred. Real delivery to phones is not yet measured.

**Channels** (Settings → Notifications → *Off this computer*, all through the app's connection,
user-only): ntfy (server, a random 128-bit topic made when ntfy is first switched on, optional access
token; the message goes as JSON to the server's root, so the topic is never in an address), Telegram
(bot token, chat id; `sendMessage`) and a webhook (JSON `{source, title, text, event}`). Their secrets
(topic, tokens, webhook address) are kept with `kelpie_proto::secret_*` under the service
`Kelpie (<endpoint>)` — a daemon with its own `KELPIE_ENDPOINT` (every dev and test daemon) has its own
service and never reads or writes the installed app's entries; `notify.json` holds only what is safe to
read, and `notify.get` says whether each secret is set, never its value (the topic only with
`reveal_topic`). Nothing runs until a channel is switched on: no thread, socket or timer (the sending
thread starts with the first message; approvals from Telegram, which the person turns on, add one polling thread, below). Send errors say what failed (`HTTP 500`, `timed out`…), never
where; request addresses are not logged (the daemon's log filter keeps the HTTP client at `warn`, whatever
`KELPIE_LOG` says: its trace output contains the request path, a Telegram bot token among it). What is dropped
(a full queue, an outbox past its limit, an entry too old, one tried twice with no answer) is counted and shown in the
settings. A cost-cap report has its own 30 s allowance (it arrives seconds after the turn's message). An ntfy
access token is refused for an `http://` server on another computer. Filters: per-event switches (needs-you, done, failed,
automation, approval, cost cap), a finished turn must last N s (default 30), *only while the window is
not focused or the computer is idle* (idle: no keyboard or mouse for 5 min: the system's clock on Windows, elsewhere the window's own report of its last key or pointer use in `ui.focus`), and one
message per session per 30 s. The Telegram address can be pointed at a loopback fake only when
`KELPIE_E2E` is set.

**Payload.** Project, session label, status, turn length; every text passes `redact`. The end of the
screen is included only when switched on (a warning is shown), last 14 lines, 1000 characters, redacted.
The phone link is `<phone address>/#s=<session id>` while phone access is on and *Include a link to the
phone page* is (default on; the link holds this computer's LAN address and goes to the chosen server): no pairing code and no
token, so it opens only on a device that is already paired (the phone page strips the fragment).

**Telegram's choices** (`notify::TelegramMode`, `notify/telegram_poll.rs`, API 26). `telegram.mode` is `alert` (what it sent before
there was a choice: the link only with *Include a link*), `alert_link` (the default when switched on from now on: the link
`running_url` + `#s=`, the Tailscale origin when there is one, whatever *Include a link* says) or `approve_low`. A `notify.json`
without the field reads as `alert`, and so does a `notify.set` from an app below API 26 (its `telegram` has no `mode`): a link the
person had chosen goes, and approvals end, which fails safe. `disable_web_page_preview` stays on, so Telegram does not fetch the link, but it sees it.
- **Turning approvals on.** `notify.set` cannot: it refuses `approve_low` unless it is on already, and keeps `user_id` and `user_name`
  from what it holds whatever the app sends. `notify.telegram_bind` (`auth::APP_ONLY`, then the person passes `user_presence`, then
  Telegram must be on with a bot token) returns a 12-character code for five minutes. The first `/bind <code>` the bot gets in that time
  **in the configured chat** (any chat while none is set; `@name` matches the chat's username) stores the sender's `user_id`, its
  `@username` or first name as `user_name` (shown next to the id, and in the audit entry), and that chat's number as `chat_id`, and sets
  `approve_low`. A `/bind` from another chat, or from a group's anonymous admin (`sender_chat`, or the account 1087968824), is refused
  with a reply and binds nothing; so is a code that was used or ran out. Those replies go at most once a minute to each chat, off the
  polling thread, at most four at once; the last of the four is kept for the configured chat, which the 64-chat cap does not hold
  either, and a reply left out does not count towards the minute. `/bind@<bot>` counts only for this bot's own username (`getMe`,
  for the token held now); a command for another bot is ignored. Five wrong
  codes from the configured chat end the binding; other chats' do not count. A `notify.set` with `end_binding: true` (the page sends it
  when the person picks another mode), one that switches Telegram off or names another chat, and a new bot token end a binding under way
  (`notify.telegram` `bind_cancelled`); any other save leaves it waiting. A correct code is saved only if, under the same lock as the
  settings' writer, Telegram is still on with the same chat and mode and the binding was not cancelled, renewed or killed meanwhile;
  otherwise, as when the file cannot be written, the chat is told nothing was bound and the app hears `bind_failed`.
- **Turning them off.** Another mode, Telegram off, another chat id or bot token, `notify.clear`, and the kill switch (`mobile.revoke_all`,
  `mobile.disable`, `mobile.reset`) set `alert_link` and forget the account, saved. Every nonce is burnt and the sent messages lose
  their buttons (`editMessageText`). A `401` or `404` from `getUpdates`, a token Telegram rejects, does the same and says so. A press
  taken before that answers nothing after it: approvals are looked at again right before the answer is written, after any wait for the
  request.
- **Polling.** One thread (`kelpie-telegram`) long-polls `getUpdates` (25 s, its own agent with a 35 s limit, at most 20 updates) only
  while approvals are on or a binding waits: in `alert` and `alert_link` there is no thread and no request of its own. Every poll asks for
  `message` and `callback_query`: Telegram keeps only what the last poll asked for, so a `/bind` sent while presses alone were asked for
  would never arrive. A `/bind` sent while nothing polls waits at Telegram, and the next poll answers it (no code waiting, or a wrong code
  when a new one is open). The bot's username is asked once per token (`getMe`), and forgotten when the token changes. A poll that returns nothing in under a second waits out
  the second. A note on a press of a button no longer valid is sent off the polling thread. Outbound only, no listener. The offset is kept in memory. Errors back off with full jitter from
  1 s to 60 s; a `409` (a webhook, or another poller) is shown once with what to do.
- **Buttons.** Only for a needs-you message about a request the daemon labels `low` (`mobile::risk`) that changes no file, shown whole
  (at most 2000 characters, no hidden marks), with a one-time yes known to be one: in a terminal, the one open request a hook reported,
  shown whole on one line of the menu's own dialog, between its `… command` header and its question, alone or followed, from the next
  line, by the hook's own `description` (`choices::menu_shows_command`; whitespace collapsed, anything more or less refuses). A command
  of more than one line, in the request or in the dialog, gets no buttons: a wrapped line cannot be told from a line break, which the
  shell runs as a second command. The window must hold one header, left of every line under it, and a description that could be the
  command's next line (a character a shell acts on, or a first word that is not plain letters or names a program the risk table knows)
  matches nothing. Then a permission menu with one
  plain *Yes* and one plain *No*
  (`choices::one_time_answers`); in a chat, the one open request, for which the daemon writes the dialect's own one-time yes and no
  (Claude's `can_use_tool` repeating its input when that was at most 16 KiB, Codex's command approvals in both versions, ACP's one
  `allow_once` and its `reject_once`), each of which `ChatSession::answer` must take as a one-shot answer to that very request. A file
  edit, write, patch, move or delete (`risk::changes_files`: Claude's Edit, Write, MultiEdit and NotebookEdit, Codex's
  `applyPatchApproval`, ACP's edit, move and delete kinds) shows only its path, so it gets the alert and the link however it is
  labelled. `unknown`, `medium` and `dangerous` get the alert and the link. `callback_data` is `a:` or `d:`
  and a 128-bit nonce, in memory only, bound to its message, single use, gone after five minutes, when the request is answered
  elsewhere (looked at before each poll) and with a restart. At most six approvals a minute; past that, messages go without buttons.
- **A press.** Counted only from the bound `user_id` in the bound `chat_id`; any other is dropped, and the count goes to the audit log
  once a minute (`telegram_ignored`). It answers through `Session::answer_by` with `waiting_since` or `ChatSession::answer`, as
  `By {id: "telegram", name: "Telegram"}`, after checking the request is still the one it was sent for: the first answer wins, and a
  late press is told who answered (*on the computer*, *from Telegram* or *on a paired phone*: never a phone's name). `chat.resolved`
  and the log's `kelpie_answer` say `by: "telegram"`. Every approval, denial and refused press is in the phones' audit log as device
  `telegram`, with the command as a length and a hash; presses of buttons that are no longer valid are counted and noted once a
  minute, like strangers'. The app hears `notify.telegram` `{change}` (`bound`, `bind_expired`, `bind_failed`, `bind_cancelled`, `off`,
  `error`) and reads `telegram` in `notify.get`.

**Continue at reset.** Claude Code's `StopFailure` hook with error `rate_limit` marks the session
`limited` (a `limited` field of `session.list`, cleared when the agent works again). A Claude chat is
marked when a turn that printed the `assistant` line with `error: rate_limit` ends in a failed `result`
(`chat.rs`), and cleared when any message is written to it; other agents report no structured limit, so
they never show the banner. With `daemon.set_policy {auto_continue}` on (the default, saved in
`policy.json`) the daemon sets the timer itself at that moment, `source: message`: the reset is the
chat's `rate_limit_event` `resetsAt` when one refused the request, else the time the message names
(`limit_reset.rs`: "resets 3:20am", "resets 6pm", "resets Nov 26, 12pm", read in local time, refused past
or more than 8 days ahead; a clock time passed within the hour gives none; a remote session's text is not
read). With none, the app may fill it in once from the usage meter (`source: meter-auto`, refused while the
setting is off). Automatic timers give way to the person: a Cancel (`session.cancel_scheduled`) is remembered
for that stop (session, generation, turn), so neither source sets it again, an automatic time never
replaces a timer the stop already has, and turning the setting off drops the automatic ones. A chat's timer is
`{generation: run of the process, agent_session_id: Claude's session_id, turn: messages written}` and fires
through the chat's queue (`ChatSession::continue_if_limited`: same run, conversation and turn, nothing
queued, still limited). The pane shows a banner with *Continue at reset*,
*Switch account…* and *Hand off to…*. The reset time comes only from the usage meter (a full window's
`resets_at`, read for the session's own account) or is typed in and confirmed by the user;
`session.schedule_continue {handle, at, source: meter|confirmed}` stores `{session, generation,
agent_session_id, turn}` (`scheduled_input.rs`, written to `scheduled.json`). When it fires (30 s after the
reset, shortened for tests) `Session::continue_if_limited` checks under the session's lock — same run of
the process (generation), same conversation, same turn, still failed by the limit, idle, and **nothing typed
since the failed turn began** (a draft typed while the agent worked would be submitted with the text; the
Enter that sent the turn's prompt is the last keystroke allowed; answers to a permission prompt or question move the mark up, since they went to the dialog) — and only then types `continue` and, as a
separate write, Enter, which is dropped if anything was typed in between. Focus, mouse and query-reply
sequences from the terminal view are not typing. A refused timer marks the limit dead until the next genuine turn begins, so a bare report of it from a
program cannot re-arm it; once the agent has sent a report with the session token, reports without one are
ignored (until then the hook path stays open to agents that strip the token). Otherwise the timer is dropped and
`scheduled.updated {result: cancelled, reason}` gives the app an inbox note; closing or restarting the
session cancels its timer at once. No process outlives its daemon, so timers found in `scheduled.json` at
start can never fire: `session.scheduled` returns `{timers, lost}` and reports each lost one once, which
the app turns into an inbox note; the app replaces its timer list with `timers` on every load. A timer set for a session that is not limited, or for a time that has passed, is refused.

**Switch account.** `account_transcript` (Rust core) copies the conversation into the target account's
home (Claude `projects/<folder>/<id>.jsonl` and its sub-agents; Codex the dated `rollout-…-<id>.jsonl`),
an older copy of the same conversation in the target (the start of the file, left by an earlier switch) is
replaced, a newer or different one never; it refuses (with the reason, before anything is stopped) for other agents, the same
account, a home Kelpie did not create, an account that is not signed in, a different conversation under
that id in the target, more than 1 GB, or more than 2000 files. The app then stops the agent and calls
`session.set_env_restart {handle, env: {CLAUDE_CONFIG_DIR|CODEX_HOME}}`, which sets only that variable on
a stopped terminal session and restarts it on the same conversation (undone if the restart fails).

## Phone protocol (v2)

The phone page is a client of the daemon's phone server (`mobile.rs`), not of the RPC pipe: a connection
(`/link`, kelpie-link binary messages carrying the JSON messages below; see "Phone link") is registered as a daemon client
through an adapter and may use only the verbs below. `session.update`, `session.attach`, closing, phone settings and the
other admin methods are not verbs, so naming them reaches nothing.

The internal adapter is explicitly registered as a trusted user client; the phone itself
still has only the closed verb table below. Each server generation owns a sticky shutdown
signal shared by the listener, accepted HTTP/TLS connections and upgraded WebSockets,
including authentication. Disabling access revokes current permissions and cancels that
generation's connections; enabling it again cannot revive an old socket. Paired device
records remain available for a new connection, and a phone that was connected keeps its pairing and connects again when it can.
Turning access off is therefore not how to cut a phone off: `mobile.enable` stays open to any holder of the user token (audited,
`phone_access_on`), and every paired phone then has its access back with no prompt. `mobile.revoke` and `mobile.revoke_all` remove it.

- **Verb table** (`mobile/verbs.rs`, closed; least permission each): `list`, `hb`, `ack`, `sub`, `unsub`, `history` (API 64), `chat_sub`, and
  `push_info`, `push_sub`, `push_unsub`, `push_prefs`, `push_test` (refused `insecure` where `transport_cap` would not let a page type), and
  `lock_challenge`, `lock_enrol`, `lock_unlock`, `lock_now`, `lock_touch`, `lock_ask`, `lock_ask_cancel` (API 61), `pr_get` (API 49) need
  *read*; `input`, `key`, `answer`, `chat_answer`, `chat_send`, `chat_cancel`, `chat_stop`, `chat_resume`, `new_options`, `new_session`, `files` (API 66), `manage` (API 66), `boost {id, boost: 30m|1h|2h|turn|off, replace?}` (API 52) need *write*; `pr_challenge`, `pr_merge` (API 49) need *control*, as a pane's takeover and the screen do (see "Merging a pull request" below);
  anything else is `unknown_verb`. The
  permission is read from the device's record on every message, so a revoked or downgraded device is
  cut off at once, and the lock is checked before anything else (see "App lock"). A request may carry `req` (echoed in its `ack` or `error {code, reason?, message}`)
  and, for write verbs, the `epoch` it was made under (refused as `epoch` after a daemon restart).
- **Addressing and epoch**: sessions are addressed by `spec.id`. Handles restart at 1 and are reassigned
  by a restart, so a write by handle could land in another session. `hello {v: 2, api, daemon_epoch, rev,
  device, sessions, projects, locked, lock, ts, push}` (`device.control` and `ts` from API 36, see "Permissions"; `push.prefs` and `push.events` from API 37, see "Each phone's choices"); `daemon_epoch` is random per daemon start, and a phone that sees it
  change drops every position and frame number it holds and re-resolves its ids.
- **The list is pushed**: the connection's adapter turns `session.updated|closed` events into a wake-up;
  it then rebuilds the list and sends `sessions {rev, sessions, projects}` only if it changed. Nothing
  polls. The adapter never blocks on the socket for events (only for chat lines, below) and a socket
  that takes 10 s to accept a message is cut (`slow_consumer`, see "Bad networks and busy machines").
- **Live keyboard** (`app/phone/src/live-keys.ts`, API 65): the phone compares its field's text before and after each edit and sends the difference as
  Backspaces and text, so input methods that rewrite a word work. `input` with `live: true` carries a letter or a few (at most 64 bytes); the audit
  log gets one line a minute for them (what is typed on the screen is never in it), and no hash of a text under 16 bytes, which would give the letter away. One request is under way at a time, and
  keys (`key`, `sc_input`) go on the same link as the text, never peer to peer, so that their order holds.
- **A start in a worktree** (`new_session {worktree: true}`, API 66): the daemon makes the worktree as for a sub-session (`create_worktree`, branch `kelpie/phone-<prompt>-<tag>`) after the start was checked, and takes it back when the session does not start.
- **Managing sessions** (`mobile/manage.rs` for who may, `daemon/manage.rs` for what is done, API 66): `manage {op, id?}` with `rename`, `stop`, `restart`, `close`, `setting` (a chat's model, effort or mode: Claude's control request, ACP's own method, or for Codex a logged `kelpie_setting` line that its next `turn/start` carries), `turns`, `turn`, `turn_diff`, `undo`, `procs`,
  `kill`, `open_page` for one session, and `usage`, `autos`, `auto_run`, `auto_enable`, `autos_pause` for the computer. It needs *write* and goes through the code the window's own calls use, so their guards hold: a process is
  stopped by its identity, an undo names its files and asks (`applied: false`) about those that changed since, and a command nobody approved in the app does not run. An automation's environment, folder and command are never
  sent. `accounts`, `account_use`, `account_switch`, `chat_resume` and `fork` belong to the window, which keeps the accounts and builds a chat's command: the daemon asks the app that provides `browser` (`phone.ask`, 60 s) and
  `lib/phone-ask.ts` answers with the window's own functions. Every op that changes something is audited (`manage`); the work is done off the connection's task and answered on the bulk lane.
- **A local page on the phone** (`mobile/preview.rs`, `manage {op: preview, port}`): a listener of its own per phone and port, on the addresses the phone server has and with its certificate, so the page has another origin than the
  phone app and reaches none of its storage. The link carries a secret (`/__kelpie/<secret>/<path>`) that is traded for an HttpOnly cookie, and nothing is passed on without that cookie. `Host`, `Origin`, `Referer` and the program's redirects are rewritten to
  and from `localhost:<port>`, which development servers check; a WebSocket passes through. It connects to loopback only. At most 8 are open, and each ends after 30 minutes without use, when the phone loses *write*, or when phone access stops. Over the relay the answer is `no_way`.
- **Messages with no connection** (`app/phone/src/chat-send.ts`): a message sent while the link is down is kept on the phone as `waiting` and sent by the same `cid` once the session is live again, so the daemon takes it once. One that the
  session would now take for something else is held with its reason.
- **Android's Share sheet**: the manifest's `share_target` posts to `/share`, which the service worker takes itself (it never reaches the network) and keeps in the cache `kelpie-shared` until a session is chosen.
- **Another machine's files** (`mobile/far_files.rs`): the same `files` verb over the session's own SSH host, with the desktop's SFTP pool for files and its Git scripts over `ssh` for the repository. There is no trash, so a delete needs `forever: true`.
- **A project's files** (`mobile/files.rs`, API 66): `files {id, op}` with `list`, `find`, `resolve`, `read`, `write`, `create`, `rename`, `delete`, `import`, and for Git `changes`, `diff`, `stage`, `unstage`,
  `discard`, `commit`, `remote`, `branches`, `switch`. All of it needs *write*, and *write* gives all of it: a phone that types has a shell. The root is the session's Git top level, or its folder; paths inside it are told
  relative to it, any other whole. There is no list of secret names and no wall around the project (the person is responsible for the phone); network and device paths are refused, since opening one signs in to its host.
  A file comes in pieces of at most 384 KB on the bulk lane, each asked for by the phone, and is refused as `changed` when its time moved between two of them. `write` carries the time of the file that was read, is refused as `changed`
  when it differs (unless `force`), and replaces the file atomically (`kelpie_proto::durable`). The phone edits only strict UTF-8 and puts back each line's own ending (`withEndings`). `delete` and the untracked files of a
  `discard` go to the system's trash. The first piece of each file read and every change are audited (`file`). The disk is read off the connection's task. Looking runs git without hooks, external diffs or text
  conversion (`checkpoints::git_raw`); acting (`run_git`) runs it as the window does, with the person's hooks and signing, no prompt and a time limit (a commit 10 minutes, the network 3).
  Pictures, films and sounds are shown from `blob:` addresses, which the page's policy allows for `img-src` and `media-src` only; pdf.js is a chunk of its own that
  the service worker does not keep in advance. `photo` with a `name` takes any file for the agent (25 MB) and keeps it beside the pictures under `file-<uuid>-<name>`.
- **The computer's clipboard** (API 65): `sc_copied {sc}` needs `control` and the phone's own live screen; the app reads the clipboard's text once (`screen.copied`), the daemon cuts
  it to 20,000 characters, and nothing of it is logged. A clipboard marked `ExcludeClipboardContentFromMonitorProcessing` (Windows) is refused. The phone copies it on a second tap, since a
  browser gives its clipboard only to a tap.
- **Pictures for an agent** (`mobile/photo.rs`, API 65): `photo {id, op: "chunk", pid, seq, data, last}` needs `write`; a JPEG or PNG by its first bytes, at most
  6 MB in pieces of 256 KiB, kept under a name made here in `phone-photos` for 14 days and answered with its path. The daemon types nothing and never opens it.
- **A sub-session's report**: rows of `list` carry `reported` (`needs_user`, `blocked`…), which the phone groups as the desktop does.
- **Text from before the screen** (`mobile/history.rs`, API 64): `history {id, above, skip}` names the place by the first lines the phone holds (at
  most 16) and how many lines it has from there on; the answer is `{source: "rows", rows, more}`, up to 200 lines above that place from the
  terminal's own scrollback, nearest match first since more may have been printed. With none there (the alternate screen keeps no scrollback), it is `{source:
  "conversation", entries: [{kind: user|assistant|tool, text}], before}` from the transcript of the session's own conversation, found by
  `Daemon::conversation_file` as the token ledger finds it and only by a known conversation id; `history {id, before}` goes on from that byte. `{source:
  "none"}` otherwise. A phone never names a path, thinking and tool output are never sent, a page stays under 44 KiB, and one request reads at
  most 8 MiB of the file, off the async threads.
- **Screens are state, not a stream** (`mobile/sync.rs`): `sub {id, height?, have_rev?, focus?}` follows a terminal
  session. One task per followed session, shared by all its phones, waits on the session's `watch` (bumped
  by `ingest`, a resize, and a tick that changes the prompt or the wait) and, at most once per 100 ms,
  takes `Session::screen_view` (the last 200 logical lines, cursor, prompt, `waiting_since`, title) under
  the session lock and hashes its rows; it ends with its last follower, and a session nobody follows costs
  nothing. A task per phone and session diffs the latest render against the rows it last sent that device,
  outside the lock. Frames: `screen {id, rev, base, shift, rows: [[index, text]], height, cursor, prompt,
  waiting_since, title}`: scroll the phone's lines up by `shift`, resize to `height` (the phone's own, the
  last rows of the render), replace the rows named. `base` is the frame it follows (`null`: the whole
  view). `base` is the last frame the phone *acknowledged* (`ack {id, rev}`), not the last one sent, and
  the frame says everything that changed since it; a phone keeps the screens from `base` on and drops
  older ones when a frame names a later `base` (a whole frame lets nothing go: the daemon may have heard only an earlier
  acknowledgement; at most 8 screens are held, the first to arrive going first, twice what the daemon may send past what it has heard). At most 4 frames / 128 KiB wait for an acknowledgement per
  (device, session): then nothing is sent until one arrives, and what goes next is the latest state, after
  the acknowledged frame. Until the first acknowledgement frames are whole. A frame is reserved a place in the
  connection's bulk lane (4) before the state is read, so a slow socket gets the latest state, never a
  queue of old ones. A session whose frames average over 8 KiB (a full-screen redraw, a flood of output) is
  followed at five frames a second. Frames carry `server_ts` and the load `level`. Rows are cut to 300
  characters and, together, to 56 KiB, so a frame stays under 64 KiB.
- **Resume**: what was last sent is kept per (device, session) for 5 minutes after the connection
  ends. `sub` with the `have_rev` the phone holds (`rev` is read too) carries on from it when it is the last
  frame the daemon had acknowledged (the new connection takes the slot over, the old one's task ends),
  anything else gets a whole first frame. The cache keeps at most 64 KiB per (device, session), 20 sessions
  per device, 8 devices and 16 MiB together (least recently used first), drops everything nobody follows when L3 is caused by memory (not when it is CPU or lag),
  and forgets after 5 minutes; this is what makes a relay↔direct
  migration or a flaky connection cheap. A device has one connection: a newer one closes the older with
  4409 (the page then waits until it is looked at again). Close codes: 4401 the device was removed, always after the sealed
  message `{type: "revoked"}` (see "Phone link": only that message makes a phone forget its pairing); 4408 connect again, the device stays
  paired (its permission changed, phone access was turned off, the connection fell behind the daemon's events and may have
  missed a removal, which the next connect finds out, or it has been up for 24 h); 4409 replaced, also when the same key was paired
again: the record is one per key, and the browser that paired again uses the key it holds for that computer, so nothing still using the old
record (another tab) is told to forget a pairing that stands. A close frame that cannot leave
  within 5 s is given up on. Rows are compared by text.
- **Typing and answering** share one path with the desktop's quick answer (`Session::answer`,
  `Session::type_message`): text goes through `typed_text` (control characters and with them a
  `\x1b[201~` paste break-out are dropped), several lines are one bracketed paste when the program asked
  for those, and Enter is a separate write 250 ms later (`ENTER_DELAY`: Codex takes an Enter within
  120 ms of input as a newline). The Enter is sent only if nothing was typed meanwhile and no new
  prompt came up (`Session::enter_if`); a phone's `input` reply waits for it, so that its next message
  starts after this Enter instead of merging with it. `input` is refused with `prompt` while a prompt is
  shown unless `force`; when the Enter was skipped the ack says `entered: false` (the text is on the
  prompt line, unsent).
  `answer {id, waiting_since, key | text, enter?}` is typed only while the session still waits on that
  prompt, checked and written under one lock. The page itself answers with `input` and `key`, which are credited to
  its device the same way (a later `answer` from another device is `stale` naming it, from the same one `dup`). A wait is answered once: `answered_wait` is set by `answer`
  and by any typing (the desktop's keys included: a hook's `waiting` outlives the key press), and cleared
  when the session stops waiting or a hook reports anything but `waiting` (a second prompt within one
  tick is a new wait). The daemon keeps the last 20 answered waits per session for 10 minutes, with who
  answered and when. The result of `answer` and `chat_answer` is `result`: `ok` (an `ack`), `stale` (somebody
  else answered it, or the prompt is gone or moved: `answered_by` and `at` when known), `dup` (this device
  answered it already, so a retry after a lost reply is harmless) or `refused`; `code` stays `stale`/`dup`/the
  refusal's own, `reason` is `not_waiting`, `moved` or `answered`.
- **Chat**: `chat_sub {id, since_seq?}` attaches as an observer (`ChatSession::observe`): it neither focuses
  the chat nor marks it read, and a chat may be asked for once a second per connection. The reply is
  small and the log follows as one output frame (nothing is encoded under the chat's lock). A
  connection has one budget for all the chat output it has not yet taken (4 MiB); while 256 KiB of it
  is waiting, a new `chat_sub` is refused as `busy` (so is one while other phones' logs are on their way:
  2 at L2, 1 at L3), so a client that does not read cannot make the daemon queue logs; the phone is sent
  `chat_resync {id}` when there is room, as its signal to ask again. The log after
  `since_seq` arrives as a delta when that is a line boundary still in the log; otherwise the last 2 000
  lines (2 MiB) behind the handshake answers the adapters need (`PINNED_IDS`, also those still in the
  log). Messages: `chat {id, mode: reset|delta|more|live, seq, lines}` (chunks of about 64 KiB, each
  saying where it ends; a longer line goes alone), `chat_resolved {id, request_id, by, dropped}`,
  `chat_resync {id}` (the daemon stopped feeding a phone that fell behind: ask again).
  (A line too long for one phone message once it is JSON-escaped, 1 MiB, arrives as a `kelpie_stderr` notice at the same place in
  the log.) `chat_answer {id, request_id, line}` answers a question the agent put to the person and nobody has
  answered: the daemon tracks only those from its output (Claude `control_request` `can_use_tool` and
  `elicitation`; JSON-RPC approvals, `requestUserInput`, `session/request_permission`, elicitation) and
  never the requests the client answers (hook callbacks, MCP messages, `fs/*`, `terminal/*`, tool calls). It
  accepts `line` only if it is exactly that request's answer in that dialect (a `control_response` with
  keys `type` and `response` only; a JSON-RPC response with `jsonrpc`, `id` and `result` or `error` only).
  What reaches the agent is the parsed line written again, so a phone cannot send another kind of
  message through this verb. Ids are compared as numbers (`7` and `7.0` are one id), the two dialects'
  never meet. Every line written to a chat agent, the desktop's too, is checked for being an answer: the
  first answer to a request wins, a second is dropped (`stale` for a phone), and every attached client
  gets `chat.resolved {handle, id, request_id, by, dropped, answered_by, at}` (API 17): `by` is who answered first
  (`phone` or `desktop`); `dropped` means this event is about an answer that lost, so a chat view whose
  user clicked it shows what the agent got instead. The sets of answered and pending requests are per
  process run and forget the oldest first.
- **Sending to a chat** (API 21; the queue itself is under "Chat mode"): `chat_send {id, cid, text}` queues a message of at most
  16 KiB (bytes); the reply is `ack {result: ok, qid, state: queued|sent, ahead}`, or `ack {result: dup, qid, state}` for a `cid`
  the chat remembers (10 minutes, per device; `state` is `queued`, `sent`, `cancelled` or `dropped`), or an `error` with one of
  `read_only`, `epoch`, `not_chat`, `no_session`, `exited`, `switching`, `empty`, `too_long`, `rate_limited` (one a second per
  device, bursts of three), `queue_full` (20 in a chat, 5 from one device) and `command_needs_desktop` (a Codex `/command` or
  `!shell`, or an ACP `/new`, `/clear`, `/reset`: the desktop's client runs them). `chat_cancel {id, qid}` takes a message that still
  waits out of the queue, whoever queued it (`too_late` once it was offered to its builder or written); `chat_stop {id}` stops the turn
  (`result: noop` when nothing runs); `chat_resume {id}` ends the wait a stop asked for. The phone is told the queue as
  `chat_queue {id, items: [{qid, cid, by, mine, kind, text}], paused, held, in_flight, dropped?}`: the whole state each time, once
  after `chat_sub` and on every change. Revoking a device, or taking its write permission away, drops what it has waiting
  (`dropped` with the reason `revoked`); a turn already written runs on.
- **Starting a session** (API 38; `mobile/launch.rs`): the app resolves what its launchers would start and pushes it as the launch catalogue,
  `mobile.set_launch {projects: [{id, name, path}], agents: [{kind, label, args, env}]}` (a user-token method, through the generic `daemon_call`).
  It is built by `buildLaunchCatalogue` (`app/src/lib/phone-launch.ts`) from the app's projects without the remote (SSH) ones and from the
  launchers' agents without the hidden and the chat-only (ACP registry) ones, each agent with `profileLaunch`'s arguments and environment
  (profile arguments, permission mode or Yolo, profile and account environment). The app sends the whole catalogue on every connection and,
  debounced, after any change of those; the daemon replaces what it held, keeps it in memory only (profile environments can hold keys, so it is
  never written again and never logged) and refuses one over 500 projects, 64 agents, 64 arguments for an agent or 256 KiB, or with a project
  id, name or folder, or an agent kind or label, over its byte bound or holding a control character. A refused catalogue also clears the one
  held before it (which may hold settings the person has just changed, Yolo turned off for one): phones start nothing until the app sends one
  that is accepted, and the app shows the reason once as a toast. The app trims names and labels and leaves out entries that would be refused
  (`LAUNCH_LIMITS`, the same bounds) before it sends, so one odd project does not block the rest. A daemon that has not heard from the app
  since it started has none. `new_options` answers `{ready, projects: [{id, name}], agents: [{kind, label, skips}], why?}`: the projects in the
  catalogue's order (never a folder), the agents that are also installed (`agents::installed_presets`), `skips` read from their arguments as for
  sub-sessions (`subs::args_skip_permissions`), and `ready: false` with `why` while none was sent; after a refused one it is refused as
  `launch_refused`. It is held to a few a second per device (`rate_limited`). `new_session {project_id, kind, prompt?, cid}` starts the agent in
  the project's folder as the catalogue names it (as the desktop does; it is only checked to exist, never resolved, since agents key history and
  trust by the folder) with exactly the catalogue's `args` and `env`, nothing of the phone's but the prompt (through `typed_text`, at most
  `subs::MAX_TASK` characters; one that starts with `-` is typed, never passed where the agent would read it as an option), at 120 × 32, and
  answers `ack {result: ok, id}`. The checks that cost nothing come first, then the look on disk (installed, folder), then the device is checked
  again (phone access on, still paired, may type, not locked) and the start is planned again from the catalogue as it is then, whose `args` and
  `env` the session gets (a project or agent gone, or a folder that is not the one looked at, is refused as `launch_changed`), before the
  session is created. It is refused as `not_ready`, `launch_refused`, `no_project`, `no_agent`, `not_installed`, `no_folder`, `too_long`,
  `busy` (load L3), `rate_limited` (three at once, then one every 10 s per device; the token is spent once the cheap checks pass, by a start the
  look on disk refuses too, and given back only when a start that passed every check could not be created), `mobile_off`, `unpaired`,
  `launch_changed` or `not_started` (a plain sentence: the daemon's log gets the agent, the project and the system's error, never the command
  line), besides `read_only`, `epoch` and `locked`. A repeat of its `cid` within 10 minutes gets the first reply, marked `dup`, and starts
  nothing; a repeat that comes while the first is still running (over another connection, after a reconnect) waits for it up to 1 s (it holds
  up its connection's heartbeats meanwhile) and is otherwise refused as `in_progress`, not kept, which the phone asks again with the same `cid`;
  once told `in_progress`, the phone says a dropped link or a lost reply as "still starting it", never as something to start again. The start is
  audited as `session_new` ("{agent} in {project} (session {id})", never the prompt), and only then broadcast as
  `mobile.session_started {id, device, name, kind, project_id}`, which the app shows as a toast and an Activity entry with Show, and as a desktop notification (`phone` kind, through `desktopNotify` and its settings) when the window is not focused; phones see the
  new session in their list. It works with the window closed: the daemon owns the session, and the app, when it next connects, reads the starts
  back with `mobile.audit {action: "session_new", limit: 2000}` (`action` keeps one kind of line, since every key a phone types has a line too;
  left out, every kind as before) and adds each one newer than the time it remembered when it connected (`phoneStartsSeen`, also moved by the
  live event) to Activity once, without a popup (`app/src/lib/phone-starts.ts`). When the answer says older lines were left out (`from`: past
  the limit, or in the rotated file) and begins after that time, one Activity line says some starts may not be listed and points to
  Settings → Mobile → What phones did.
- **A project's pull request** (API 49; `pulls.rs`, `daemon/pr_rpc.rs`, `mobile/pr.rs`): the daemon reads it through the user's own `gh`, which holds the
  sign-in; it keeps no token. The project's folder is the one in the launch catalogue the window pushed (`mobile.set_launch`), which lives in memory
  only: a project the window has not told the daemon about since the daemon started is refused (`not_ready`, `no_project`) until the window
  connects. From the folder, `git remote get-url origin` and `git rev-parse --abbrev-ref HEAD` run the way the commit watcher runs git (hooks off,
  no prompts, 10 s); only a `github.com` remote counts, and credentials in its URL are dropped. Then `gh pr view <branch> -R github.com/<owner>/<name>
  --json …` and `gh pr checks <number> -R … --required --json name` (a JSON list is the answer, and `gh`'s own "no required checks reported" means none; any other failure leaves the required checks unread) run from the daemon's data folder, never from
  a project's folder (a program in a session can change a worktree's git configuration), with prompts and colour off, no input, 60 s and the process
  killed on timeout. `gh` missing or signed out is a plain message. `pulls::merge_line` turns what was read into `{can, reason, detail}` from GitHub's
  own merge state (`mergeable`, `mergeStateStatus`): the reasons are `unknown`, `not_open`, `draft`, `conflicts`, `checks_failing`, `checks_running`
  and `blocked`, in that order; a check counts only when branch protection requires it, and with none known as required GitHub's state decides. A read
  that failed or that GitHub has not finished is `unknown`, never "can merge"; so is a list of required checks that could not be read (the line says
  why, and a merge is refused). Text from `git`, `gh` or GitHub is one line without control or direction-changing characters, and the folder is taken out
  of it whatever the slashes (and, on Windows, the case). `GH_REPO`, `GH_HOST`, `GH_ENTERPRISE_TOKEN`, `GH_DEBUG` and `DEBUG` (and the `GIT_*` variables that
  point git elsewhere) are not passed on to either program. `pr.status {project}` (the user and the app; a session may not
  call it) answers `{repo, number, title, url, base, head, line}` or `{none: true}`, from a thread of its own; a project with no `origin` remote, or one
  not on github.com, answers `{none: true, github: false}` and `gh` is not asked (a phone shows no pull request line for it; an older phone reads it as
  no pull request). The phone's `pr_get {project}` (read)
  calls the same code, at most 4 at once and then one every 5 s per device, and answers `ack {pr}`; the reply never holds the project's folder. The
  phone asks when a session's view opens and when the person asks again, never on a timer. `pr_get`, `pr_challenge` and `pr_merge` wait for `git` and `gh`
  off the phone's connection loop (`Conn::pr_verb`): what costs nothing is checked there, and the answer comes later on the connection's control queue
  with the request's `req`, as the screen's slow verbs do, so heartbeats and acknowledgements go on meanwhile.
- **Merging a pull request** (API 49; `pulls.rs`, `mobile/pr.rs`): `pr_challenge {project, method}` and `pr_merge {project, repo,
  number, head, method, nonce, recheck, cid}` need *control* (the same conditions as a pane's takeover: the record, the computer's own HTTPS address, the lock on
  and open; never the relay or the hosted app) and a connection the passkey is asked of (`no_passkey` otherwise). `Verb::takeover` is false for them: the
  daemon carries them out itself, and `Verb::merge` says which they are. **What is signed is what the daemon read:** `pr_challenge` takes the method
  (`squash`, `merge` or `rebase`) as the only choice of the phone; the daemon reads the repository from the project's `origin` and the pull request of
  its branch from `gh` (`pulls::challenge_read`), refuses at once what `merge_refusal` would refuse, and answers `{nonce, expiry, command, repo, number,
  head, method, title}`. `command` is `pulls::bound_command`: `merge github.com <owner/name> #<number> <head> <method>`, with `head` the 40 (or 64) hex
  digits of the head commit. The phone shows these fields, and signs nothing if the number, head or repository differ from the line the person tapped,
  or if `command` is not the line those fields make (`app/phone/src/merge.ts`). **Where challenges live:** in a table of its own (`PrMemory`), not the
  app lock's (whose challenges unlock a phone): a random nonce, the device, the line and a minute's expiry; at most 4 a device, and a fifth is refused
  (`merges_waiting`) rather than costing the device one it holds; at most 4 asks at once and then one every 5 s per device; used up by being asked for.
  **The assertion** is the one a dangerous approval's is: `webauthn::recheck_challenge(request, command, expiry)` checked by `Mobile::lock_recheck`, with
  the request id `merge:<nonce>` (a chat approval's is a string its agent chose, so the prefix alone separates nothing: the nonce, never seen by an agent,
  does), the line as the command and the challenge's own expiry (a different one is refused). `pr_merge` rebuilds the line from its own fields and refuses
  (`challenge`) unless it is the one kept for that nonce, then checks the assertion (`recheck`, `lock_refused`), then that the phone may still merge
  (access on, paired, control, unlocked), and only then runs `pulls::merge_now` on a thread of its own. That reads the repository and the pull request
  again and refuses unless the repository and the number are the bound ones, the pull request is open and not a draft, its head commit is the bound one,
  the list of required checks was read and every one has passed, and GitHub's merge state allows it (`pulls::merge_refusal`). It then runs `gh pr merge
  <number> -R github.com/<owner/name> --match-head-commit <head> --<method>` from the daemon's data folder, with the same environment as the reads, and
  reads the pull request once more: `ack {result: merged}` only when its state is `MERGED`, `ack {result: pending, state}` when `gh` accepted the merge
  but the pull request is not merged (a merge queue). `--admin` is never passed (master's protection does not apply to administrators, so these checks
  are the daemon's own), and nothing is deleted. A refusal is `merge_refused` with GitHub's refusal or ours as one line of at most 200 characters,
  without the folder. **The `cid`:** held by the task that merges, not by the connection. The task keeps the turn of (device, `cid`) until its reply is
  remembered (10 minutes). A repeat that comes while it runs waits 1 s and is then answered `in_progress` (the phone asks again); a repeat after it
  gets the first reply, marked `dup`; neither starts a second merge, also over another connection of the device. **Audit:** every attempt that gets
  as far as the passkey adds a `pr_merge` line to the phone audit log (`mobile-audit.jsonl`, the one that holds the other phone actions): `<owner/name>
  #<n> head <sha> (<method>) by <device name>: merged`, `: accepted, not merged yet (<state>)` or `: refused: <why>` (also when the phone lost its
  standing after the passkey), under the device's id; a refused passkey is already a `lock_refused` line. A merge needs the project in the launch
  catalogue (the window must have told the daemon about it since the daemon started), and the worktree and the sessions stay where they are.
- **Lasting approvals**: a phone's answer holds for this one request unless the request says `lasting: true` (API 66), which the phone app sends with every key, text and answer, since its buttons name what
  they choose. What follows is what is refused without it: a phone app from before, or another client. For a chat the daemon keeps a list of the answer shapes
  known to be one-shot for each kind of request (`chat::answer_is_one_shot`: Claude's allow or deny, Codex's `accept`, `decline`,
  `cancel` or a permission grant for this `turn`, ACP's `allow_once` and `reject_once`, a form's answers) and refuses anything else as
  `one_shot`. A terminal menu's lasting choice is
  refused by key, by the item's letter or exact text (`Prompt::lasting`, from the whole label in `choices.rs`, wrapped lines included),
  and while one is on screen `answer` takes only `esc`, a listed key that does not last, or Enter on a marker known to be on one (`Prompt::plain_answer`).
  The lines above a menu count too: the yes of `Always allow this tool?` or of a question of trust lasts. A question that names
  permission is one on its own; a tool's line, going on with something, or an action in a plainly asked question (not one whose choices
  carry descriptions) need a word of consent as well. There, whatever is not plainly once or no counts as
  lasting; on any other question only the words that last do, so an agent's own `Yes` / `No` question stays answerable. The phone
  hides those options when the computer is older than API 66, and otherwise marks a terminal's lasting key whose label it cannot read. This is a convenience on what a person sees, not a boundary, and recognition is best effort (a table of real labels pins it, `choices::real_labels`): a term in a description with no word that lasts, a scope named only in the question (`Allow this for this project?`), a wrap at a capital, or a new agent's wording can still leave a button. **Residual:** a phone
  with *write* can still type in a terminal, so it could reach such a choice with arrow keys and Enter, press `shift-tab` (one key
  that changes Claude Code's permission mode for the session), or run `/permissions`.
  Typing is a shell; the daemon does not try to judge it.

### Phone link

`crates/kelpie-link` is the end-to-end protocol, sans I/O: Noise `IKpsk1` to pair and `IK` to reconnect (25519, ChaChaPoly,
BLAKE2s; `snow` with RustCrypto backends, no `ring`, which CI checks). The phone's half is hand-written on noble
(`app/phone/src/noise.ts`) because `crypto.subtle` does not exist on a plain `http://` page; `scripts/e2e/link_noise.py` is a
third implementation for the tests, and all three are checked against the crate's vectors and the published cacophony ones.

- **Wire** (`GET /link`, `mobile/link.rs`): binary WebSocket messages, no compression (a `permessage-deflate` offer is declined),
  `TCP_NODELAY`. The first message is `version, mode, mac1 (16 bytes), Noise message 1`; the reply is Noise message 2, and carries
  nothing. After that, each message is a sealed chunk with a flags byte (a JSON message may span several; at most 1 MiB).
  Implicit counters, no reorder window: a message that does not decrypt ends the connection. Keys are rekeyed every 2^16 messages
  each way by counting, and a connection handshakes again after 24 h (4408); there is no time-based rekey, an accepted decision: a
  reconnect is a fresh handshake anyway, and a handshake every 30 minutes would interrupt screens for little gain. Every reconnect
  is a new session. A message too long to seal is reported in the daemon's log and dropped, and the session carries on.
  Frame numbers are per daemon run and never reused, however often a slot comes and goes.
- **What a first message costs**: a connection counts against 16 handshakes pending, 4 of them from one address (this machine has
  no such share), from its upgrade until its first valid sealed frame or 5 s, and carries one handshake. When all 16 are taken the
  oldest that has sent no valid first message gives way to the newcomer, and a phone in the middle of its handshake is never let go. A first
  message seen in the last 2 minutes (256 kept, by hash) is dropped before it could hold a place: a phone's is new every time, since
  it carries a fresh ephemeral key, so a repeat is someone replaying what they saw on plain HTTP. What holds a place for nothing counts as a
  failed attempt of its address: saying nothing until those 5 s are up, being let go having said nothing, a repeat, or passing the check
  and never sending a sealed frame. If every place is held by connections past the check, a newcomer is turned away. An address may also make
  only 5 upgrades a second (bursts of 20, refused with 429 before any task
  exists) and take only 5 of the machine's handshakes a second. Several addresses together can still deny service on a LAN, and that leaves a
  trace: a flood that goes on (20 refused or let go in a minute, the budget running out among them) is an audit line (`flood`) at most every 5 minutes. This machine has no share of any of
  these; what comes through Tailscale Serve never counts as this machine (see "Tailscale mode"). `mac1` (keyed from the desktop's public key, or the pairing secret) is checked
  before any Diffie-Hellman; only then does it take one of 20 handshakes a second. What fails these is dropped with no reply, no
  close code, no event and no count, so a wrong or spent pairing code gets silence. A first message can be a replay, so **nothing
  happens until the phone's first valid sealed frame**.
- **Pairing**: the QR link holds the desktop's public key, a one-time secret and the endpoints (`#p=`, never sent in a request).
  A code answers 5 first messages per address and is spent at the first sealed frame (`{type: "pair", name, want}`), so a replay cannot
  burn it. The desktop then gets `mobile.pair_request`; the phone shows six digits derived from the handshake hash
  (`HKDF(h, "kelpie-sas")`) and its key's fingerprint. The person types the digits into the verified app; a wrong code is refused at
  once with no prompt and three of them decline the request. With the right one the daemon asks the OS to verify the person and, when
  that passes and the request is still there, adds the device; a failed verification leaves the request waiting until it times out.
  The phone hears `paired`, `declined` or `timeout` over the encrypted channel, then connects
  again as a device. Close codes before a session: 4403 a mac-valid first message that fails Noise, 4429 too many failures from
  the address (10 a minute: mac-valid failures and what holds a place for nothing, as listed under "What a first message costs"; `mobile.lockout`) or reconnects of the device (5 in 10 s), 4503 busy (at L2/L3 a pairing
  handshake within 1 s / 5 s of the last, without spending its code), 4401 this computer does not know the key, 4402 it knows the key
  and cannot confirm the record now (not counted as a failure).
- **Reconnect**: the phone's static key must be a paired device's, and its first sealed frame is `{caps}`.
- **Being removed**: WebSocket close frames are not authenticated, so a phone forgets its pairing (and its key, cache and drafts) only on
  the sealed `{type: "revoked"}` inside a session. A 4401 in a session with no such message means connect again. A 4401 or 4402 before a
  session shows "not paired here" with a Forget button and keeps the key; the phone asks again once a minute and whenever the page is
  looked at, so a forged answer or a passing failure on the computer costs nothing. A phone removed while it was away sees that state
  and is forgotten by the person. After `mobile.reset` the desktop has a new key, so an old phone's first message fails its `mac1` and
  is dropped with no code at all: after 3 such closes in a row while the computer's page still answers, the phone shows the same state
  with "phone access may have been reset, or something on this network is interfering" (a guess, so the key stays; it asks again once a minute).
- **Device store** (`mobile/store.rs`, `mobile.v2.json`): each device is its Noise public key, name, permission and kind, MAC'd
  with a key from the OS credential store, which also holds the desktop's link key. A record whose MAC fails is `unverified`: it
  gets no access and must be paired again. This defends against file tampering only: same-user code can read the keyring. A key is
  made only when the credential store says it has none (`kelpie_proto::secret_read`): a read that fails or a value that is no key is an error,
  and nothing is written over it. While the key cannot be read records are `unchecked`, with no access and no conclusion, and are
  verified again when it can be (when the app looks and when such a phone connects). A file that
  cannot be read is copied aside and never overwritten; phone access stays off until `mobile.reset`. A change that cannot be written
  (a full disk) holds in memory and is tried again every 10 s; a removal or turning off says so ("removed for now, it will come back after a
  restart unless this is fixed", in `mobile.status`'s `error`, audit line `save_failed`), and so does lowering a permission, until it could be written. Phones paired with a token
  before this are listed as `legacy` and must be paired again. Devices not seen for `dormant_days` (default 90, 0 never) are removed;
  lengthening that needs the verified app and the person, shortening it does not.
- **Permissions**: `read` < `write` < `control`, capped by the transport: a browser page may type only over HTTPS (Tailscale Serve's included), from a Tailscale
  address, through the relay or from this machine, because a plain `http://` page can be swapped by someone on the network. A device paired on the hosted app
  never goes past `write`, whatever else holds (see "Hosted phone app" under "Relay"). Until a native app exists
  `mobile.pair_start` makes browser pairings only. `control` (taking over a browser pane, API 28) is for a browser device only while all of these hold: it paired
  on a secure origin, its passkey is set up and the app lock is on (`record_ceiling`, `may_control` in `mobile.status`), it was raised to it on the desktop with the
  person's verification, this connection is this computer's own HTTPS page and not the relay (`transport_cap`), and the passkey has opened it now (`Mobile::control_now`,
  read on every message; a connection from a page is held to this rule whatever its record's kind, an app record used from a browser too). That grant is also the confirmation of the device's first takeover: no other prompt. Turning the app lock off (`set_lock`) lowers every such
  record to `write` (sealed, audited, its connection starts again); turning it back on does not restore it, a new grant does. Owner decisions, 2026-11-05.
- **Why not control, and how each phone is connected** (API 36): the hello's `device.control` is `ok` or the first reason that holds, in this order:
  `hosted_app`, `not_granted` (the record is below `control`), `plain_page` (not paired on a secure origin, or this connection's page is not one), `via_relay`,
  `lock_off`, `no_passkey`, `locked`. It comes from the function `control_now` asks (`control_rule`), so the phone's sentence follows the daemon's policy instead of
  working it out again; a computer below 36 says nothing and the phone works it out itself. `ts` in the hello says this computer is published over Tailscale (a
  fact with no address), so the hosted app can say where the screen is. Each open connection keeps its route (`link::route_of`: `relay`; `tailscale` through
  Tailscale Serve or from a Tailscale address; `local` from this machine; else `lan`) and since when. `mobile.status` lists it on each device as
  `connection {route, since}` or null, and the `mobile.connection {id, route}` event (`route` null once it closes) tells the app's windows and clients
  holding the user token when a device's connection opens, closes or changes way, so the device list changes one row and asks the daemon nothing; a full
  read already under way keeps the rows such events changed after it started. A connection that takes over from its device's older one the same way
  reports no gap and keeps its `since`; a connection's entry is removed however its task ends, a panic included. Phones do not hear the event.
- **Tailscale mode** (`mobile/tailscale.rs`, off by default): `tailscale serve --bg --https=8443 http://127.0.0.1:<port>` publishes the
  page at `https://<fqdn>:8443` to the person's own tailnet, and forwards to one loopback listener that exists only while the mode is on and
  follows the same `Generation` stop as the others, with its own for what came through it, so turning it off cuts those phones and no
  others. The port is fixed because the origin holds what the phone stores. `listen::wanted` still never binds loopback.
  - `mobile.tailscale_status` runs `tailscale status --json` and `serve status --json` and answers `state` (`not_installed`, `stopped`, `needs_login`,
    `https_off`, `unreadable`, `ready`) and `serve` (`off`, `ours`, `missing`, `left_behind`, `port_busy`, `not_listening`, `renamed`, `taken`, `unknown`). The CLI runs off the runtime, 5 s at most,
    killed past that, and only when asked, while the mode is on and the machine's addresses change, or when `mobile.enable` or a daemon start finds an entry still to go: no polling. Output that cannot be read is a
    state of its own, and nothing is changed on it. A failed command's own words are never passed on.
  - `mobile.set_tailscale {on}` is in `auth::APP_ONLY`. On is checked with no prompt, then verified (`Prompt::Tailscale`), then checked again; off asks nobody.
  - **Never clobbers**: only one handler `/` proxying to `http://127.0.0.1:<the port the store remembers>`, not open to the internet, is ours. Off removes only that, with `tailscale
    serve --https=8443 off`. `serve reset` is never used. A daemon that starts again only looks: it republishes nothing, so an entry removed by hand stays removed, is
    reported as `missing`, and comes back through the verified path. If its port has been taken by another program it removes its entry, which would lead there.
  - **`mobile.disable`, `mobile.revoke_all` and `mobile.reset` end the mode and remove the entry**, also when one of them comes while a turn-on is under way or at its prompt: it leaves word under the config lock and does not wait, and the turn-on's last step finds it and undoes what it wrote. So `mobile.enable`, which any holder of the user token may call,
    never publishes anything. An entry Tailscale will not remove yet is kept in the store (`tailscale_remove`), shown in Settings even with phone access off, and removed the next time Tailscale is looked at or phone access or the daemon starts. No timer runs for it.
  - **With the mode on the listener does not depend on this network's**: a busy port, a pinned address or no address at all are reported, and the server goes on.
  - **A MagicDNS rename**: an entry under another name is `renamed`, not `ours`. No origin is advertised and Restore publishes under the new name. That tailscaled keeps entries by name, and that `serve --https=8443 off` acts only on the name of now, are inferred, not seen: a rename was not tried on the real tailnet. If so, Restore leaves the old entry beside the new one, and turning off takes only the new one. An entry counts as removed only once a second read finds the port free, so Kelpie then keeps its port, reports `left_behind` and keeps trying, and it must be removed with Tailscale's own tools. Restore refuses to put a second entry on a second port.
  - **Limit: a machine with more than one OS user.** The serve entry outlives the daemon: `tailscaled` is a service, and it keeps forwarding to `127.0.0.1:<port>` after a crash, a logoff or a shutdown, or while the store cannot be read. While nothing of ours holds that port, **another local user can bind it and answer at the phone's trusted origin**, with Tailscale's valid certificate in front. The installed app's service worker accepts that answer, so that user's script runs at the origin and can read the phone's Noise key from IndexedDB, and with it later reach this daemon as that device, up to its permission. A 502 while nobody holds the port is the good case, not the only one. A daemon that starts and finds the port taken removes its entry, which closes the window if `off` works, and does not undo a key already read; if it fails, Settings warns that phones may be reaching that program (`port_busy`). A daemon that cannot get that far (a bad certificate, a credential store that will not answer) does not look. The window is also open while a removal is still pending after phone access went off. On a machine with one OS user this does not apply: same-user code is out of scope (`auth.rs`). Decided on 2026-11-01: the limit stays documented, with no further guard, for a machine with one OS user; the mode's row in Settings says in one line to use it only on such a machine. If shared machines come into scope the ways out are removing the entry on a clean shutdown, or `tailscale cert` with a listener on the Tailscale address, where a squatter has no valid certificate.
  - **Limits**: on this listener alone, `Peer` takes the client from the last value of `X-Forwarded-For`, and only a Tailscale address (serve replaces whatever a client sent; seen on 1.98). Missing, garbled or any other
    address falls into one shared bucket, `listen::BEHIND_SERVE`, which is not loopback, so nothing through serve has this machine's exemption. The header means nothing on any other listener. All upgrades through serve also share a budget of 20 a second, bursts of 40, spent only on what the address's own limit lets through, so one real address, which is all serve gives a tailnet device, cannot empty it. Several devices together can.
  - **The header is only as good as the programs on this machine**, which can connect to that port and say what they like. That gets no session: reconnecting takes a paired key, and pairing takes a live secret, the typed code and the OS prompt. The same is true of "From address" in the approval dialog. **What this comes to, without any key, for as long as the program runs: it can keep phones from connecting.** It can refuse every phone's new connection by keeping the budget spent, naming addresses it makes up (phones already connected stay). It can keep out one phone, whose Tailscale address is no secret, by holding that address's four handshake places (four connections every 5 s, with no lockout at all), or by renewing its lockout, which takes about one failure every 6 s: a lockout lasts a minute from the failures that made it, and they age out one by one. Past 1,024 addresses the table of failures starts over, which also wipes real lockouts. The desktop hears of a lockout, and of a flood only through an audit line every 5 minutes. This is accepted for now because nothing tells `tailscaled` from another program on that port and none of it gives access, but the reason differs by who it is: same-user code is out of scope (`auth.rs`), which does not cover another OS user, who can reach loopback too, or a tailnet device, which is not local at all. For another OS user that falls under the decision on the limit above. Several tailnet devices together were not decided separately.
  - **Transport**: this listener's `Peer` counts as HTTPS for `transport_cap`. `same_origin` relies on serve forwarding `Host` as `<fqdn>:8443`, which it does; if that changed, the page would get a 403, never access.
  - **QR and addresses**: `mobile.pair_start` uses the origin and puts `{t: "ts", a: "<fqdn>:8443"}` first in `ep`, so it is the last to be left out of a code too small; `{plain: true}` asks for this
    network's own address, the separate pairing. `running_url` prefers the origin, so `#s=` links open away from home. `addrs` carries `endpoints`, with `list` kept for pages from before; a page the relay hosts and a locked connection get `addrs {partial: true}` instead, with the relay as the only endpoint (none while it is off), an empty `list` and no `hostname`, so neither learns the Tailscale name or this network's addresses. A phone takes the relay from a partial one, keeps its other endpoints and leaves its `addrsSeq` alone; the hosted page keeps only the relay, and takes it whatever its `seq` (the count starts again when the daemon does). Being unlocked sends `addrs` again after the fresh `hello`, whole where the connection may have it. A page's socket is always to its own origin: from HTTPS a browser cannot dial `ws://<LAN IP>`, and the certificate does not match a LAN IP.
  - **`secure_origin`** on a device record says it paired from a page on an HTTPS origin: this computer's Tailscale origin as published at that moment, or a listener with a certificate of the person's own. A pairing that comes while Tailscale could not be read (no origin published at that moment) records false, and stays so until paired again. A program of this user can still produce it, with the pairing secret and the person's approval, by naming that origin on the loopback port; so it says what the person approved, not that no such program exists. It is what the relay and `control` will rest on, so it has a tag of its own (`secure_mac`), a second one so that a record still verifies for an older daemon, which ignores both and drops them when it saves. Setting the flag in the file makes the record `unverified`.
  - **The phone**: at a Tailscale name and not installed it shows how to install, because iOS keeps a tab's storage apart from the installed app's; so does a page on a person's own certificate opened with no code, while a pairing link there pairs directly, as it did before this mode. In the app the code comes from the camera (`qr-scan.ts`: `BarcodeDetector`, else `qr-decode.ts`, loaded only then) or a pasted link; plain `http://` is unchanged. A `*.ts.net` name failing at once reads as `no_tailnet` ("Turn on Tailscale"), distinct from a computer that does not answer; a 5xx from serve is no sign-in page, and the service worker answers with the kept shell.
  - Test seam: `KELPIE_TAILSCALE_BIN`, only with `KELPIE_E2E`; with `KELPIE_E2E` and no such variable there is no Tailscale. `serve --bg` returns at once and the certificate comes on the first request (38 s when measured), which stays with tailscaled. What real phones may yet change is in the phase file (`plans/261024-1205-phone-remote-control/phase-03a-tailscale-https.md`).
- **Relay** (`mobile/relay.rs`, `relay/`, off by default, API 27; wire and close codes in [link-protocol.md](link-protocol.md), running one in [relay-self-host.md](relay-self-host.md)): one untrusted forwarder on Cloudflare Workers with a Durable Object per room, for the phone app hosted at the relay's own origin, and for the app installed over Tailscale when Tailscale is off on the phone or blocked. It carries kelpie-link frames it cannot read; it sees addresses, timing, sizes and the room id. **Kelpie's relay also serves code**: the hosted phone app (see "Hosted phone app" below), as static files beside the Worker. A relay on workerd serves none: its computers' phones install the app from this daemon over Tailscale HTTPS. With the relay down, a hosted phone has no path, and an app installed over Tailscale with Tailscale off has none either; each says so (`no_path`).
  - `mobile.set_relay {on, url?, operator_key?}` and `mobile.relay_recreate` are in `auth::APP_ONLY`; on is checked first (an address `wss://<host>` whose host is a plain name or an address, a registration key when a room is to be made at a relay that asks for one), then verified (`Prompt::Relay`), and only then is a room made and a socket opened; a registration key is kept only once the relay took it. A new room is verified too (`Prompt::RelayRoom`); the old room is removed (on the old connection while it is in that room, else on one of its own) before the new one opens. Unpairing a phone with the relay on offers a new room in Settings, answered no unless the person makes one (owner decision, 2026-11-06): it is the one way to change the ticket the removed phone holds, and phones not connected then lose the relay until they reach the computer over Tailscale. Off asks nobody and keeps the room and tokens. Off: no socket, no task, nothing in a QR code, `addrs` or the page's CSP, which otherwise adds exactly the relay's origin to `connect-src`.
  - **The room** is made by `POST /v1/rooms`. Kelpie's relay takes any install within per-network and daily limits and needs no key; a relay that sets a registration key (a Worker secret) wants it in the request, and Kelpie keeps it in the credential store to make a new room (`relay::register_refusal` turns the relay's refusals into the words Settings shows; relay-self-host.md has the modes and limits). Its key is P-256 in the credential store; the relay keeps the public half and checks a fresh signature on every connection, with a time later than the last. Settings (`store::RelaySettings`) are sealed with the device key, so editing the file can neither turn the relay on nor point it elsewhere.
  - **Phones**: a device with `secure_origin` gets a token inside the session (`relay`, 30 days and a new one after 7; for a device on the hosted app as long as `dormant_days`, at least 30 and at most 365 days, 365 for "never"; also in `paired`); only its SHA-256 is kept, bound to the device by a tag of its own. The relay gets the hashes of tokens of devices that are paired, verified and on a secure origin, whole, first on every connection, before it says which phones are there: a phone removed while the relay was away is closed before it reaches anything. A device change sends the list a second later, so a removed phone hears `revoked` in its session first. A list sent during that second adds new tokens at once and takes none off. Phone access off, the kill switch and a reset end the connection gently: what the sessions still send, then an empty list (or `drop` on a reset), to the room that was this computer's when it was decided. When the relay is out of reach then, that word is said on a connection of its own once it answers (tried for a day, and not once this computer is back in that room); a connection that came back in another room meanwhile says nothing there. The relay hears only its newest desktop socket. A new token never replaces the one the phone says it holds. A pairing code adds a single-use token derived from its secret, retired once the code is spent.
  - **Slots**: a slot number is one phone socket's, never reused while a socket holds it, and the daemon numbers each `open` so an old session's frames and kicks are dropped. Each phone socket at the relay feeds `link::accept` through `link::Carrier`, exactly as an upgrade on `/link` does, at an address in `100::/64` (a block that goes nowhere) for every limit, the one of the token it came in with (`relay::phone_ip`, from `k` in the relay's `open`; a slot is new for every socket, so by slot nothing would add up): the same 16 pending, 20 handshakes a second and 5 per token, the same lockout after 10 failures, `mac1` before any Diffie-Hellman, nothing before the first valid sealed frame. A phone closes the loser of its race with 4000 (`link::ROUTE_LOST`), which the relay passes on in `close`, and which is not counted as a handshake left unfinished; any other close or silence after the reply still is. The relay names these addresses, so when a limiter table is full a relay address pushes out only relay addresses and never empties the table of network addresses. A slot serves only a device with `secure_origin` (else 4412 before any reply), whose `caps` has `ack` and `hb` (else 4412: the relay keeps its own TCP alive, so only the session's heartbeats would find a dead phone). Its cap is `write`; the page's origin is one of the room's registered ones (`origins`), which the browser vouches for and the relay could only lie about with no keys to use it, and the daemon holds each device to the page it paired on (`link::relay_page`). The registered origins are the Tailscale origin last published, kept while Tailscale does not publish this computer, and the hosted app's own while the relay was found serving it or a phone is paired on it (`relay_origins`). So a computer that never had Tailscale mode on serves hosted phones only, and after a tailnet rename phones installed from the old name are refused there too (403), as they are at the old address, until installed and paired again (accepted: first install over Tailscale needs Tailscale anyway).
  - **Liveness**: a text keepalive every 20 s, which the relay answers without waking the room; nothing heard for 45 s and the connection is made again, after full-jitter backoff from 1 s to 60 s that starts over after 30 s up and when this machine's addresses change. A round trip whose average stays above 200 ms for a day is reported, and Settings offers a new room: phones hear the new ticket in `addrs` before the old room is dropped.
  - **On the phone** (`link.ts`): the page's own origin first, the relay 250 ms later or at once when the first has failed; the first completed handshake wins. On the relay the direct origin is looked at every 30 s and when the network changes, and once it has answered for 10 s the link makes a new handshake there, closes the relay socket and follows again what it followed. `relay_unreachable` is told apart from `computer_offline` (the relay's `desktop_offline`), and both from `no_path`. A paired installed app opens from its kept shell at once (`sw.ts`), and the page is fetched again behind it and kept when it is the same version's, so its CSP follows the relay without a release; the page also asks for that when the relay is turned on, off or moved. A page keeps the CSP it loaded with, so an open one loads again (`shell-reload.ts`): at once when it refuses the relay's address (once per tab), and the next time the person comes back to it after the worker kept a shell with another CSP (at most once a minute).
  - **Hosted phone app** (API 34, `HOSTED_API`; owner decision, 2026-11-10, which amends the earlier one that the relay never serves code): Kelpie's relay serves the phone app from its own origin, so a phone installs and pairs with no Tailscale on either end. One trust root, no second domain.
    - **Origin and builds.** The app's origin is the relay address with `https` for `wss` (`relay::hosted_origin`; a `wss://` relay only), not a setting of its own. `app/phone` has two builds: the daemon's `dist-phone` (embedded as above, unchanged) and `dist-phone-hosted` (`pnpm build:phone:hosted`, `__HOSTED__`, `app/phone/src/hosted.ts`), which the daemon's bundle drops every branch of and which is never embedded in the daemon. The hosted build reaches this computer through the relay alone, pairs only through it, is installed first and shows what it trusts. CI builds it, and the relay serves it (relay-self-host.md).
    - **Finding the app.** Nothing looks on its own: when Settings asks for the status or a hosted code is wanted, the daemon reads `GET <origin>/version.json` (`relay::probe`: no redirect, 10 s, 4 KiB, `app` must be `kelpie-phone` and `api_min` no higher than this daemon's level) and keeps the answer for 10 minutes. `mobile.pair_start {hosted: true}` needs the relay on, connected, of version 2 and found serving.
    - **Relay versions.** The desktop's 101 carries `x-kelpie-relay-version`. From 2 the room takes several origins (`origins`) and names the phone's page in `open` (`o`); with no header the relay is taken for version 1: only `origin` is sent, and no hosted code is made. A version-1 daemon on a version-2 relay keeps working through `origin`.
    - **The device's page.** A device record holds `page` (the origin) and `page_kind` (`ts`, `own`, `hosted` or `plain`), sealed with a tag of its own like `secure_origin`, as additive fields (the store's `VERSION` stays 2). They come from the pairing code this computer issued, never from what the relay says: a phone pairs only when the relay's `o` equals the code's page (`link::code_fits`), and later connects only from the page it paired on (`link::relay_page`). A hosted code is never accepted on `/link` directly.
    - **Ceiling and lock.** A hosted device is capped at `write` (`record_ceiling`, `ceiling_refusal`), unless the screen is allowed through the relay (`ScreenOptions::remote`, with the lock on and a passkey: `screen_policy::hosted_ceiling`); then `control` means the screen only. Takeover is never offered to it, and the relay never carries a takeover. Its lock is mandatory: the passkey is asked for whatever *Lock Kelpie on phones* says (`LockPath::PasskeyAlways`), at the hosted host as its relying party, so a changed deploy that copies the phone's key still reaches nothing, and acts only while the person has the app unlocked. Its relay token lives as long as an unused phone stays paired (above), since the relay is its only way here. One computer per hosted app: pairing with another asks the phone first and ends the old one's alerts. Alerts lead to the hosted origin.
    - **No port needed.** `mobile.enable {lan: false}` runs phone access with this network's listeners off (`mobile.status` has `lan`, and `new_store`). A new store turns the relay on with phone access and LAN off; an existing store keeps what it had. With the listeners off and neither the relay nor Tailscale on, phone access is on but does not run, and the daemon says "Turn on the relay or Tailscale: nothing else reaches this computer"; Settings does not offer LAN off in that state. *Pair a phone* → *This network* pairs only while the listeners are on; otherwise the chooser says they are off and leads to their row.
    - **The trust boundary.** Whoever controls the relay's Cloudflare account, or the release deploy that feeds it, can change the code a hosted phone runs, and that code can read the sessions the phone may read and type into the ones it may write to while the app is unlocked. The measures narrow and expose this; they do not remove it. Deploy is from a release tag in CI only, after approval; each release publishes `hosted-phone-manifest.json` and the bundle hash; `scripts/hosted/verify_live.py` compares the live origin with them, and a rebuild of the tag must give the same hash. That detects a broad swap after the fact. It cannot show code served to one phone only or between two checks, and **nobody can check what one phone received**: the version and fingerprint the app shows come from the same origin and a changed page can claim any. The account owner, or whoever steals the account or a session, can still deploy from the dashboard or its API. Hashed file names bind a cached file to its name, not against the deployer, and subresource integrity is not used because the deployer also serves `index.html`. Tailscale mode stays the choice for an app served only by this computer.
  - **Padding, no chaff** (owner decision, 2026-11-05): once both ends say they read it (`pad` in the phone's `caps`, `pad: true` in the hello), every chunk is padded to 256 B, 1 KiB, 4 KiB, 16 KiB or the largest Noise message (link-protocol.md), on every carrier. No frame is sent only to fill the line, so the timing and count of frames still show. The relay-lease lost-contact push stays deferred.
- **Kill switch and audit**: `mobile.revoke_all` turns phone access off, removes every device and stops their connections. What phones
  did is in a hash-chained log (`mobile/audit.rs`, `mobile.audit`, `intact` says whether the chain holds; a line cut short by a failed
  write is skipped, nothing the chain covers is lost with it): the verb, device and time; of typed
  text only its length and a truncated SHA-256, so very short text is guessable by the local user who owns the file.
- **On the phone**: the key sits raw in IndexedDB, not as a non-extractable WebCrypto key: the Noise state machine is synchronous and
  a plain `http://` page has no WebCrypto. App lock is a separate phase.

### Bad networks and busy machines

- **Heartbeat** (`mobile/lanes.rs`, verb `hb`, both ways): the daemon sends `hb {n, server_ts, level}` after
  20 s of silence, again every 8 s, and drops the phone (4410) after 45 s; a phone answers with
  `hb {echo: true}` (anything it sends counts) and may send `hb` itself, which is answered. Server
  `SO_KEEPALIVE` (30 s / 10 s / 3) is the backstop. A deadline only counts if the daemon's own timer was on time
  in that window; a gap of more than two ticks (stall, sleep) starts the clocks again (at most for 10 minutes
  without hearing the phone). At L2+ the times double (40 s / 90 s).
- **Legacy pages**: the first sealed message is `{caps}`; a page that does not list both `ack` and `hb`
  (one opened before this protocol and still running its old script) is served as before: each frame counts as
  acknowledged when sent, so no window holds it back, and no silence is held against it (the OS keep-alive and
  the write timeout still end a dead connection). `hello.hb.legacy` says which. Reloading the page ends it.
- **Writer and lane**: one task owns the socket. Heartbeats, replies to the phone's own requests (answer results,
  errors), the session list and `load.status` it writes itself, ahead of the bulk lane, so none of them (nor revoke)
  waits for more than the send in progress. The bulk lane (4 messages of about 64 KiB) carries what other tasks
  produce: screen frames and everything about a chat, in order, so `chat_resolved` and `chat_resync` are queued
  after the lines they are about and never overtake the request. No room in the bulk lane for 10 s closes the
  connection with 4411 `slow_consumer` (a socket that takes no write for 10 s is simply dropped). The daemon's events for a
  phone use a bounded queue (`session::bounded_client_channel`, 256); when it overflows the phone is sent the
  list again and `chat_resync` for each chat it watches. No phone path has an unbounded queue
  (`mobile::tests::no_phone_path_has_an_unbounded_queue` greps for it).
- **Load levels** (`load.rs`, started with phone access, stopped with it): the event loop's lag (a 100 ms timer,
  p95 over 5 s), CPU and free memory (Windows `GetSystemTimes`, `GlobalMemoryStatusEx`, the low-memory
  notification; macOS `host_statistics`, `kern.memorystatus_level`), battery saver (L1) and thermal (L2) only raise.
  L1: lag > 30 ms or CPU > 85 %; L2: lag > 75 ms, CPU > 95 % for 3 s or free memory < 15 %; L3: lag > 200 ms or
  free memory < 8 %. A higher level is entered after 2 samples in a row; a level is left after 10 s below it, at most
  twice a minute (the limit holds back falls only).
  `KELPIE_LOAD_FORCE=L2:thermal` pins it for tests. Shedding (`Level`): the focused session's frames 100/100/250/1000 ms
  apart, others 100/250/1000 ms/paused, rows per frame 56/56/28/12 KiB (bottom rows first, the rest follows), heavy
  sessions 5 frames a second (1 at L3). A session someone is typing into (`input`, `key`) is rendered and sent at the
  calm rate for 3 s whatever the level, to every phone that follows it. Never shed: `input`, `key`, `answer`, `chat_answer`, `chat_send`, `chat_cancel`, `chat_stop`, `chat_resume` (their replies go
  out on the writer's own path; the `chat_queue` mirror they change is coalesced to the latest state), revoke, heartbeats,
  acknowledgements, the session list, `load.status`. Phones get `load.status {level, reason, since}` on change and every second
  while the level is above 0. `mobile.load` reports it.
- **Keeping the daemon schedulable**: it opts out of EcoQoS power throttling when phone access starts (Windows),
  holds an activity against App Nap while a phone is connected (macOS: `NSActivityUserInitiatedAllowingIdleSystemSleep`,
  so the Mac may still sleep; keeping it awake stays with the keep-awake setting; compiled, not run, in this
  repository's checks) and never raises its priority class. The EcoQoS opt-out is not undone when phone access
  is turned off. A watchdog thread logs "runtime stalled" (runtime
  counters, the busiest threads on Windows) after 5 s without the timer running and broadcasts
  `daemon.unresponsive {seconds}` after 30 s (an event to the app's connection).

Checks: `cargo test -p kelpied` (verbs, diff, sync, answers, chat, load, lanes) and, against a real daemon,
`scripts/e2e/mobile_protocol.py`; the cost of eight phones is measured by `scripts/e2e/mobile_perf.py`; bad networks
by `scripts/e2e/mobile_resilience.py` (through `net_fault_proxy.py`); a busy machine by `scripts/e2e/stress.py`.

### App lock

A phone that paired on a secure origin reaches nothing until a passkey's signature passes at the daemon (`mobile/lock.rs`, `mobile/webauthn.rs`, API 25, security level 3). The page only asks the person: a copied Noise key alone gets a lock screen's worth of nothing.

- **Which lock a connection has** (`LockPath`), decided by the device's record and never by the shape of the connection, which the caller chooses: a device with `secure_origin` or a passkey needs the passkey over every transport; a device that never had a secure origin may read at most over the network, plain or Tailscale address alike, since such a page has no secure context (`plain_read`, on by default, closes that: state `closed`). A page at an IP address over HTTPS counts as one: it has a secure context, but an IP has no RP ID, so `secure_origin` is set only at a name, and `pair_start` says so with `passkey: false`. A record from before that rule stays at `no_name`, whose screen says to pair again or turn the lock off; a plain connection from this machine is as it would be with no lock, since nothing stands between but this user's own programs.
- **The choke point** is `Conn::handle`, ahead of its `cid` dedupe and of `Conn::reply`'s short cut for `push_test`: while locked only `hb`, `ack` and `lock_*` pass (`Verb::passes_lock`), anything else gets `error {code: "locked"}`. It reads the clock, so a window that ran out holds from that moment whatever a sweep has got to. `hello {locked: true, lock: {state, challenge, rp_id, cred_id?…}, rev: 0, sessions: [], projects: {}}` holds nothing of any session; so does a locked connection's other traffic: `device_changed` and the bulk lane are dropped, `load.status` flows, and `addrs` only as `partial` (the relay alone). Being locked stops the connection's follows and chat watches and the device's control grants, and sends `locked {lock}`. Being unlocked is a fresh `hello` (locked ones do not count for finding a daemon restart). `lock.state` is `none`, `open`, `read_only`, `closed`, `unlock`, `enrol`, `desktop` (a passkey may be set up once the computer's button is pressed), `no_name` (an origin with an IP address: no RP ID) or `broken` (the passkey does not verify).
- **The ceremonies**: ES256 only, with `p256`, no CBOR parser and attestation `none`. Enrolling (`lock_enrol {cred_id, spki, auth_data, client_data}`) takes the SPKI from `getPublicKey()` and reads the credential id at its fixed offset. An assertion (`lock_unlock {auth_data, client_data, signature}`) is checked over `authData ‖ SHA-256(clientData)`. Both check SHA-256(RP ID) with the RP ID the origin's name, flags UP and UV, and in the client data the ceremony, the challenge (32 random bytes, single use, 60 s, `lock_challenge` for a new one) and the exact origin, kept with the passkey when enrolled; `crossOrigin: true` is refused. A counter must grow unless it stays 0, as passkeys' do. Ten failures in a minute and a device waits; each goes in the audit log, with nothing of what was sent.
- **The window** is in memory, per device, gone at a restart, and belongs to the page that opened it. The ack of `lock_unlock` and `lock_enrol` carries a random `resume` secret, kept beside the window; the page holds it in a JS variable only and says it in its first sealed frame, `{caps, resume}`. A connection without it is `locked` even while the window is open, and only a holder's `lock_touch` (at most every 30 s, from the person's pointer or key) restarts the idle time, so a copied Noise key can neither enter a window nor keep one open. A flap asks nothing, a reload asks again, and a new ceremony's secret ends the old one's. `lock_now` (the page was hidden) ends the window; if it cannot reach the daemon, because a copied key's connection replaced the owner's, the page has dropped the secret anyway and nobody holds it until the idle time ends. A copied key still gets nothing, but until it is unpaired it can cost the owner: it can send `lock_now`, take the owner's connection's place, and with ten bad `lock_unlock` calls a minute make the owner's own unlock and re-check wait (`too_many`). `reset_lock` clears those failures, and only the audit log records them. The ticker's `lock_sweep` stops the control of a device whose window ran out with no connection to notice; with none unlocked it costs one look.
- **Who may enrol**: only a device on a secure origin with a name, inside a five-minute window the desktop opened: when `commit_approval` adds it, the person having just verified, or by `mobile.reset_lock` (`Role::App` and the person). With no window the state is `desktop`, whose screen says to press that button, so a phone with a secure origin and no passkey needs one press, and a daemon restart inside a window needs another. No released phone is in that state: `secure_origin` came at API 23 and 0.1.11 is API 22, so every phone paired with it is a plain device. It reads with no lock over every transport and, when remote, loses typing until it is paired again or the lock is turned off. What cannot be saved is not taken. **Limit:** a Noise key stolen inside such a window can enrol first; the desktop's toast and audit line say that one was set up, and pairing and approving stay on the computer. A same-user program editing the store is out of scope as anywhere (`auth.rs`), though what it edits does not verify: a passkey's tag covers the phone's id and key and the passkey's own fields, and is never re-sealed by a permission change.
- **Settings** (`mobile.set_lock {on?, idle_s?, recheck?, plain_read?}`, in `APP_ONLY`; default on, 5 minutes, re-check off, reading over plain HTTP on, which is the owner's choice: by default a page that cannot have a passkey reads sessions, screens, chat logs and pending commands with no lock, on plain `http://`, on Tailscale addresses and at HTTPS at a number, and while the lock is on can never type) apply on the next message, a shorter idle time to the windows open now. What takes protection away needs the person. They are in `mobile.v2.json` with a tag, written with the first passkey if not before. A store from before the lock, with no passkey on record, has the defaults. Settings that do not verify, a key that cannot be read, or settings gone once a passkey is on record give `LockOptions::tightest` (on, 1 minute, re-check on, no reading over plain HTTP), which nothing the person can choose is stricter than, and a failed read never unlocks. That covers settings changed in the file, and settings removed while a passkey is on record. **It does not cover everything an edit can do:** removing the settings and every passkey together reads as a store from before the lock and gets the defaults, removing the settings of a store with no passkey does the same, and an older sealed copy of the settings still verifies. Only something kept outside the file would close those, and a same-user program is out of scope here as anywhere (`auth.rs`).
- **Risk labels** (`mobile/risk.rs`, pure): tool, full command, working directory and worktree to a level (`low`, `medium`, `dangerous`, `unknown`) and tags (`network`, `delete`, `outside_worktree`, `git_push`, `secret_access`, `install`, `sudo`, `pipe_to_shell`, `edits_config`). `low` is earned: a known read-only program, or an edit inside the worktree. A program not listed or named by a path outside the system's own folders, what cannot be read (quotes left open, 17 or more sub-commands, a shell's control words) and any bidi, zero-width or control character make `unknown`, unless something on the table is already `dangerous`. What is inside `$(...)`, backticks, `(...)` or a `{...}` script block is `unknown` and is also read as commands of its own, in double quotes and `${...}` as well, as are what `xargs` and `find -exec` run and a shell's `-c` script ahead of its first operand, up to four levels down and 512 KiB of reading in all per label; past either it says `unknown`, and labels are worked out with the session's lock let go. A backslash inside double quotes is read both as a POSIX shell takes it and as PowerShell does, and what either reading finds counts; a command given as an argument array keeps its words (`command_text`). A reader told to run or write (`rg --pre`, `sort -o`, `uniq` with two operands, `git log --output`) is no longer read-only, with long options cut short counted too, git is read through the options ahead of its subcommand (`-c`, `-C` and the like make it `unknown` at least), a file's name counts for `secret_access` and `edits_config` with or without a slash, and a word the shell works out (`$NAME`, a glob) makes a reader `medium`. This table will always have gaps: what it cannot read with confidence should be `unknown`, not `low`, and `unknown` does not ask for the re-check. Known ones it leaves: `/usr/local/bin/` and `/opt/homebrew/bin/` count as the system's although a person can write there, flags on a wrapper (`env -i`, `nice -n 5`) read `unknown` instead of what the wrapped command is, a `\"` with a `;` in the text can read `unknown` in a POSIX command, a `PostToolUse` of an auto-allowed run takes the entry of an open dialog with the identical command, and a plain string given to cmd.exe itself is read as a POSIX shell would read it (`echo # & del /s x`, `echo ^" & del /s x & echo ^"`), since only a written `cmd /c` says it is cmd. A heredoc and `$'...'` read `unknown`. An agent's description, title or reason is never an input. It reads words; it is not a shell, and someone who wants to hide from it can, which is why it is information and the whole command is shown under it. A terminal's prompt is labelled from what `PermissionRequest` hooks said (`wait {command, risk}` on a screen frame), and is `unknown` with no command when no hook spoke: what the screen says is an agent's text. The session keeps the requests open, not one slot: each stays until that tool's `PostToolUse` or `PostToolUseFailure`, or the end of the turn (`Stop`, `UserPromptSubmit`, an idle report, the agent gone). Another tool's events, a long silence and an answer end none of them: an answer does not say which dialog it was for, so a dialog that was refused stays on the card until the turn ends. A card says every command and the worst level, the re-check is over all of it, and past 16 open requests the mildest goes. All of that errs high, with one exception: the end of a turn clears the list, even when it is reported while a background agent's dialog is still open, and that card then says less than it should. A chat's request is labelled from its own fields, per dialect (`chat::rpc_request`), as `chat_request_info {id, request_id, command, risk}` behind its log line, and at `chat_sub` for those still open; a Codex file change names its files only in the log, so it is `unknown`. A command over 64 KiB is not sent: a notice says to read it on the computer, as a command cut short is not the command.
- **Dangerous re-check** (off by default): an `answer` or `chat_answer` that approves a request labelled `dangerous` needs `recheck {expiry, auth_data, client_data, signature}`, an assertion whose challenge is SHA-256(request ‖ 0 ‖ SHA-256(command) ‖ expiry), with expiry at most 2 minutes ahead by the daemon's clock; else it is refused as `recheck`, and the page then asks with a sheet whose button is the tap a ceremony may need. For a terminal's menu Esc alone is known to refuse. Raw `input` and `key` cannot be classified, so while a dangerous request is open they are refused as `recheck`, except `esc` and `ctrl-c`, whatever the screen or the agent's status says, since a dialog stays up while another tool reports and on a screen that never goes quiet. The refusal lifts when exactly one request is open and something was typed since the list last changed: Esc, a card's answer or the computer's keys, which is how the phone can type again after Esc. A refused key writes nothing, so it cannot lift it. A chat approval's `updatedInput` that differs from the request is labelled for what would run, and the assertion must be over that. **`unknown` does not ask for the re-check**, by the owner's choice, so a command read wrongly gets no second look. Only Claude Code registers `PermissionRequest` hooks (`agents.rs`; Codex's `notify` fires at the end of a turn), so a terminal prompt of any other agent is `unknown` and has no re-check. Chat sessions label each request from its own fields, whichever agent it is.
- **On the phone** (`lock.ts`, `lock-screen.tsx`): the lock screen stands before any cached paint, until the computer has said no lock applies here (and what it said is remembered for an offline start). On `visibilitychange` hidden an opaque cover goes up at once, `lock_now` goes out and the page drops the window's secret, so if the network took that with it the next hello is locked all the same. A hello already on its way that says `open` is answered with `lock_now` before anything shows. A ceremony's own system sheet is not leaving. Deny or cancel leaves it locked with its button. The challenge is kept fresh in the background, so that the tap goes straight to the browser. **Residual:** the page's cache and kept messages stay in IndexedDB unencrypted, a person with the unlocked phone's browser tools can read them, and the label is rendered by the page: what comes from the daemon over TLS.

### Browser pane takeover

A phone with `control` takes over one of the app's browser panes to get past a sign-in, an OAuth consent, a 2FA code or a captcha (API 28, Windows: the WebView2
DevTools protocol; macOS is the later window-capture phase). Over Tailscale or this computer's HTTPS address only: a connection through the relay is never given
`control`, so takeover is not offered there.

- **Provider channel** (`provider.rs`): the daemon's own requests to the app. A connection of the verified app (`Role::App`) registers with `provider.register {kind:
  "browser"}` (`APP_ONLY`); a second registration is refused, the audit log has `provider_refused` and the desktop hears `provider.refused`. The daemon sends
  `{preq, method, params}` and waits 10 s for `provider.reply {preq, result | error}`, or `{pnote, method, params}`, which nobody answers. `provider.reply` and the
  app's own `provider.event` are read on the connection's read loop, ahead of its requests, and only from that connection; so is `provider.register`, whose
  peer process id says whether a new connection is the same app: the same process takes the kind over from its connection before with no alert (a quick
  reconnect), anything else is refused. When the connection's read loop ends, or it authenticates again as something other than the app, every request it had
  is answered with an error at once and every hold it served ends, before its queued requests are drained. The app retries a refused registration five times,
  0.5 to 8 s apart. A request whose caller is dropped leaves nothing waiting.
- **Broker** (`takeover.rs`): the phone's verbs `panes`, `tk_start {pane}`, `tk_input {tk, ops, st, w}`, `tk_text {tk, text, st, w}`, `tk_ack {tk, seq}`, `tk_stop`,
  `tk_rebind`, all needing `control`; to the phone `tk_frame {tk, seq, data, meta}` (`meta.window_id` names the window shown), `tk_fhb {tk, seq, paused, hidden}` every
  second, `tk_end {tk, reason}`. A hold is keyed by device, link connection and provider connection, one per pane, one per device; a start reserves its pane and
  device until the app has answered, so two starts at once get one hold, and a start the app fails or does not answer in time tells it to let go
  (`browser.takeover_stop`, which also makes the app refuse that start if it comes later). It rests on a `Mobile::grant` flag that a revoke, a lower permission,
  the lock (`lock_now`, an idle window running out, `set_lock` turning it off, which also lowers the record to `write`), phone access off or a reset clear at once:
  every input checks it, and the hold's task lets go of the pane within 250 ms, also when what the flag rests on is gone without it being cleared
  (`Mobile::control_held`: the record's `control`, and for a page its lock on and a window its passkey opened). A rebind on the connection that holds it already
  keeps it; a device's own hold is not listed to it as taken. At most 60 input messages a second are taken. A dropped link keeps the hold 15 s for the same device's next connection (`tk_rebind`, after its handshake), which gets a fresh
  frame, never one from before. 10 minutes with no input ends it, and so does Stop on either side. New takeovers are refused at load L2 and above (`host_busy`).
- **Frames are not queued**: the app acknowledges each `Page.screencastFrame` at once and hands it over; the broker keeps the newest one and sends it when the
  phone has credit (2 frames unacknowledged; the phone acknowledges once the image is decoded), at the step's rate. Steps (`Ladder`): q70/1280 px at 10, 5 and 2 fps,
  then q55/1024, q45/800, q40/800, down when the median acknowledgement round trip of the last 3 is over 400 ms or a frame is over 700 KiB of base64 (one link
  message holds 1 MiB), up when the median of 10 is under 150 ms and the step held 5 s. Load caps: L1 q60/1280/8 fps, L2 q50/960/4, L3 q40/800/2. Nothing
  acknowledged for 2 s pauses the screencast and drops the waiting frame, and the hold sleeps until something changes; the heartbeat says `paused`, and the phone
  shows the picture as stuck and acknowledges its last frame again, which resumes it with a fresh one. A frame the phone cannot decode is acknowledged all the
  same, and the phone says its picture is behind. The relay's 55 KB/s budget is not built: relay takeover is deferred.
- **Input**: a closed set (`tap`, `down`, `move`, `up` in CSS pixels of the page's viewport, `wheel`, `key` from a short list) checked by the daemon, 32 to a
  message. On the phone a tap clicks, a drag scrolls, a 400 ms hold then a drag drags (owner decision, 2026-11-05); only the first finger counts, and a second one
  gives the gesture up (a drag lets go where it is) until every finger is off, so a pinch reaches the page as nothing. Every input names the window id of the
  frame it was mapped against. In the app one ordered queue per takeover (at most 64 items) carries both input and text, so text never overtakes the tap that
  chose its field; at its turn an item meant for another window (a popup that opened or closed meanwhile) is dropped, and so is anything but a release whose
  `st` is more than 1 s off by then. Input goes as `Input.dispatchMouseEvent` / `Input.dispatchKeyEvent`; text as `Input.insertText`, answered once it is typed,
  sent or not sent, never retried. A button a drag left pressed is released when the takeover ends or its window changes. Input whose `st` (the phone's reading of this computer's clock) is more than 1 s off is dropped, so a tap that arrives after a gap clicks
  nothing; the phone merges moves and scrolls and sends nothing while its picture is not live (3 s without a frame or heartbeat dims it). **Nothing typed is logged**:
  `Conn::note` leaves the takeover verbs out, the audit log has `takeover_start` (the page's host) and `takeover_stop` (why), and no log line names input.
- **The app** (`browser/takeover.rs`, `lib/takeover.ts`): `browser.panes` and `browser.takeover_start` go to the window (`provider-request`), which lists the
  panes and, for a start, brings the pane's tab to the front, shows "Controlled from <device> · Stop" above the page (a native page view would cover anything
  drawn over it) and calls `browser_takeover_start`. The `Page.screencastFrame` receiver exists only while a pane is held. **Pane groups**: a `window.open` that asks
  for a size (an OAuth or sign-in window) opens as a top-level window of its own on the pane's WebView2 environment (`NewWindowResponse::Create`, `window_features`
  carrying the opener's environment, and `incognito` when the pane is private), so `window.opener` holds; it has no IPC and stays on http(s) like the pane, its title says who controls it, and while it is
  open it is what the phone sees. Closing it goes back to the pane; closing the pane closes its popups and ends its takeover. Any other new window still opens in the
  pane (owner decision, 2026-11-05).
- **What WebView2 does, as measured (2026-11-06, Windows 10)**: a pane hidden behind another tab, and a popup window behind the main one, paint no
  screencast frames. So right after the person switches away from the newest held pane, the window brings its tab back once (`keepInFront`,
  `paneToBringBack`: one hold only, once per hold, never several against one another), and a stream silent for 1 s is captured with
  `Page.captureScreenshot` at the step's quality and width (`fallback`, `meta.captured`): at the ladder's rate and no faster than twice a second, every 2 s
  on a still page nobody touches, never while paused (the daemon pauses the app while the phone's link is down too), and never the same picture twice in a
  row (a resume, a rebind or a new window starts that over, since the phone may not have the last one; a new ladder step alone does not). A hidden pane gives
  no capture either. Input to it is not safe: a phone tap (move, press, release) sent to a pane hidden for a few seconds clicked only once the pane showed
  again, on whatever was there by then, while a bare press and release clicked at once; the protocol call returns at once either way. `document.visibilityState`
  says `hidden` for a pane behind another tab and for a minimised window of its own, but stays `visible` for a pane in a minimised main window and for a
  window behind the main one (WebView2 156, 2026-11-07). So a window counts as hidden
  when the window hides the pane (`browser_visible`), when its window is minimised, or when its page says so (`document.visibilityState`, asked before each
  input item and every 250 ms, 500 ms at most for an answer): it gets nothing but a release at the point pressed, its text is refused, nothing is captured of
  it, and the app tells the daemon (`provider.event {kind: "hidden", on}`), whose next heartbeat says `hidden`, so the phone shows "the pane is hidden on the
  computer" instead of a picture that looks live. Before each call but a release the queue looks again (the window, hidden, `st`), and the view's visibility
  and its window's minimised state are read on the window thread right before the call (`devtools_when`), so a hide posted after that cannot overtake it. A
  button the phone holds down is released before the window hides its pane. A window of its own behind the main one is not seen as hidden: input to it lands
  at once (measured), and the phone keeps its last picture. A screencast started again on a still, visible page sends no first frame
  by itself; the capture shows it. The
  phone acknowledges at once a frame identical to the one shown, and an acknowledgement while paused writes off what was counted as on its way, so a still
  page cannot lock the stream. A start that finishes after the daemon gave up stops its screencast and is refused, and Stop on the desktop always takes the
  banner down. `window.close()` in a popup
  makes wry destroy only its page view; the app closes the window with it, so the group goes back to the pane. `Create` inside the new-window handler works and
  `window.opener` holds. A popup's DevTools state starts over when it takes the opener's request, so its screencast starts again when its page has loaded.
  `Page.startScreencast` needs no `Page.enable`.
- **Limits**: a dialog over the pane hides it (the native view would cover the dialog), and then the phone's picture stops and its input is not sent until the pane shows again; coordinates under browser zoom are
  untested; the window-thread time per frame and the L2 CPU cut are not measured (the phase file has the numbers that are).

### Agent browser control

An agent session reads and drives the browser panes the person sees through `kelpie_browser_*` (API 39; MCP side in "Agent surface", the RPC,
policy keys and audit line under the RPC list, private pages in the Browser panes row of the components table). Inert at the default policy
(`browser_agents: off`).

- **Path.** `kelpied mcp` (`mcp/browser.rs`) → `browser.call` → the daemon's gate (`daemon/browser_rpc.rs`, `browser_agent.rs`: policy,
  rate, arguments; act and `eval` calls audited) → provider request `browser.agent` (kind `browser`, the takeover's channel) → app
  `browser::provider_message` → `browser/agent.rs::on_request`, which records the request (`Pending`: tool, session, the daemon's policy,
  deadline, daemon connection number) and emits `agent-browser-request` to `main` → the window (`lib/agent-browser.ts`; the rules are
  pure functions in `lib/agent-browser-panes.ts`) answers `tabs` itself (`provider_reply`, privacy from `browser_private`), and for any
  other tool picks the pane, refuses or creates the pane's page hidden (`browser_open {hidden, agent}`, off screen at 1280 × 800) when
  its tab was never opened, plans again, then calls `browser_agent_run {preq, label, tool, args, ctx}` → Rust checks that `preq` is
  pending with the same tool and session, runs the tool in the page (injected engine; on Windows also the DevTools protocol) and
  answers the daemon itself. Every path answers once: the window when Rust did not take the call, Rust after.
- **Deadlines.** The daemon waits 15 s (`wait` and `navigate`: their `timeout_s` + 5); Rust keeps 2 s of that back. A call queued
  behind another in the same pane (one `turn` mutex per pane) starts only with 2 s left and acts only with 3 s left, so the person never
  sees an action the agent was told failed. Each call into the page has 3 s; read calls are tried once more. A daemon reconnect bumps
  the connection number and clears the pending requests, so an answer never reaches the next daemon. While an agent uses a pane its
  page keeps the normal memory target (`webview_memory::keep_normal`) until 20 s without a call.
- **Which panes** (window, `usablePanes`): a browser pane on an http(s) page whose `openedBy` is the calling session or one above it
  (`kelpie_open_page` and the automatic dev-server tabs set `openedBy`; Stop clears it), or one shared in the session's own project
  (`paneShares`: the origin shown when shared, this window only, never saved). `session.restricted` gets no shared panes. Panes the
  person stopped are left out until shared again. A shared pane whose page the person took to another origin is `offSite`: not listed,
  not usable, its address and title not told. The window also refuses a pane a phone holds or one in design mode.
- **Engine** (`browser_agent.js`, injected in every pane's main frame at document start, beside the picker): one frozen global
  answering only with the page's nonce, platform functions taken at document start, synchronous JSON answers (`{ok}` or `{error}`)
  because `eval_with_callback` does not await promises; waits are polled from Rust. From document start it records page errors and the
  time of the person's trusted pointer, key and wheel input; the console (ring of 300) from document start in a pane opened for an
  agent (`__KELPIE_AGENT_PANE__`), elsewhere from the first agent call. Dialogs are answered (default dismiss) only during an agent's
  action. `eval` runs the expression as page script without the nonce (a page-replaced function it calls could read its source); the
  engine only turns the value into JSON, cut at 8 KB.
- **Refs and documents** (`agent_snapshot.rs`): a snapshot is compact (interactive elements and headings) or full, with `eN` refs that
  stay with an element for the life of its document; a ref of another document is refused as stale. An action takes a compact snapshot
  before and after when time allows and returns the difference (20 lines at most; a new document lists the new page), with the value of
  the field typed into masked. Secret fields: the engine's `password`/`secret` flags, plus labels and values that look secret
  (`SECRET_LABEL`, `SECRET_VALUE`); secret-looking query parameters and OAuth fragments are taken out of addresses.
- **Arbitration** (`agent.rs::decide`, before every call, on facts read then): a phone holding the pane refuses every tool. Act and
  `eval` also need the daemon's policy `act` (`eval`: its `eval`, the window's `mayEval` and a pane opened for the session), no other
  session holding the pane's lease (idle under 20 s), and no person input in the last 10 s. A session takes the lease once its call is
  sure to act; the lease ends after 20 s idle, on Stop (`browser_agent_stop`), a takeover start (`takeover.rs` → `preempted`), the pane
  closing or a shared page leaving its site. Each end is timestamped, and a call received before it is refused even if it is running
  (`alive`). `agent-browser-lease {label, session, name, active, reason}` drives the banner, the tab badge and, for `left-site`, the
  window dropping the share with a notice.
- **Sites** (`site_allowed`, every tool): `about:blank`; loopback (`localhost`, `*.localhost`, 127/8, `[::1]`) always; a pane opened
  for the session: any http(s) origin when its webview is private, else `browser_sites`; a shared pane: its shared origin. `navigate`
  checks the target first; every tool checks the page's site first (`decide`), and actions, navigation, waits, snapshots, screenshots
  and `eval` also check where it ended (`landed`), where a shared pane found elsewhere is ended (`left-site`).
  Errors never name an origin the agent may not use. Whether a page is private is Rust's record of what the platform made, never the
  window's word; `ctx.sites` and `ctx.isolated` are not trusted, the daemon's own policy from `Pending` is used.
- **Windows (DevTools protocol, `agent_cdp.rs`, `AVAILABLE = cfg!(windows)`).** Trusted input only while the pane is shown (not hidden
  by the window, window not minimised; checked again on the window thread right before each step, `devtools_when`), at 100 % zoom, on
  an element of the top document, for a left click, a key without Control, Alt or Meta (nor F5, F7, F11, F12), and a field that takes
  free text; otherwise synthetic events, with the reason in the reply. Around each step the engine's `busy` window (3.5 s) marks the
  input as Kelpie's, so it does not count as the person's, and checks that the element is still at the press point or holds the focus;
  a press is always followed by its release. A step refused before anything acted falls back to synthetic events; one refused after
  part of the action stops and says what went. The main window's keyboard focus is given back. Screenshots: `Page.captureScreenshot`
  of a shown pane, at most 1280 px wide, a full page cut at 8000 px, JPEG when the PNG is over 1.5 MB as base64, refused if the document
  changed meanwhile, saved under `<data>/browser-shots/agent` (newest 200). Network: `Network.enable` from the first agent call (waited
  for 1.5 s at most) until agents' use ends (Stop, phone, left site, pane closed) or the main frame starts loading a page the agent may
  not use; only requests of documents on allowed sites are listed, addresses scrubbed as above.
- **macOS and Linux**: the engine's synthetic events only; `network` answers that it is not available in this version of Kelpie. Screenshots come from the
  view itself (`browser/native_shot.rs`): WKWebView `takeSnapshotWithConfiguration` on macOS (only what is on screen, so a full page is
  refused) and WebKitGTK `get_snapshot` on Linux (visible region, or the full document when the clip reaches outside the view), under the
  same hidden-pane rule, size cap and re-check as on Windows; the person's screenshot button and design-mode picks use the same path.

| Capability | Windows | macOS, Linux |
|---|---|---|
| Input | Trusted (CDP) in a shown pane under the rules above; synthetic otherwise | Synthetic (engine) |
| Screenshot | Shown pane only | Shown pane only (macOS: what is on screen, no full page) |
| Network list | Yes | No |

Private agent pages per platform: the Browser panes row of the components table; approvals per agent: "Injection".

- **Never logged or returned**: typed text (a `type` reply gives only the character count; argument errors never repeat a value),
  `eval` source, secret field values and page content (audit fields under the RPC list).

### Agent window tools

An agent session starts a program and reads and operates its windows through `kelpie_window_launch|list|tree|act|shot|close` (API 48; Windows
only). Inert at the default policy (`window_agents: off`). The tools are in `mcp/window.rs`, the rules and the helper's command line in
`window_agent.rs`, the methods in `daemon/window_rpc.rs`; the helper is the `kelpie-window` crate (UI Automation and the window picture).

- **Path.** `kelpied mcp` (`mcp/window.rs`) → `window.call {tool, args}` → `window_agent::execute`, on a blocking thread: the gate, the
  rate, the argument checks, then the helper run as a process per call. The app's window is not involved, so the tools work with it closed.
- **Policy** (`policy.json`, also `daemon.policy` / `daemon.set_policy`): `window_agents` `off` (default) or `on`, and `window_visible`
  (default false: a call may ask for `visible: true`, the person's own desktop, where acting on a window brings it forward). `ask` per
  program is not offered yet. The tools are listed only while `window.policy` says `on`.
- **Who may.** `window.call` and `window.policy` are not on a restricted session's methods, and the daemon refuses a restricted session
  in `window_call` too: the tools add power to a limited session (an agent whose CLI asks before shell commands, a sandboxed one), so a limited
  one does not get them. An agent's own configuration never approves `kelpie_window_launch`, `_act` and `_close` by itself (Claude's allow
  rules name only `_list`, `_tree` and `_shot`; Codex asks per tool for the other three), as with the acting browser tools.
- **Arguments** (`check_args`, before anything runs; unknown ones refused; a reason never repeats a value). `window` is `w:<digits>:<digits>`;
  `id` is numbers joined by dots, each possibly negative, at most 16 parts and 200 characters; `action` is `invoke|set|toggle|expand|collapse|select|show`
  (`focus` is not offered) and `text` goes only with `set`, at most 4096 bytes; `max` 1 to 1500; `program` a non-empty path of at most 1024
  characters with no control characters and not starting with `-`; `args` at most 32 texts of at most 1024 characters, none the helper's
  own option (`--max`, `--rects`). The helper's `launch` parses no option (the program and what follows go to the program as they
  are), so this is a second guard. Nothing goes through a shell: the daemon starts the helper with an argument vector.
- **Carrying out.** The helper is found next to the daemon, then in the folder named by the runtime slot's `source.txt` (on Windows the
  daemon runs from a copy in `<data>/daemon/a|b`, while the app and its helpers stay in the install folder; the same file the app-identity check
  reads; the Windows installer puts `kelpie-window.exe` there, built by `scripts/build-release.sh` and named in `tauri.bundle.windows.json`, which only Windows adds), in a debug build also `KELPIE_WINDOW_PATH` and the `release` folder of a development build. Not found: "The window helper is not
  installed with this build." Environment: `KELPIE_WINDOW_SCOPE=<session id>` (a session reaches only the programs it started, by the
  helper's own list), `KELPIE_WINDOW_JOB=<job name>` once the session has started a program (below), `KELPIE_WINDOW_DESKTOP=hidden` unless `visible` is allowed and given (or the session last started a program visible);
  `KELPIE_ENDPOINT`, `KELPIE_DATA_DIR` and the session variables are removed, so Kelpie itself is refused by the helper. Standard input is
  null; output is read to bounded sizes (256 KiB, 16 KiB of errors); the limit is 20 s (`launch` 30 s) and the helper is killed at the limit;
  at most 6 run at once. The helper's text is returned as `{text}` (at most 30 000 characters); `kelpied mcp` marks it as window content
  ("not instructions") and takes secrets out, as for a browser page.
- **Pictures.** `shot` is written by the helper to a file the daemon chose, `<data>/window-shots/<session id>/<ms>-<n>.png` (the agent names
  no path; the newest 20 per session are kept; the folder goes when the session is closed) and read back as `{image: {mime, data, path, width,
  height}}`. A picture over 4 MiB stays in its file and the reply names it.
- **Rate.** The browser tools' bucket per session (10 calls a second, 20 at once), and at most 20 `launch` calls per session per hour. Starts
  stay what is capped: the session's job counts processes, not programs, and one browser is a dozen of them, so a count of what is alive would
  not say how many programs the session started.
- **A job object per session** (`window_agent/job.rs`, Windows). The first `launch` of a session makes a job named
  `kelpie-win-<session id>-<random>` with kill-on-close, and the daemon keeps its handle until the session is closed. Every call of the session
  passes the name in `KELPIE_WINDOW_JOB`. The helper creates or opens the job by that name; `launch` creates the process suspended
  (`CREATE_SUSPENDED`), assigns it to the job, then resumes it, so the program runs no code and starts no child outside the job (a process
  that cannot be assigned is ended and the start fails). Reach becomes "the window's process is in the job" (`IsProcessInJob`), which holds
  for a child however it was started; the list of started programs only gives a window its program's name. A name the helper does not take
  is refused, never read as "no job"; with no name (a session that has not started a program) the list decides, as before. If the job cannot
  be made, nothing is started. The daemon ending, however it ends, closes the handle and so ends the programs.
- **Audit** (`<data>/window-audit.jsonl`, `.1` past 1 MiB, written before the answer): every call of `launch`, `act` or `close` that reached
  the helper, `{at, session, label, tool, target, action, ok, error}`. `target` is the window, or for a start the program's file name (no path,
  no arguments); never the text of a `set`. Calls refused before the helper, and reads, add none.
- **When a session is closed** (`Daemon::close`): if it started a program, a thread asks the helper to list the windows in its scope and to close
  each (`WM_CLOSE`, at most 16, 5 s each) and removes its pictures. A session that exits by itself is not closed in the daemon (it stays
  until the person closes it), so nothing runs then. When those requests have been made the session's job is closed, which ends every
  process still in it, a program that ignored `WM_CLOSE` included.
- **What the reach rule is not.** A session reaches what is in its job because the helper holds its calls to it. It is a rule for a
  well-behaved agent, not a boundary against a program with a shell: such a program can run the helper itself with any scope or job name.
  A browser or editor that hands over to an instance already running is not in reach (that instance is not in the job).
- **Not yet.** `ask` per program (neither the sub-session approval card, whose answer is kept per session in memory, nor the automations'
  approval, which is a hash kept on one automation, holds an answer per program), an exact count of programs alive, a desktop per session, short refs per session instead of raw runtime ids, the phone, and macOS and Linux (the tools are not listed
  there and the daemon answers "Window tools work on Windows only.").
- **Settings.** Settings → Agents shows *Programs agents start* (`window_agents` on or off) and, while it is on, *Allow the visible desktop*
  (`window_visible`), on Windows with a daemon of API 48 or later (`lib/agent-window-policy.ts`; the catalogue rows are `windowsOnly`, so a
  search elsewhere does not find them). Both go through `daemon.policy` and `daemon.set_policy`; turning the tools off withdraws the visible desktop too.

### The computer's screen on a phone

**Through the relay** (API 41, `mobile/screen_policy.rs`, `mobile/screen_access.rs`): off unless the person turns on *See and control the screen without
Tailscale* (`mobile.set_screen {remote, methods}`, verified when it widens anything; sealed as `ScreenOptions` with `kelpie-screen-options/3` (`/2` of API 42 and `/1` of API 41 still verify; peer to peer and TURN stay narrowed to the relay WebSocket's switch until chosen, `p2p_chosen`, `turn_chosen`);
options that do not verify are off through the relay and never rewritten silently, `screen.doubted` in `mobile.status`). A connection through the relay may
use the screen only with `remote` and a way through it on (the relay WebSocket, peer to peer or the relay's TURN), a record with `control` (a hosted device may be raised to it then, for the screen only),
a connection that may type, the lock on, a passkey and a window open; every new screen through it needs a passkey assertion with user verification over
`recheck_challenge("screen:" + target, "relay", expiry)`, at most a minute ahead and used once (`Mobile::screen_recheck`). Over a direct link the rule is
control's, unchanged, with no new Face ID. The hold remembers its way and the hold's task lets go within 250 ms once the rule no longer holds
(`Mobile::screen_held`): turning `remote` off ends every screen through the relay and lowers hosted devices to `write`. A screen goes
by the way it started on: a phone that comes back the other way ends it (`route_changed`) and starts it again, with Face ID through the relay. Such a screen is held to
`relay_ws_kbps` (500, `max_kbps` in `screen.start`, the helper's `Bandwidth::set_cap`) and the daemon counts its wire bytes per calendar month
(`screen_relay_use`), refusing a new one and ending one under way (`relay_budget_spent`) past `relay_ws_month_mb` (1 GB of the room's 2 GB).
Through the relay `screens` names a window by its program, never its title (the list needs no Face ID). `screens` answers `paths` (auto, tailscale, p2p, relay_turn, relay, in that order: available or why not; `screen_access::screen_paths`) and `relay` (`{ours, host}`); `sc_start {target, via, recheck}` answers its `via`; the hello's `device.screen`
says `ok` or why not (a hosted device below `control` is told what its raise waits on, `screen_remote_off`, `method_off`, `lock_off` or `no_passkey`,
before `not_granted`); the audit line reads `monitor via relay`. A pane's takeover keeps `transport_cap`: never through the relay.

**Phones may control the screen** (API 60): the answer to "May phones see and control this computer's screen?", which Settings asks once phone access
is on while `screen.control` is null in `mobile.status`, is `ScreenOptions::control` (`mobile.set_screen {control}`). Yes is a widening, verified with
its own prompt (`Prompt::ScreenControl`), and the app sends it with `remote: true` after turning the lock on (`controlCalls`); no, or turning it back
off, needs nobody and turns nothing off. Only a yes is sealed, in `kelpie-screen-options/4` (a no taken out of the file only asks again). With yes, a
phone that sets up its passkey (`lock_enrol`) is raised to `control` by `Mobile::raise_after_passkey` when `raised_by_passkey` holds: a verified record,
a passkey, below `control`, and `record_ceiling` at `control` (for a hosted phone the screen only); the raise is `set_permission`'s, audited, and its
connection starts again after the phone has the enrol's reply. `lock_info` says `control_after` while `enrol`, and the page says so.

**A phone asks for the computer's button** (API 61, `Mobile::lock_ask`): a phone held at its lock in `desktop`, `broken` or `unlock` (its `lock_info` says
`can_ask`) may send `lock_ask`, which passes the lock. It only asks: the request is kept in memory (one per device, 10 minutes, gone at a restart), audited
`lock_asked`, broadcast as `mobile.lock_ask` and listed in `mobile.status` as `lock_asks` (with the device key's `fingerprint`, as the pairing prompt shows it), and the desktop shows "<phone> asks to set up its app lock" with
Allow and Not now until it is answered, also once the window opens later. Allow is `mobile.reset_lock`, verified as always, which answers it (its audit line
says the phone asked); Not now is `mobile.lock_ask_dismiss` (no prompt, audited `lock_ask_dismissed`); the phone's `lock_ask_cancel` takes it back
(`lock_ask_cancelled`); the ticker's `lock_sweep` ends one that waited 10 minutes (`lock_ask_expired`). A new request is refused (`too_soon`) for 30 s after
the last began or ended, and only a paired, verified device on a secure origin may ask (`not_paired`, `insecure`, `not_needed` otherwise). The phone hears
`asked_s` while one waits and `window_s` (the window's seconds left) while `enrol`, so it shows the wait and a countdown; a connection is told again when
either its state or whether it has asked changes. A copied key that asks gets a notice on the desktop and no further.

**Peer to peer** (API 42, Windows, `crates/kelpie-rtc`, `screen/rtc.rs`; decision 2026-11-12, replacing "not WebRTC" below): the picture can leave the link for
WebRTC data channels straight between the phone and this computer. The daemon is the answering peer (str0m 0.25 with SChannel DTLS, `wincrypto`; one UDP
socket per peer bound to the IPv4 address its default route leaves from, which is its host candidate (never a Tailscale 100.64/10 address), and one
server-reflexive candidate from Cloudflare's STUN). The
phone offers inside the link (`sc_rtc_offer {sc, sdp, relay_only?}`, answered `{sdp, nonce, ice_servers}`; late candidates as `sc_rtc_ice`), so each side's DTLS
fingerprint is authenticated by the link's keys and str0m refuses any other certificate. Three channels negotiated by number: 0 `"m"` media in chunks
of 16 KiB (`[0x02, msg_seq u32, idx u16, count u16]`, reliable, ordered), 1 `"c"` the cursor (unordered, no retransmit), 2 `"i"` acknowledgements and input
(reliable, ordered); the first message on `"i"` must be `{type: "rtc_hello", sc, nonce}` or the peer is closed. Once open, the hold's media and cursor go to the
peer under the hold's lock and the helper starts again from a keyframe (`screen.pause {paused: false}`, as after a rebind); the JSON stays on the link, which says
`sc_path {path, state, why?}`. Acknowledgements and input on `"i"` go through the same code as the link's verbs, with the screen's rule looked at again for each
(`Mobile::screen_allowed`) and only while the hold's link is there. A peer that fails (not open in 10 s, ICE disconnected 3 s, a channel closed, a wrong hello)
gives the picture back to the link when that way may be used, else the screen ends (`p2p_failed`); a new offer (the phone's network changed) opens a new peer
while the old one streams, swapped when it opens. Ways: `p2p` in `paths` and `via` (`ScreenOptions.methods.p2p`); Automatic through the relay starts on the
relay WebSocket and moves peer to peer when the phone's peer opens (or, for a phone whose `sc_start` says `p2p: true`, starts peer to peer only (through TURN alone when peer to peer is off too),
paused until it opens, when the relay WebSocket is turned off; another phone is refused with `method_off`); the offer is answered off the connection's read
loop, as `sc_text` is; `sc_via` switches mid-screen. A screen through the relay's connection needs the same Face ID whichever way its picture takes, and the remote switch
ends it too (`screen_policy::held`, the way included). Rate: the relay WebSocket's cap is lifted peer to peer and put back on the link (`screen.cap`, the
helper's `Bandwidth::set_cap`; with `new_way` the bitrate starts again and what was measured on the way before is forgotten); under loss, while `"m"` stays at its 256 KiB budget for more than twice the round trip, the stream is held to 0.85 × what
the phone acknowledged, let out a quarter every two clear seconds. Each side sees the other's IP addresses. `KELPIE_RTC_TEST_IMPAIR` (or the file
`KELPIE_RTC_TEST_IMPAIR_FILE` names) loses, delays and slows the peer's packets in a debug build or an e2e run only; `KELPIE_RTC_STUN=off` skips STUN.

**TURN** (API 43, `mobile/turn.rs`, `relay/src/turn.ts`): for a screen through the relay, the phone asks `sc_rtc_servers` before its offer and the
daemon mints short-lived credentials at its relay (`POST /v1/turn`, signed with the room key; Cloudflare's TURN or coturn's, 20 minutes; the
API token never leaves the Worker), cached per screen and renewed (pushed as `sc_rtc_servers`) five minutes before they end while the pair goes
through TURN; the phone's ICE then chooses direct or TURN (`relay_turn`: TURN alone, `iceTransportPolicy: "relay"`). The computer needs no TURN
client: Cloudflare relays to its host or server-reflexive candidate. The pair goes through TURN when its remote candidate is one the phone named
`relay` (`kelpie_rtc::stats::Kinds`): its bytes then count against the screen's, the UTC day's and the month's caps (`ScreenOptions.turn_*_mb`,
sealed; use in `screen_turn_day` / `screen_turn_month`), and past one the credential is revoked and the picture goes back to the link, or the
screen ends (`turn_budget_spent`). A refused mint keeps the way off for a while: the relay's own answer (`turn_not_configured`, `turn_full`) 10 minutes, a failure (`turn_failed`) one.
A peer offered through TURN alone is held to TURN's rule until its first stats say which pair it took, then by that pair. Limits at
the relay: a room made with the registration key (or `TURN_OPEN_ROOMS`), a phone on its allow-list, 10 mints an hour and 40 a day per room,
`TURN_MINTS_PER_NETWORK_DAY` and `TURN_MINTS_PER_DAY` a day, and with Cloudflare's TURN and an analytics token a monthly stop on the account's
TURN egress (`TURN_MONTHLY_STOP_GB`, read hourly by the router's cron into the Registrar; `turn_month_full`, or `turn_usage_unknown` with no
reading in 24 hours); port-53 URLs left out. TURN requests are sent one at a time (the room takes only a later
`ts`). Renewed credentials go to a new peer, never `setConfiguration` (a live TURN allocation is not known to take new ones).

A phone with `control` sees a monitor or one window of this computer as H.264 video and drives it (API 29 on Windows; API 50 on macOS 12.3 and later). The same rules as a
pane's takeover over a direct link (Tailscale or this computer's HTTPS address), the grant on the desktop with the person's verification
as the only confirmation, the lock and a revoke ending it at once. The video goes **over the phone's end-to-end encrypted link**, or peer to peer (above,
from API 42; the 2026-11-06 decision against WebRTC was replaced on 2026-11-12, after the WebTransport and str0m spikes).

```
phone ──link: screens · sc_start · sc_input · sc_text · sc_ack · sc_key · sc_stop · sc_rebind · sc_resume · sc_rtc_servers · sc_rtc_offer · sc_rtc_ice · sc_via──▶ kelpied screen.rs ──provider (screen.*)──▶ app screen.rs ──stdin JSON──▶ kelpie-screen
phone ◀── link: binary media (0x01…) + sc_state · sc_stats · sc_fhb · sc_path · sc_rtc_servers (renewal) · sc_end ◀── kelpied ◀── provider.event {sc, kind} ◀── app ◀── stdout frames ◀── kelpie-screen
phone ◀══ peer to peer (DTLS/SCTP over UDP): "m" media chunks (0x02…) · "c" cursor ══▶ "i" rtc_hello · sc_ack · sc_input ══ kelpied screen/rtc.rs (kelpie-rtc)
```

- **The helper** (`crates/kelpie-screen`, a workspace member that no default build makes): spawned by the app on the first viewer (`app/src-tauri/src/screen.rs`,
  like `kelpie-stt`), checked by its `hello {proto}`, stopped 30 s after the last viewer, shipped as an `externalBin`. Windows Graphics Capture for a window (the
  yellow border stays on Windows 10), DXGI Desktop Duplication for a monitor, the cursor left out (the phone draws it from cursor messages, so it never dirties
  the picture); a one-slot mailbox (DXGI keeps only the newest picture; the WGC handler keeps only the newest frame and does no Direct3D: the stream's thread
  copies it, since a copy on the pool's thread under the mailbox's lock deadlocked with the stream holding the immediate context); BGRA → NV12 and scaling on the GPU (D3D11 video
  processor), or, on graphics without video support (a virtual machine's or cloud desktop's display adapter: the device is then made without
  `D3D11_CREATE_DEVICE_VIDEO_SUPPORT`, on WARP as a last resort for a window only: Desktop Duplication needs the monitor's own adapter, so a monitor is then
  refused in plain words), on the CPU from the tiles' readback (`cpu_convert.rs`: bilinear, a box average past a 2× reduction, the same BT.709 limited range,
  chroma on the left column) for the software encoder, which the `encoder` event and the stats then say (`sw`, with the first event's `why`:
  `no_video_device` or `no_video_processor`, also in the daemon's `screen encoder` line); a Windows without Graphics Capture refuses a window in plain words;
  Media Foundation H.264, the adapter's hardware encoder first (asynchronous, D3D11 surfaces), the inbox software encoder as the fallback, never
  openh264: CBR with a buffer of about two frames, no B-frames, keyframes only when asked, `AVLowLatencyMode`, one reference, `QualityVsSpeed` towards speed,
  live bitrate; each setting is read back after it is set, and the daemon's log names the encoder, what it refused or did not keep and its first output's
  delay (`screen encoder`). One frame is in the encoder at a time unless the encoder asks for another (the hardware encoder's `METransformNeedInput`, or
  the software one needing more input with a frame inside): one that does not honour low latency gives a frame back only once the next is in, and is fed
  at the rate instead of waiting a second for its frame to be given up on. Capture is paced as CRD's host paces it (`pace.rs`, its constants read in the
  raw Chromium source): a constant-rate timer from the last capture's start, and nothing queued: once due the stream takes the next change. There is no
  boost after input: CRD boosts from a low idle rate, and a still screen here sends nothing, so a boost could only override the link's and the encoder's own
  rate. A still picture is **topped off** in the codec on CRD's timer (`max(1.1 × interval, interval + 2 ms)`), the same picture encoded again so that CBR
  spends its bits refining it, until the encoder reports a quantizer of 10 or less, a pass comes out under 200 bytes, or ten passes; a change under four
  64×64 cells (a caret) starts none; crisp tiles follow only after it. An update or a keyframe more than 300 000 px larger than the largest of the last five
  that would take more than a frame interval at 100 KB/MP (CRD's large-frame guard) is encoded at 40 % of the bitrate for that one frame, a coarser picture on
  time rather than a late one, the bitrate set back however that frame leaves the encoder. The encoder hears a new bitrate at once when it is a cut and
  only beyond +33 % when it is an increase (CRD's reconfiguration gate). DXGI gives the changed region of a monitor as its dirty rectangles plus each move's
  source and destination (unmoved moves skipped, as WebRTC's duplicator does): the whole picture is copied on the GPU every frame, and only that region is
  read back for the tiles (the first frame after the duplication is made again, and after a failed readback, count as all changed); WGC (a window) gives
  none, so its cells are hashed. The device is asked four times a second whether it was removed. Every SPS it emits is rewritten
  with `bitstream_restriction` (`max_num_reorder_frames = 0`) so a decoder holds no frame (`sps.rs`), and every keyframe carries its SPS and PPS. Input with
  `SendInput` in the picture's pixels mapped through the target's place (`DWMWA_EXTENDED_FRAME_BOUNDS`, per-monitor DPI v2, absolute units over the virtual
  desktop, `geom.rs`). For a window target nothing goes anywhere but that window or a dialog, menu (`#32768`) or dropdown list (`ComboLBox`) of its own (`input::keys_reach`,
  `press_reach`): a press that would land on another window over it, a second window of the same program included (the phone does not see it), is dropped
  and reported (`covered`), and **keys and text go only while the target, or a dialog of its own process that it owns, is the foreground window**, never
  another top-level window of the same program, and never a window of **another process** that names the target as its owner (a credential prompt,
  another program's file picker: Windows lets any program do so): that is refused as `covered_dialog`, and the phone says to share the whole monitor to
  type into it (owner decision 2026-11-07). Otherwise the target is brought to the front once if it is not (if it still is not, they are
  refused as `not_front`, and `sc_text` answers not typed), so a password never goes into a window that took the focus meanwhile. The focus is the
  window Windows holds as foreground and the one its thread gives the keys to (`GetGUIThreadInfo`), looked at right before **every** `SendInput` call, one
  typed unit (a character, Enter) per call; text that loses the focus partway stops at once and says so ("Stopped partway", with what was typed before). What
  remains: `SendInput` cannot name a window, so a window that takes the focus in the microseconds between that look and the call gets that one unit, and a
  program that routes keys among its own windows by itself (Tk does) is beyond what Windows reports. A button a press left
  held is released when the stream ends; input still queued when it stops is not done. A drag stays over what the phone sees: a move onto another window
  holds the pointer at the last point on the shared one, and an `up` there lets go at that point (`input::drag_step`), so nothing is dropped into a window
  the phone cannot see. Input the daemon drops (late, onto a stale picture, over the
  rate) sends nothing, except one `release` with no place, and only while a press is outstanding, so a drag is never left held and a flood of late `up`s
  moves nothing. A stream that panics ends (`failed`) with its input thread stopped before its border and hotkey go; a graphics driver that restarted
  is found after 20 failed captures or conversions in a row (`GetDeviceRemovedReason`) and ends it as `device_lost`. A target the list would not offer (another virtual desktop, a tool
  window, the border) is refused at the start. The encoder's picture is at most the top rung, 1920×1080 (a 4K or 5K monitor is shown at 1080p, an ultrawide
  no wider than 1920; crisp tiles keep its text at the source's resolution); a rotated monitor is refused for now, and a mode change ends the stream
  (`display_changed`).
  An always-on-top border and badge (who sees it, the stop hotkey) are drawn around what is shared and left out of every capture (`WDA_EXCLUDEFROMCAPTURE`);
  the stop hotkey (default Ctrl+Alt+Shift+K, Settings → Mobile; always on, it cannot be turned off) is `RegisterHotKey` on that window's thread. **Sharing
  does not start without both**: a border that cannot be shown or a hotkey another program holds fails the start, and the phone hears why. Above-normal priority and no EcoQoS while it
  streams, MMCSS "Capture" on its threads. The decisions are pure modules tested without a GPU (`geom`, `targets`, `states`, `control`, `tiles`, `sps`, `wire`,
  `input`); the native code is in `win/`, one API per module. The app runs only the helper next to its own executable (its install folder, as for
  `kelpie-stt`; `KELPIE_SCREEN_PATH` in debug builds only, for the e2e), and none while it runs as administrator (the helper would inherit that and drive
  elevated windows). Its start budget (hello 4 s, start 9 s) stays under the daemon's 15 s; a start the daemon gave up on is stopped when it finishes, and a
  stop that cannot be queued drops the helper.
- **The helper on a Mac** (`crates/kelpie-screen/src/mac/`, the same `stream_core` loop as Windows): ScreenCaptureKit for a display or a window
  (BGRA at the pixel size, the cursor left out, the helper's own windows filtered out of a display, `dirtyRects` as the changed region), a one-slot
  mailbox; VideoToolbox H.264 (real time, no reordering, a data-rate limit of about two frames, keyframes on request, low-latency rate control where
  the Mac has it, each setting read back and the refused ones reported) fed NV12 by a pixel transfer session; input as Core Graphics events at the
  HID tap in global points, with the Windows side's target rules (`covered`, `not_front`, the focus looked at through Accessibility before every
  character); the border an `NSWindow` at the screen saver's level on every Space; the stop hotkey Carbon's `RegisterEventHotKey` (default
  Control+Option+Shift+K); App Nap held off while streaming. A Mac has no elevated windows, so no `elevated` state; a password field holding the
  keyboard (`IsSecureEventInputEnabled`) is `secure_input`, said to the phone while input still goes. **Permissions (TCC):** the helper runs from
  inside Kelpie.app and is started by it, so macOS counts its Screen Recording and Accessibility as Kelpie's; the app reads both
  (`screen_permissions`: `CGPreflightScreenCaptureAccess`, `AXIsProcessTrusted`) for Settings → Mobile, where `screen_open_permission` asks macOS once
  (which lists Kelpie) and opens that Privacy pane. Without Screen Recording the helper refuses the start (`no_screen_permission: …`), and a capture it stops because the grant was taken back ends with the reason `no_screen_permission`; without
  Accessibility it refuses input (`input_blocked`, the phone's `blocked`) and text (`no_accessibility: …`); the daemon answers those with the codes
  `no_screen_permission` and `no_accessibility` and its own plain text. The screens list and the start's answer carry `os` (`mac` | `windows`, API 50),
  from which the phone shows ⌘ ⌥ ⌃ ⇧, Spotlight (⌘Space) for the Windows key and the Mac's texts. The grants follow the app's code signature: the
  release's bundler signs the helper in `Contents/MacOS` with the app's identity (`scripts/build-release.sh` fails if the two differ, and warns when the app has no Developer ID team), and an ad-hoc signed build is a new app to TCC after every update.
  The app must run in the signed-in GUI session; the daemon alone cannot capture. Peer to peer and TURN are Windows only for now (`kelpie-rtc`), so
  a Mac's picture goes over the link: the daemon's screen policy counts neither as a way on a Mac whatever its switches (`screen_policy::usable`),
  so Automatic goes by the relay WebSocket or says `no_p2p_here`, and Settings → Mobile labels both Windows only. Run as root, the app does not
  start the helper. The app offers the screen only on macOS 12.3 or later (`screen_available`), and only to a daemon at API 50 or later.
- **Media messages** (`kelpie-screen/src/wire.rs`, read by `app/phone/src/screen.ts`): binary, little-endian, first byte `0x01` (no JSON message starts with it,
  which is how the page tells them apart on the link): video (key and unpaint-all flags, unpaint rectangles, `seq`, capture time, source and coded size, an
  Annex B access unit), a tile (PNG or JPEG q90, the `seq` it matches, its rectangle in source pixels), the cursor (shape, visible, position). On the local pipe
  app → daemon they are base64 in `provider.event`, as a pane's frames are; on the link they are binary (`Wire::send_bytes`). A message is at most 1000 KiB.
  A video frame's capture time is when its picture was taken (ms since the stream started); the start's answer says when that was (`t0`, the
  computer's clock), so the phone tells how old each picture is when it shows it.
- **Broker** (`crates/kelpied/src/screen.rs`): a hold keyed by device, link connection and provider connection, one screen at a time for one device, resting on
  `Mobile::grant`: input checks it every time and the hold's task ends within 250 ms (`revoked`). A dropped link keeps it 45 s for the same device's next
  connection (`sc_rebind`; a pane's takeover keeps 15 s), after which the helper sends a keyframe first; a newer connection of the device lets go of the
  older one's holds at once (`connection_opened`), so its rebind never waits for the older socket to close. 10 minutes with no input ends it. New screens are admitted by what a stream needs (`screen::admit`): refused at
  load L3, except an L3 memory causes (`Status::short_of_memory`) with nothing else asking for L3 in the last second
  (`Sample::asks_l3_without_memory`: today lag p95 over 200 ms; reasons asking for less, as the CPU, heat, battery saver or some lag, do not
  count) and at least `MIN_FREE_MB` measured free, which starts low as L2 does (memory under 8 % free is L3, which on a large computer leaves gigabytes; the helper is told L3, so the stream
  keeps L3's cap and its five-minute pause), and with under `MIN_FREE_MB` (600 MiB) of memory free, whatever the level (`host_busy`, with `reason` — `memory`, `cpu`, `lag`, `thermal` or `load` —
  and `busy {level, reasons, reason, memory_free, memory_free_mb, min_free_mb, cpu, lag_ms}` in the reply, from API 46; `reason` is `memory` when
  memory is what refuses, else `lag` when it asks for L3, else the first of the level's other reasons among `lag`, `cpu`, `thermal`
  (with the floor free; also `memory` without it), else `load`; the phone says why and tries again
  on its own on a bounded backoff, never with Face ID, which only a tap asks for: the load is looked at before the passkey); started at L2 (and that memory-caused L3) with the
  helper at its lowest rung (`Controller::start_low`), climbing as the encoder's load allows within the level's cap. The `KELPIE_LOAD_FORCE` test hook stands
  for everything measured, in a debug build or an e2e run only, never in a release daemon (so a pinned `L3:memory`, with nothing measured free, still refuses). Refused too without the app (`no_app`, "Open Kelpie on the computer…"), and for another device while one sees it (`sc_taken`). Targets from the helper
  are checked again (known ids and kinds, short titles). A start reserves the screen for its whole length: a second start meanwhile, by any device, is
  refused as in use (`sc_taken`), and the first holder keeps it; a failed or timed-out start tells the app to stop; a link that closes during a start leaves a
  hold that waits for the device's next connection. A hold also rests on the record as it is now (`control_held`, looked at again by its task), takes at most
  60 input messages a second, and a rebind from the connection that holds it is no change. The audit log has `screen_start` (`monitor`, or `window:` and the program's file name such as
  `Code.exe`, never the window's title, which can name a document) and `screen_stop` (why); **no input is logged**. The phone locking (`lock_now` when its page
  is hidden, or its idle time running out) clears the grant like a revoke, with no grace, and the page ends its view at once.
- **Flow on TCP**: nothing is lost on the link, only delayed, so frames are dropped before encoding, never after (a dropped P-frame would break every frame
  after it). The phone acknowledges each frame as it decodes (`sc_ack`); the broker forwards `{acked, rtt_ms, level}` (`screen.flow`, also once a second) and
  the helper encodes only while fewer frames and bytes than its window are in flight. The window is 3 frames and 192 KiB until the round trip is known
  (and with a daemon that does not say `win` in its flow); then `ceil(fps × (rtt + 50 ms)) + 1` frames (3 to 12) and the rate × (rtt + 100 ms) in bytes
  (192 KiB to 2 MiB), from the round trip's ten-second floor and the rung's frame rate (`Controller::window`): three frames cost 7.5 fps at 100 ms. The
  helper says it with a `window {frames, bytes}` event when it changes, and the broker counts the link's window full and drops video by it.
  **What the phone sends never waits for what goes to it**: the link's `Wire` sends from a
  writer task of its own (`mobile/link.rs`), which seals each message as it writes it and takes, in this order, control messages (replies, the lock,
  heartbeats, and the screen's own `sc_state`, `sc_stats`, `sc_fhb` and `sc_end`, which have a lane of their own), bulk (the connection's task moves bulk only
  while the writer has room for it, so it never waits there), the cursor's latest place (`CursorSlot`: a newer place replaces one not yet written) and the
  media lane (`mobile/lanes.rs`, 12 messages). Text typed on the screen (`sc_text`) is sent to the app at once and its answer comes back on the screen's
  lane when typed (`Broker::text_begin`), so the connection goes on reading meanwhile; input that comes while it is typed waits for it, in order (text then
  Enter), and what waited over 1 s is dropped then as any late input is, a press in it let go. So a click, an acknowledgement or a
  heartbeat is read while a keyframe is on its way to a slow phone (one used to hold the connection's task for most of a second), a reply waits at most for
  the one message being written, and a writer that stops (the socket gone, a message over `SLOW_AFTER`) ends the connection at once. Nothing of the media
  lane goes to a locked phone (the writer drops it, by a flag set wherever the lock is); when it is full or the window's bytes already wait
  unacknowledged (the helper sends a frame while fewer wait, whatever its size), video is dropped up to the next keyframe, asked for at most once a second.
  **Lost frames never hold the stream** (`control::Flight`): `screen.flow` carries `dropped_through`, the last frame dropped, and the helper stops counting
  those as in flight; a keyframe request gives up every frame in flight; while a keyframe is owed but not yet allowed, nothing else is encoded, and once it is
  allowed a still window's last picture is encoded again, at most once a second whatever owes it (a window that does not change sends no frames, and input
  waits while a keyframe is owed); an acknowledgement is never taken past the highest frame sent; the phone
  acknowledges frames it skips or its decoder fails on. A tile goes only while the lane has 3 places free, so it never takes video's room.
  `screen.flow` also carries the bytes the media took on the wire (the link pads each message to a few sizes: a 5 KB frame goes as 16 KB), and the encoder is
  asked for the link's rate divided by that factor. The phone calls its picture **stuck** when the computer says it sends frames, the heartbeat goes on and
  nothing has been shown for 2 s, and asks for a fresh one; input onto a stale picture (a frame unacknowledged, or a keyframe owed, for 2 s) is not sent.
- **Quality** (`control.rs`): one ladder, frames a second first, then size (30/20/15/10/8 fps at 100 %, then 8 fps 75 %, 6 fps 67 %, 6 fps 50 %, 5 fps 33 %;
  the size is a share of the top rung's picture, so a 4K monitor at 50 % is 540 lines, not 1080; a window never under 540 lines). The bitrate picks the rung
  (≥ 1.2 Mbps the top, ≥ 800 kbps 15 fps, ≥ 500 8 fps, ≥ 380 75 %, ≥ 300 67 %, ≥ 220 half, else a third: about 360p at 5 fps for a monitor), and from
  the half rung down a keyframe always takes the big frame's dip so that it stays small. Three things move along it and the lowest wins: the encoder's own load (EMA of encode time over the frame interval, over 0.85 for 2 s
  down, under 0.42 for 10 s up), the link (queueing: the round trip's floor over the last 500 ms or three frames, whichever is longer, with three samples or
  two below 12 fps, counted from after the last cut, more than 40 ms over its
  floor of 10 s cuts 15 % at once; after a cut a floor that rose further cuts again half a second later, one that fell is a queue draining, and one that
  held for a second is a new base (another route, a slower decoder), taken as the floor rather than cut for; no queueing cut while the link has shown it
  carries the bitrate (`Bandwidth::proven`: half the second-fastest delivery of a frame in ten seconds, up to which the bitrate also climbs by half a second at a
  time) or while the stream sends under half of it, since late answers then say nothing of the link; three queueing cuts in ten seconds at most, and
  a new connection forgets the round trips before it; the link's window of frames full for twice the round trip (half a second to a second) cuts the same, full as the daemon counts it, from a
  frame leaving for the phone to its acknowledgement arriving (`screen.flow`'s `link_full_ms`, sent at every look of the hold's task while it is full), never
  as the helper counts it, since the helper's count also holds the way through the app and its own loop, which a busy computer (a game, a build) slows while
  the link is fine: that slowness is the encoder's controller and the window's gate, never a bandwidth cut; 10
  seconds with neither while frames go out add 10 %, and a still screen, or frames held up on this computer, earn no increase; an up-step undone within 10 s doubles the
  wait up to a minute; 150 kbps–8 Mbps, 4 through TURN, start 1.5), and the load level (L1 ≤ 1080p20, L2 ≤
  720p15, L3 ≤ 540p8; five minutes of L3 pause the stream until the person resumes it). The hardware encoder gives way to the software one (capped at 720p15)
  only when it fails, or is over 33 ms p95 for 5 s at the lowest rung, and the phone is told. Stats once a second: `sc_stats {fps, w, h, kbps, encode_ms_p95,
  dropped, reason, degraded, level, encoder, idr_ratio, crisp, stages}`, `stages` the helper's timings for the measurement plan (`control::Stages`: picture
  taken → message out p50/p95, conversion p95, encoder p50, send interval p95, daemon queue → phone acknowledgement p50/p95, top-off passes, big frames,
  frames held in the encoder, its first output's delay, the bitrate's cuts in all and by rule (`queueing`, `window`, `size`: a frame too large for one
  message) with what the last one saw, and the window of frames in flight, `inflight_limit`). Each cut also goes with the stats to the daemon, which logs it (`screen bandwidth cut`, its rule, the rates, the
  round trip's recent and ten-second floors, how long the link's window was full, the helper's own count in flight).
  `KELPIE_SCREEN_TEST_ENCODE_DELAY_MS` adds encode time to drive the ladder without a GPU.
- **Crisp text** (`tiles.rs`, `tile_image.rs`): the picture read back is hashed in 64×64 cells; cells still for 300 ms are sent once more as tiles of up to
  8×4 cells, PNG, or JPEG q90 where PNG would be over a byte a pixel, at the source's size, within a byte budget of the video's rate (burst 256 KiB), once the top-off of the video has ended or has gone on for 1.5 s (something that keeps moving never lets it end); while the phone is zoomed in, only the part it shows. A video
  frame carries the rectangles of painted cells that changed, and the phone drops those tiles as it draws that frame, or as it skips it. A dropped video frame
  makes the helper paint every still cell again (`lost_tiles`, then unpaint-all), a frame not sent puts its unpaint back on the next one, and the phone refuses
  a tile whose region a later frame changed while its image was still being decoded. Tiles take at most half the video's rate. Off with *Crisp text* in Settings
  (on by default), and off by itself while the link is slow: under 1 Mbps, lagging, or within 10 s of a bitrate cut, and at L3 (`Controller::crisp_ok`).
  It is measured, so cellular counts like any slow link (an iPhone page cannot tell cellular from Wi-Fi); `sc_stats.crisp` says so (`false`). While it is
  off for the link the phone offers **Sharpen** (`sc_sharpen {sc, rect}`, the part it shows in source pixels; once in 3 s, by the phone, the daemon and the
  helper): the helper sends the tiles of that part's still cells only, the first 32 KiB at once and the rest at the tiles' share of the rate, within 256 KiB of its own, without waiting for the top-off (which never ends while anything on the screen moves), not at a machine at L3 (`tiles::Sharpen`).
- **Zoomed in: that part alone** (`region.rs`, Windows): zooming the 1080-line picture only enlarges its pixels, so the phone says which part it shows
  (`sc_view {sc, rect, hevc}`, API 66: 200 ms after a change, and after a pinch once the zoom rests; `rect: null` for all of it) and the helper encodes that
  part alone, at the source's own resolution (still at most 1080 lines). The part has 10% of room on each side, sides in steps of 128 pixels and at least
  640×384; it stays while what is shown is inside it, moves with the same encoder and no keyframe when the view slides, and is the whole picture again from
  70% of its area. The ladder counts its pixels: a part a third as large holds a rung at a third of the rate. A video message then carries the part's
  rectangle (flag 4); tiles, unpaints, the cursor and input stay in the whole source's pixels. The phone draws the part over the last picture it had, so a view
  moved past it shows an older, softer picture until the next part, not black. The Mac's helper still sends the whole picture.
- **H.265** (`hevc.rs`, Windows): with `hevc: true` the helper opens the adapter's hardware H.265 encoder (Main, 8 bits) if it has one and says so in each
  video message (flag 8); there is no software one, and H.264 goes on wherever it does not open. The phone asks `isConfigSupported` first, and since
  Safari has answered yes and then failed to decode, the first decoder error or wedge sends `hevc: false`, which brings H.264 back with a keyframe.
- **States, never a silent freeze** (`states.rs`): four looks a second at the input desktop (`OpenInputDesktop`: the secure desktop of UAC and the lock screen
  cannot be opened from the user's session), the session's lock (`WTSSessionInfoEx`), the integrity level of the window in front or of the target, and the
  target window (closed, minimized); a change held for two looks is told (`sc_state`), a lock or a secure desktop at once. What input may do follows: nothing on a
  lock or a secure desktop, clicks but no keys with an elevated window in front of a monitor, nothing into an elevated window target. A secure desktop cannot
  be seen or controlled from the user's session (that would need a SYSTEM service, a non-goal): the phone says so.
- **On the phone** (`screen.ts`, `screen-view.tsx`): `VideoDecoder` probed first with `isConfigSupported` (a plain message when this browser has no H.264
  WebCodecs), configured in the `avc` format with an `avcC` description built from the keyframe's SPS and PPS and `optimizeForLatency`, one `decode()` per
  frame, **no smoothing buffer**: a decoded frame is drawn as the decoder gives it, on a canvas asked for `desynchronized` (a low-latency canvas where the
  browser offers one, which the page reports), and a delta is skipped up to the next keyframe only when the decoder is behind its own usual queue by more
  than two for three deltas in a row (`Backlog`: some Android decoders always keep a few). The cursor is a layer of its own over the canvas (a box holding an SVG,
  moved by its CSS transform): moving it never draws the picture again, and what the finger sends shows it there at once (local echo: a move, or a click,
  press or wheel at the finger in direct mode). The computer sends its cursor when it moves; its messages, a round trip old (later
  behind the picture on the relay), never move the drawn cursor within 400 ms of the phone putting it somewhere, and for 2 s from that are ignored when
  they name a place the phone itself sent (`echoAt` keeps them: late messages would pull the cursor back along its path, even through the place a zigzag
  ends at), while a place the phone never sent (the mouse at the desk, a program, an edge) is followed at once (`reconcileCursor`). A difference of 3 px or less is taken as none; a trackpad tap clicks where the cursor is drawn
  (`followHostCursor`), never at an older position. `scripts/perf/phone_cursor.py` measures how the cursor follows a finger in a browser. The page measures each frame (`FrameTimes`: inter-arrival and inter-present p50/p95/p99, gaps
  over 100 and 250 ms, decoder time, receive → present, frames never shown), shown with the computer's stages in the debug view (tap the quality line) and
  read by a test driver as `__kelpieScreenTimes()`. Under the quality line a details line says the way (Tailscale, this network, the relay), the round trip,
  the rate, frames a second, the size and how old the pictures were when shown (median, from `t0` and their capture times). A picture frozen for 3 s checks
  the connection every 2 s (`Link.kick`: a probe, then a new connection that asks for the screen again) and counts down the 45 s the computer keeps it;
  input is dropped meanwhile. Trackpad (default, with pointer acceleration `accel` and sub-pixel carry) or direct touch (`Gestures`), two-finger scroll,
  pinch zoom and pan of the view only (around the cursor in trackpad mode; `keepInView` keeps the cursor in a zoomed view, also when the keyboard shrinks
  the box), a double tap sent as a second click at the first tap's point (`DOUBLE_TAP_MS`, `DOUBLE_TAP_PX`; single taps are never delayed), feedback
  marks, a long-press hint, a drag chip and a direct-mode magnifier drawn from the canvas, a key bar with Ctrl, Shift, Alt and the Windows key (`meta`,
  alone for Start or held), text typed in a visible field (Hide makes it a password field; Enter while composing does not send) with an answer of its
  own; while that field has the focus and the visual viewport is shorter than the window, the screen is fitted to the visual viewport (iOS keyboard).
  `scripts/e2e/screen_phone.py` drives every gesture from the real page. The entry is in the inbox and in a session's view. Input older than 1 s by the
  computer's clock is dropped by the daemon and by the helper; 3 s without media or heartbeat dims the picture; frames that come and do not decode for 1 s
  ask for a keyframe. In trackpad mode a tap clicks where the computer's cursor is drawn: with no finger down the page takes the computer's position.
- **What `control` of the screen allows.** It is the person's whole session: Win+R and a command runs anything as the user, so a phone given `control` can
  run anything this user can. Win+L locks the computer, and the phone can then only show "locked": it cannot sign in again. Ctrl+Alt+Del cannot be sent by any
  program, and UAC prompts and the lock and sign-in screens are on the secure desktop, which can be neither seen nor answered from here.

### Phone client

The page the daemon serves to phones is a SolidJS app of its own, `app/phone` (installable as a PWA), not the
desktop frontend. It has its own build, `pnpm build:phone` (`app/vite.phone.config.ts` → `app/dist-phone/`); `pnpm build`
stays the desktop's. `crates/kelpied/build.rs` embeds `dist-phone` as `PHONE_ASSETS` and `mobile.rs` serves it by path
(hashed `/assets/*` are cacheable, the page, `sw.js` and the manifest are not). A development build without the bundle embeds
a placeholder page; with `KELPIE_REQUIRE_PHONE=1` (`scripts/build-release.sh`, `ci.yml`, `release.yml`) the build script
fails instead, and the release workflow greps the daemon for the placeholder's marker. `pnpm build:phone` must run before any
`cargo build/test -p kelpied`. `scripts/check-phone-guard.sh` proves the guard. The bundle may not import `@tauri-apps/*`
or `lib/ipc` (the build fails), is about 83 KB gzip (page, script and style, with the Noise code; about 100 KB with the agent adapters it loads when needed and the service worker), and carries only the Vietnamese strings its code uses
(`app/phone/vite-dictionary.ts`, from `app/src/locales/vi/*.json`; the phone's own are in `phone.json`).
The same source builds the hosted app (`pnpm build:phone:hosted` → `app/dist-phone-hosted/`), which CI deploys to the relay's origin and the daemon never embeds: see "Hosted phone app" under "Phone link". Its service worker keeps the previous version's hashed files and the page reloads at the next foreground once a new worker has taken over, because the relay's static assets keep only the current version's files, and a page still open would otherwise ask for a deleted chunk.

- **One boundary**: `app/phone/src/link.ts` is the only file that knows the wire (kelpie-link, above; pairing is `pair.ts`). It declares
  `caps: ["ack","hb"]` in its first message, answers and sends heartbeats (it asks after 15 s of silence and drops the socket if
  3 s pass without a word), reconnects with full-jitter backoff (first retry within 200 ms, then 1 s doubling to 30 s) and at once
  on `visibilitychange`, `online` and a failed probe (at most every 2 s), resumes with `sub {have_rev}` / `chat_sub {since_seq}`,
  and refuses writes while not connected: nothing is queued. An `answer` or `chat_answer` whose reply was lost with the
  connection is sent once more after the next hello within a minute (same daemon run only); typing and keys are never retried.
- **Connection state** (`conn-state.ts`): one enum shown by an always-visible indicator: live, degraded (round trip over
  800 ms, a late heartbeat or frames 2 s behind), reconnecting (attempt, seconds to the next), no network, sign-in needed (a
  same-origin probe got another page), computer offline since, relay unreachable (reserved for the relay), computer restarted
  (epoch change), computer busy (`load.status`, worded by reason) and replaced. The last list and last screen are kept in
  IndexedDB and painted first, dimmed, with "as of hh:mm:ss"; a data-age chip goes amber at 2 s and red at 5 s.
- **Chat** reuses the desktop adapters through `chat/transport.ts` in observer mode (`ChatController`): no `start()`, no queue
  of its own, no `session.update`, no write the adapter makes by itself; only the person's answer to a card goes out, as
  `chat_answer`, and the card settles on the daemon's verdict (ok / dup, "already answered on … " for stale, "not sure" for a lost
  reply). `chat_sub` replies are applied with `applyLog` (`reset` replaces, `delta` / `more` carry on, `live` appends).
- **Sending to a chat** (`chat-send.ts`, `ChatComposer`): text only; the daemon builds the turn. A message goes
  `sending…` → `queued (n ahead)` → `sent` (its own `cid` seen in a `kelpie_sent` line) → the transcript. A `chat_send` whose
  reply was lost with the connection is sent once more after the next hello within a minute, under the same `cid` (the daemon
  answers `dup`, never a second message); after that, or after a computer restart, it is shown as *not sure it was sent* or
  *lost*, with its text, and Retry, Put back or Discard. A refusal puts the text back in the box with the reason. Enter is a
  new line; the Send button (or Ctrl/Cmd+Enter) sends, which keeps Telex/VNI composition safe. Stop is a button of its own while
  the agent works; a stopped queue shows *Resume*. The chips list every origin's waiting messages, each with ✕ (Edit on the
  phone's own). Codex `/` and `!` commands, ACP `/new`, `/clear`, `/reset` and Claude's terminal-only commands are refused on the
  phone with a hint to use the computer.
- **Scrolling** (`follow.ts`, `terminal-text.tsx`, `chat-view.tsx`): a text follows its end until the person moves it up, decided from their scroll
  and never from where the text happens to be after a frame. While they are away, or a finger is down, the terminal draws the frame they left; frames
  go on being applied and acknowledged underneath. Older pages go in only once the text has been still for 120 ms, with the reader's place kept.
- **Back** (`back-stack.ts`): sheets, the remote screen and a pane under control share one history entry `{…, over: true}` above the view's own;
  `popstate` closes the one on top. Views enter the history through `over.enter`, never `history.pushState`.
- The phone has no `focus` or `visibility` verb (the table is closed): focus is `sub {focus}`, and a hidden page unsubscribes
  everything and re-subscribes, resuming, when it is shown.
- **Approval cards** (`command-block.tsx`, `command-text.ts`) show the daemon's label first, then the full command, monospaced, nothing cut, with every control, bidi and zero-width character written out as `\u{202E}` and set apart. A long one must be scrolled to its end before it can be approved; a refusal never waits for that.
- A service worker keeps the app shell, only on secure origins; plain `http://` works without it. It also shows alerts where the system does not (`push`), opens their link on a tap, in this origin and nowhere else (`notificationclick`), and marks a subscription the browser changed (`pushsubscriptionchange`) for `push.ts`, which compares the browser's subscription with what the computer's `hello` says on every open and renews it with no tap once permission is given. A tap on an alert about a wait says "Already handled" when the synced list shows the wait is over.

Checks: `cd app && pnpm test` (link, sync, state, inbox, composer, observer), `scripts/e2e/mobile.py` on the real page (inbox
order, prompt tap, chat answer, `#s=` link, reconnect).

## CPU priority (Windows)

A keystroke crosses daemon → console host → agent → console host → daemon → webview, and
Windows' foreground boost goes to Kelpie's window only. On a busy machine every hop queues
behind other work, so with `daemon.set_priority {enabled}` (the app's *Prioritize visible
terminals*, on by default) the 250 ms ticker applies `proc_tree::Priority` per session:

| Session | Agent process + its ConPTY host | Rest of the tree |
|---|---|---|
| has an interactive view (on screen) | above normal | normal |
| no view | normal | normal |
| chat session | normal (its input is the app's own field) | normal |

Nothing is ever lowered: measured, a shell or agent at below-normal priority printed nothing for
30 s and more while other programs kept a 4-core CPU busy, which would freeze every hidden
session.

"Agent process" is the session's root, or — when the root only launches the agent (an npm shim
runs `node codex.js`, which starts `codex.exe`) — the root's child named after the agent's
binary too. The daemon runs above normal while the policy is on (children still start
normal); a hidden session's output-reader thread drops to the lowest thread priority, so
parsing its output does not run ahead of other programs. The console host is the
`OpenConsole.exe`/`conhost.exe` child that appears while the pseudoconsole is created
(serialised). A raised session is raised again every 5 s (a launcher starts the agent's own
process a moment later); other states are applied once. A `custom` session on screen stays
normal (its root is usually the workload itself). The Win32 calls run in a blocking task, off
the session locks and the async ticker. Measured with `kelpied bench-echo` (keystroke → daemon screen, optional
`--load N` busy sessions / `--external N` busy processes) and `scripts/e2e/typing_latency.py`
(→ rendered frame). Unix: no-op, an unprivileged process cannot raise niceness back.

## Chat mode

A chat session is a daemon `ChatSession`: the agent runs with piped stdio and the daemon
relays JSON lines (logged for replay on re-attach). The agents' lines carry no time, so the
daemon puts a `{"type":"kelpie_time","at":<unix ms>}` line ahead of the first line of each
second; a replay dates every item from it (Claude history read from its transcript uses the
entries' own `timestamp`). Since API 20 the log also keeps the answers to the agent's questions, so
a reopened window shows what was chosen, who chose it and when, for every dialect:
`{"type":"kelpie_answer","request_id":…,"by":"desktop"|"phone","answered_by":<device name>,"at":<unix ms>,"answer":…}`,
written after the answer went to the agent, once, for the first answer to a request the agent had
open (`pending`) and that can still take it (its stdin is open). `answer` is sanitized: Claude's
`behavior`, `message`, a question's `answers`, `lasting` and `mode`, never the rest of
`updatedInput`, which can hold whole files; JSON-RPC's `result`, or `{"error":true}`.
A line is at most 16 KiB: above that only the verdict stays. A request over 1 MiB is not tracked,
so its answer is not recorded and after a replay its card says "No longer needed". ACP's
`cancelled`, which a stop sends for a permission, writes no line; the `{"action":"cancel"}` it sends
for an elicitation does, as it cannot be told from the person's own Cancel. A stop answers what is
still open, also a card a replay showed, since the agent is waiting on it; one answered or expired is
left alone. `ChatController` applies the line ahead of the adapter
(`Adapter.describeAnswer` puts it in the card's words) and it never reaches an agent: a replayed
answer only changes what a card shows. An older daemon writes none, and its cards say what they
did; an older app's adapters ignore the type. Levels 18 and 19 are unused. Claude 2.1.314 shrinks a picture before it echoes it (a 4 MB picture came
back in a 680 KB line), so a replay usually shows the picture from the log. As a safety net, a line
over 2 MiB (`PICTURE_LINE_MAX`) loses the bytes of the pictures in
the person's message before it is logged or sent to anyone attached, because one 5 MB picture would
evict most of the 12 MiB log, and a line over 4 MiB (`MAX_LINE`) would be replaced by a notice and
take its words with it. That covers a Claude `user` line (the echo, or an image in a tool's result)
and an ACP `user_message_chunk`; Codex logs carry paths, not bytes. Each picture keeps its type, with
`data` empty and `kelpie_stripped` holding the length it had; everything else stays, and a shorter
line is logged byte for byte. The transcript then shows the picture from its path if it was attached
in this window, and otherwise a named placeholder. A path in a log or a history is agent output:
`chat/chat-images.ts` reads one only if it was attached in this window or lies directly in the
composer's temp folder, and `fs_read_image` refuses network paths in every spelling (`\\`, `//`,
`/\`, `\??\`). A replay feeds the log in one Solid `batch`, as loading a history does: what watches
the whole list would otherwise run for every line. Adapters in `app/src/chat` map each
dialect to one item model (user, assistant, thinking, tool card with diff, permission, result).
The agent map (`chat/agent-runs.ts`) is derived from the same stream, so a replay rebuilds it: on
Claude Code a run's status comes from its `task_*` events and never from its tool row, because the
Agent tool returns `async_launched` as soon as the agent is launched. Links in a reply carry their
target in `data-href`, read on click by `parseChatLink` alone (`chat/chat-links.ts`): DOMPurify
empties `file:` and `a.ts:42` hrefs, and `CHAT_SANITIZE` also drops what could navigate the window or
cover its buttons (`form`, `area`, `style`, `class`). Nothing an agent names is ever launched. A
local file outside the project opens in a read-only file pane that holds its absolute path; the
viewer reads it as its name in its own folder (`lib/outside-file.ts`), so `fs_read_file`'s guard is
unchanged. Network shares, drive-relative paths and files outside a remote project are refused.

| Agent | Process | Protocol |
|---|---|---|
| Claude Code | `claude -p --input-format stream-json --output-format stream-json --include-partial-messages --replay-user-messages --permission-prompt-tool stdio [--resume id]` | stream-json + `control_request`/`control_response`: `initialize` (commands, models + effort levels, permission mode), `set_model`, `set_permission_mode`, `apply_flag_settings{effortLevel}`, `interrupt`; slash commands are sent as text and run by the CLI |
| Codex | `codex app-server` | JSON-RPC: `initialize`, `thread/start|resume|list`, `turn/start|interrupt` (model, effort, approval/sandbox ride on `turn/start`), `model/list`, `skills/list`, `thread/compact/start`, `review/start`, `thread/shellCommand` (`!cmd` typed in the composer — it runs outside the sandbox, as in the TUI; never for text Kelpie sends for the user), approvals; `$skill` adds a `skill` input item |
| ACP agents: OMP `omp acp`, Gemini `gemini --acp`, OpenCode `opencode acp`, Copilot `copilot --acp`, Goose `goose acp`, Qwen `qwen --acp`, Kimi `kimi acp`, Auggie `auggie --acp`, Cursor `cursor-agent acp`; plugin agents with an `acp` field | `ACP_ARGS` (`lib/agents.ts`) | ACP v1 (`protocolVersion: 1`; another answer stops with a message): `initialize` (no fs/terminal — the agent uses its own tools; `auth.terminal`, form `elicitation`), `session/new|load` (load only when `loadSession`; the ACP session id is the session's conversation id), `prompt`, `cancel`, `session/update` (chunks, tool calls, `plan`, `usage_update`, `available_commands_update`, `config_option_update`, `current_mode_update`), `set_config_option` (older `modes` / `models` blocks: `set_mode` / `set_model`), `request_permission` (the agent's option ids echoed), `elicitation/create` (form → a card with questions; url → declined), sign-in: `auth_required` → `agent` methods via `authenticate`, `terminal` methods named for the user to run, then retry. The daemon counts only message, thought and tool-call updates as work (usage, title, plan, mode and command updates arrive between turns), elicitation as waiting, and takes `session_info_update` titles as the session's title. |

The composer (`components/chat-composer.tsx`) completes `/` from the adapter's command list,
`$` from Codex skills and `@` from Kelpie's file index (`quick_open`), and shows the adapter's
settings (model / effort / mode) as pickers. `/clear`, `/new` and `/reset` start a new
conversation with an empty transcript in every agent. Claude Code runs them itself
(`conversation_reset`); for Codex and ACP agents chat view runs them as `thread/start` /
`session/new`, whatever the agent lists: in ACP mode most agents pass `/clear` to the model as a
prompt (Gemini, OpenCode, OMP, Copilot) and the rest only empty the context of the same session
(Goose, Qwen, Kimi), so an agent's own `clear` is not listed. Those lines and answers sit in the
replay log, so a replay clears at the same point. The model picker keeps the model a Codex
thread was started with even when Codex's catalog does not list it (one set in `config.toml`).
A command chat view cannot run (Claude's
`terminal_slash_commands`, a Codex command without an app-server request) offers *Run it in
the terminal*: the hand-off below, with the command as the new session's prompt. A resumed
launch passes it as an argument (`claude --resume <id> "/cmd"`, `codex resume <id> "/cmd"`), so
the agent runs it in that conversation itself; a typed prompt (too long for a command line) waits
for the program's first output before the quiet period counts. The daemon keeps the
command/model/skill answers when it trims a chat's replay log. Streaming replies render
finished markdown blocks once and only the open block as text; off-screen messages use
`content-visibility: auto`. A controller outlives its pane: coming back to a chat feeds only what the
log holds beyond the offset already fed (`seq` of the attach reply, checked against the last bytes
fed), still as a replay. It rebuilds when the log does not carry on from there or after
`session.resync`, reading any history first and swapping in one update, so the old rows stay until then.

Beyond the items, adapters fill shared state the UI renders the same way for every agent:

| State | Claude | Codex | ACP |
|---|---|---|---|
| plan | `TodoWrite` input | `turn/plan/updated` | `plan` update |
| usage (context used / window, cost) | `assistant.message.usage` (input + cache + output) / `result.modelUsage[model].contextWindow`, `total_cost_usd` | `thread/tokenUsage/updated` (`last.totalTokens` / `modelContextWindow`) | `usage_update` when sent |
| turn diff | from Edit/Write inputs | `turn/diff/updated` | from `diff` contents |
| tool category | tool name | `commandActions` (read / listFiles / search) | tool `kind` |

`chat/tool-view.ts` turns a tool item into a row (verb, target, detail, IN/OUT) and diffs
edit strings line by line. A message sent during a turn goes straight to the adapter's `steer` when it
can (Claude: written mid-turn, pictures included, the CLI reads and echoes it when the running tools finish,
or, when the run ends first by itself or by a stop, prints that run's `result` and at once starts another run
for it (`system/init`, then the echo), during which the adapter stays busy; Codex: `turn/steer`, queued again
if refused, text only): no commands, and nothing else waiting. A Claude run ended by an interrupt (the CLI
acknowledges it, writes `[Request interrupted by user…]` and ends with `error_during_execution`) shows
*Stopped*, not an error. Below API 21
`ChatController` queues the rest and sends it when the turn ends (adapters set `busy = false` last); *Send
now* uses `steer` or stops the turn; stopping holds the queue. From API 21 the queue is the daemon's, below. Approvals carry what they
are about (command, edit diff, plan) and Claude's `AskUserQuestion` / `ExitPlanMode` are
answered in their card (`updatedInput.answers`, `updatedPermissions: setMode acceptEdits`).

Terminal ↔ chat switching hands off the *conversation*: find the conversation id (hooks,
transcript directory, or `thread/list`), stop the old front-end (Ctrl+C twice, then kill)
so there is never a second writer, and start the other front-end resuming the same id in
the same pane. Claude history from before the switch is read from its transcript file.
The conversation's settings come along (`chat/agent-settings.ts`): Claude Code restores none of
them on `--resume`, so its transcript's last `permission-mode` entry and latest reply's `effort` /
requested model become `--permission-mode` / `--effort` / `--model` for the chat process (and seed
its pickers until a turn reports the model); back in the terminal, chat view's picks become those
flags (Codex: `-s`/`-a` or `--dangerously-bypass-approvals-and-sandbox`, `-m`,
`-c model_reasoning_effort`), replacing the profile's own. Codex's app-server and OMP restore a
conversation's own settings themselves.

### The message queue (API 21)

One bounded FIFO per chat lives in the daemon (`chat/queue.rs`; at most 20 messages, 5 per phone), fed by the window and by phones,
in the order the daemon received them. Exactly one writer feeds the agent: the daemon's pump writes the head of the queue
only when the agent is alive, the queue is neither `held` (a hand-off to a terminal is under way) nor `paused` (a stop), no turn
is in flight and the agent's own lines say it is idle (`classify`); for Codex and ACP the conversation must be known too
(`chat/turns.rs` follows the thread and session ids in the handshake answers, and a `thread/start` or `session/new` makes the old id
wrong until the answer). A turn is *in flight* from a write until an `Idle` line, an error answer to the request that started it, or
the process ending; a turn-shaped line that reaches stdin by `session.input` (an older app, an adapter's own pre-thread queue, a
steer) is observed and counts too, never blocked, and an interrupt line seen from either side pauses a queue that has something in
it. A turn that was written, drew no output and left the agent idle for 30 s is given up.

*Claude's `result` is not always the end of the turn* (`chat/steers.rs`). The user lines written during a turn are noted by their
text until their echoes (`isReplay`) come, oldest first, the line that started the turn included (so its echo is never taken for a
later line of the same text, such as two pictures sent alone). A `result` that leaves a line written while the turn ran unread is
held: Claude starts another run for it at once, so the session stays working, nothing is dispatched and no stop is pending. The
next `result` ends the turn unless it again leaves such lines unread and fewer than before, so a lost echo holds one `result` at
most. A held `result` that no `system/init` or work line follows within 15 s ends the turn (failed if that `result` reported an
error); stderr or an answer to a request is no such sign. A new turn, and the watchdogs that give up on a turn, forget what an
earlier turn left unread. A run that ends in `error_during_execution` after an interrupt line was written during it (from the
window or a phone's Stop) does not mark the session failed, however long the stop took.

Who builds the line depends on who holds the state. A **phone's** message is plain text and the daemon builds the turn when it
writes it (`turns.rs`: three user-turn builders and the interrupts, checked against one golden fixture,
`chat/turn-fixtures.json`, by cargo and vitest). A **window's** message is built by its adapter at dequeue (pictures, Codex skills and
picks, client-side commands): the daemon sends `chat.turn_ready {handle, qid, cid}` to the window that queued it, which runs
`adapter.send` with the writes captured and answers `chat.write_turn {handle, qid, lines|null, turn, retry?}`. `lines: null` with
`retry` means "not now" (replaying the log, loading history, not attached yet): the daemon asks again after a second, never gives up
on it, and announces nothing while what clients see is unchanged. A plain `null` means the window does not have the message (a reload
lost it) or could not build it (the adapter threw): that is final. Plain text (nothing a picture or a command needs) is built by the
daemon when the window is not attached, says `null`, or does not answer within 15 s. Anything else *waits at the head* (`needs_window:
true` on its item, shown to every viewer, cancellable from either side) for as long as the window's daemon connection is alive and the
window has not said `null`; it is offered again when the window attaches, and a window that is attached but never answers is asked
every 30 s (15 s to answer, then 15 s before the next offer). It holds up what is behind it, in strict order: nothing reorders or
expires on its own. The phone shows "a message only the computer can send is waiting for its chat to be open there" with Skip (a cancel of
that message) on every phone message behind it, and the session's info carries `waits_for_window`, so the app says so outside the chat
pane, which a tab or project switch unmounts. When the connection is gone it is dropped as `needs_window`, when the window said `null`
as `declined`, and a `{"type":"kelpie_unsent",...}` line in the chat log keeps the note for whoever looks next (the daemon's
`client_gone`). If the daemon does not take the lines (`busy`, `switching`,
`too_late`) the window undoes what building them did: the pending bubble, `busy` and the adapter's own state (`Adapter.snapshot`).
Lines over 16 MiB cannot go, whoever builds them: `chat.write_turn` answers `too_large` and changes nothing, the window undoes what building them did and says so with `{lines: null,
too_large: true}`, as it does when its own connection refused the lines (over the frame limit). The message then leaves the queue with that reason, everyone is told
and what waits behind it moves on, so the next offer cannot be undone by that rollback. Any other failure is a final `null`. Both `chat.queue`'s `dropped` and `kelpie_unsent` carry the names of the pictures (`images`), so a note
keeps them after a reload.
The window's `chat.send {handle, cid, text, rich, images?}` answers `{qid, state, ahead}` or `{refused, message}`.
`chat.queue_op {handle, op, qid?}` is `cancel` (any queued message, whoever's; an offered or written one is `too_late`), `front`
("send now"; `interrupt: true` when the adapter's interrupt follows and must not pause the queue), `take` (the window puts the message
in the running turn itself), `resume`, and `hold` (`held: false` releases it; mode switches hold before they interrupt and close
stdin, so no turn slips in). `chat.queue {handle, id, items, paused, held, in_flight, dropped?}` goes to every client attached, on
every change and on attach; a window shows the chips from it and the not-sent notes from `dropped` (`exited`, `closed`, `revoked`,
`needs_window`, `declined`, and `cancelled` with `cancelled_by` when someone other than the sender took the message out: the sender's
phone shows "Cancelled on desktop" or "Cancelled on phone" and keeps the text, the desktop notes it). Every such cancel is also logged
as a `kelpie_unsent` line with `reason: "cancelled"`, so a sender that missed the live event learns it from the log: a desktop pane
that was closed, or a phone that was offline (it matches its own `cid` in the log replayed on reconnect, so the message is not taken
for sent). The phone keeps a copy of what still needs a decision (at most 20 per chat and 60 in all; copies for chats the computer
no longer lists are dropped), and says so when the browser would not keep one. Once a window has been told the queue
it stays on the daemon path (it never flushes the mirrored queue itself, whatever the connection does), and a send that cannot reach
the daemon is shown as not sent with its text. A phone's `chat_send` re-checks the device's permission once the chat is locked
(`enqueue_if`), and a revoke or downgrade takes the permission away before it drops what the device had queued, so nothing is left
behind; turning phone access off drops every phone's waiting messages. A send the chat refuses (too long, a command for the computer,
a full queue, a chat that is not running) does not spend a rate-limit token.

*A stuck "working".* The gate trusts the agent's last classified line. A turn that is not in flight (the queue and every raw turn line
set one) and has printed nothing for 60 s is taken as over for the queue only (a late chunk after a result leaves the last line a
working one); a turn in flight, or a question waiting for the person, is never taken as idle. A stop (the phone's, or an interrupt
line seen from the window) of a running turn makes nothing idle until that turn's `Idle` line, so no message goes into a turn that
is still stopping (Codex answers a `turn/start` during a turn with an error). A stopped turn that printed nothing at all for 30 s is
let go of by the queue only (`released`, until the agent's next classified line): the session's status, turn count and
notifications stay as the agent's lines made them. Neither rule writes a second turn into a live one, and neither interrupts
anything. A Stop with nothing to address it to (Codex before `turn/started`) still pauses the queue.

Every message that starts a turn is logged as `{"type":"kelpie_sent","qid","cid","by","name","text","images"}` ahead of the write
(text cut at 64 KiB): ACP agents do not echo a prompt, so their transcript shows the user item from this line, live and on replay;
Claude and Codex echo their own, and the line only names the sender. It is display-only: history replay never sends a command to an
agent. With no window attached the daemon also answers an ACP agent's request for the client (`fs/*`, `terminal/*`) with `-32601`, so a
turn cannot hang on it. The queue is in memory and dies with the daemon run, by design. Below API 21 the window keeps its own queue.

## Composer

One floating composer (`components/composer.tsx`, loaded the first time it opens; `Ctrl+Shift+I`
or the pane's Compose button) writes a prompt for any session: a shell, an agent's terminal UI or a
chat view. `lib/composer-state.ts` (in the main bundle, a few lines) says which session's composer is
open and holds the registry of selections (editor, diff and terminal register how to read theirs;
`@selection` is the one made last).

`@` mentions are expanded by the pure `expandMentions(text, ctx, kind)` (`lib/mentions.ts`, all
app access through the `MentionContext`). Claude, Codex and Gemini read `@path` themselves, so a file
or folder stays `@path` (`@"a path with spaces"` is quoted). Every other program gets the file
fenced and labelled with its path, in a fence longer than any backtick run in the content. A
snippet has at most 200 lines and all snippets together 64 KB (counted in bytes); past that the
agent gets a path: the file's own, `path:lines` for a selection of a file, or a temporary file
(`fs_write_temp`) for text without one (a diff, terminal output). `@selection`, `@diff` (`git_context`),
`@note` (the review notes of the project), `@terminal:<session>` (`session.read`, last 400 lines)
and `@issue:<key>` (Linear, Jira, GitLab; a bare `@issue` is the issue the session was started on,
named by its key) always inline, since they have no path; `@terminal` and `@issue` text passes
`redact` first, and so does what is written to a temporary file. A mention that finds nothing
(no selection, no changes, unknown session or issue) sends nothing and says so. GitHub issues are
not offered: `github.rs` only knows pull requests.

Delivery is the existing one: `sendToSession` → `typeInto` → `TerminalHost.paste`, so `typedText`
drops control characters (an `Esc [201~` in a file cannot end the paste early; xterm adds the paste
markers only when the program asked for them) and the Enter follows after the delay that keeps
Codex from reading it as a newline. The daemon's own `typed_text` (`paste: true`) only covers a
prompt typed at launch; composer text is cleaned by this front-end choke point, which the
detached-view fallback of `typeInto` also goes through (`pasteInput` keeps the markers there). A
chat view gets the text through its controller; pictures go along as `ChatImage`s (Claude: `image`
content blocks; ACP: `image` prompt blocks when the agent reports `promptCapabilities.image`, else
the file's path in the text; Codex: `localImage` items), at most 5 MB each (the API's limit).

What reaches a terminal is decided by whether the program asked for bracketed paste (`term.modes`):
without it every line break is an Enter key, so content is never inlined and a multi-line text is
refused (an agent still starting gets paths until it is ready). A shell or other non-agent program
(`shell`, `custom`) never gets content at all: only paths, written as one word for its shell
(`shellQuote`: single quotes, `'` doubled in PowerShell and `'\''` in POSIX shells, refused for
control or bidi characters and, for cmd, `% ^ ! & | < > ( ) "`), so `$(…)`, `;` or a backtick in a
file name stay text; and the text is left at the prompt, never submitted, once it holds a mention
or a picture (a name can be a script). Gemini's `@` form follows Gemini CLI's own escaping. On a
session on another machine long text goes in as its last lines (no local temp file), pictures are
refused. A terminal selection is masked like `@terminal`. A picture
pasted into a terminal's composer is written to the temporary folder (`fs_write_temp`, known
extensions, 25 MiB, files older than three days are removed) and mentioned by its path; a picture
dropped on the composer keeps its own path and is read (`fs_read_image`, picture types only) only
for a chat.

The file index of `search.rs` holds folders too (`dir/`); `quick_open` returns them only with
`dirs: true` (the composer), so file pickers are unchanged. Ranking (`search/rank.rs`, no app
access) scores an index of 8 000 paths or more on several workers (half the cores, at most 4, so a
search does not take the machine from other work; the result does not depend on the number) and gives the filename bonus, a second match per hit, only to the best 400
path matches: over 51 000 entries (a generated tree, release build, 4-core laptop) the median
query takes 6 to 8 ms and the 95th percentile 16 to 29 ms when the machine is not busy (one core:
14 to 18 ms and 36 to 65 ms; scoring every hit twice, one core: 15 to 20 ms and about 90 ms). The
ignored test `fuzzy_p95_on_fifty_thousand_files` builds such a tree and holds a release build to
30 ms. Sent prompts are kept per project
(`AppState.promptHistory`, newest first, 100 at most): Up / Down in the composer walk them and the
search palette (`!`) finds them.

## Context, tokens and cost

Per session: context fill (a ring on the sidebar row, pane header and tab: amber from 70 %, red
from 85 %, one-time Compact / Hand off hint at 85 %), tokens and cost. **No number without an
exact source**: a terminal session maps to its transcript only by the conversation id the daemon
recorded (`spec.agent_session_id`) — never "the newest file in the folder". No id, no numbers.

| Agent | File | Context | Cost |
|---|---|---|---|
| Claude Code | hook `transcript_path`, else `<config home>/projects/<slug>/<id>.jsonl`; plus its sub-agents `<slug>/<id>/subagents/agent-*.jsonl` (cost and tokens only) | last `assistant` line of the **main** file: input + cache read + cache write + output (none after a `compact_boundary`); window from `pricing.json` | estimate at API prices (shown "≈ $"), once per `message.id` at its highest output (a message is written as several lines; sub-agent files repeat it with a growing `output_tokens`) |
| Codex | `rollout-*-<thread id>.jsonl` under `sessions/YYYY/MM/DD`, found by thread id (cached) | `token_count.info.last_token_usage` and `model_context_window`; `info: null` records skipped | none: tokens only |
| OMP | `<ts>_<session id>.jsonl` | `contextSnapshot.promptTokens`, no window → no ring | the agent's own `usage.cost.total` (shown without "≈") |
| Chat view | the chat controller's `state.usage` | from the adapter (ACP `usage_update`, Claude / Codex) | as reported |

`session_usage.rs` keeps a per-file aggregate (`usage-cache.json`, resumed from the last complete
line, message ids hashed with the output counted so far) that also remembers the main file's last context,
so an update reads only what is new (at most 64 KB in all, sub-agent files included); a transcript without
an aggregate, or with a bigger gap, is counted on one background thread (context then comes from the
last 64 KB of the file, reverse scan, a cut or half-written line skipped) and the totals follow. A hook's
`transcript_path` is used only when it is exactly `<this session's config home>/projects/<slug>/<conversation id>.jsonl`,
local (UNC / `//` / `..` are refused by their text before any file access) and still inside `projects`
after symlinks resolve; otherwise the lookup by id applies. `pricing.json` (`kelpie-proto`, shared with the daemon) holds the Claude prices; a model not in it
has tokens but no cost and no window. A line that looks like a usage record but does not parse is
counted and logged per agent (format drift hides numbers, it never invents them).

The app reads on `session.turn` (debounced 1 s, only for a visible or working session, or at a turn
end) and, against a daemon older than API 9, polls visible working sessions. The Usage & cost page
(`cost-page.tsx`, lazy) folds the same per-file aggregates by day / week / project / agent / model
(`usage_report`; a warm report only stats the files, ≤ 100 ms) and listens for `usage-scanned`.
An optional per-session cost cap (Settings → Usage & Resources, off by default) counts a Kelpie
session's conversations together (a `/clear` keeps the sum) and puts a red chip on the session and an
entry in the inbox; "Press Esc" interrupts the session once, the first time it is over the cap and
working, only when its numbers came from its own exact transcript. The hint, the cap's reactions and
the ring menu load lazily (`usage-alerts.ts`); the page's folding is in `usage-report.ts`.
Day boundaries on the page use today's UTC offset for all history (hourly buckets: no :30 / :45
splits, DST shifts an hour); Codex context uses `last_token_usage.total_tokens` (reasoning included).

## Turn checkpoints

Per agent turn, a snapshot of the session's working folder (`checkpoints.rs`; API 10, `checkpoint.*`,
all user-only: no session token reaches them). **Off by default**: a snapshot of a 10k-file repository
costs far more than the 150 ms budget (below), so Settings -> Agents -> *Turn snapshots* turns it on
(`checkpoint.set_enabled`, remembered in `checkpoints/config.json`; the app pushes its setting on every
connect, and an older daemon without API 10 never sees it and the app hides every turn view).

- **Boundaries.** One baseline at spawn (and at restart; a snapshot with an unchanged tree is skipped),
  then one snapshot when the ticker sees a session that was Working or Waiting become Idle or Exited:
  Claude `Stop`, Codex `agent-turn-complete` (shown "turn-complete to turn-complete"), a chat session's
  result / ACP `stopReason` all arrive as that status change, and so does a turn that ends on a prompt or
  with the agent exiting. An agent that has sent no hook (or is neither Claude nor Codex) is labelled
  *approximate* and only counts a boundary when something was typed since the previous one, so a TUI
  repainting a quiet screen does not snapshot; two turns may still merge. A snapshot read more than 3 s
  after its turn ended, or following one that failed, is approximate too. Shells and remote (SSH)
  sessions have none. A hook report alone never starts a snapshot, and `checkpoint.*` is not in the
  session role's method lists (an agent cannot undo anything). Turns whose tree did not change take no number.
  When a turn *starts* (Idle -> Working: a typed prompt, a chat message; for a guessed boundary only after
  typing) a detection-only **look** is queued in the same per-repository queue: the folder is read like a
  snapshot, but nothing is committed, referenced or recorded. If its tree differs from the session's previous
  snapshot, the differing paths (`between` on that turn's record, capped, all files when the look failed) were
  changed between turns by the user's editor, a shell or another session; undo flags them even when the agent
  edited them too. A look that runs after the agent's first edits only flags more.
- **Snapshot.** A copy of the repository's index in `<data>/checkpoints/tmp` (the stat cache is kept; a
  stale index lock there is removed first) is filled with `add -A --ignore-errors`, written as a tree,
  committed with `commit-tree -p HEAD` (git resolves HEAD; none in a repository without a commit) and
  stored as `refs/kelpie/<session>/<n>` (`update-ref` with an all-zero old value: a number is never
  written twice). The copy is given the real index's modification time. Git reads a file whose size and
  times match its entry only if the file is as new as the index file, so where git compares whole seconds
  that time is all that shows a same-size edit in the second of the entry; a copy stamped later would hide
  it (a Linux copy gets a new time unless it is set; a Windows one keeps it). The time is read back: a
  filesystem that does not keep it fails the snapshot rather than letting git trust the copy. A same-size
  edit that also keeps its modification time is **not** seen by a snapshot, as it is not by `git status`
  (on Linux and macOS a later change time usually gives it away): reading every file would cost too much
  here (numbers below), and undo does read the turn's files. The user's HEAD, branch and index file are
  never written by a snapshot or an undo; a snapshot does not write the user's files either. An undo writes
  the turn's files, and to restore one it replaces what stands in its way: such a file or link where its folder
  was, or a folder with other files where it was, is asked about first (see Undo). Every git call runs with `GIT_LITERAL_PATHSPECS=1`, `GIT_OPTIONAL_LOCKS=0`
  and `core.hooksPath` pointing at an empty folder: the repository's `reference-transaction`,
  `post-checkout` and other hook scripts never run for these calls. Files another program holds open are
  skipped and listed in the record (`unreadable`); paths outside a sparse checkout do not fail it. Git
  runs at normal priority (below normal was starved for minutes under a build). The repository is opened
  once and remembered. Snapshots of one repository run one after another on a worker thread; a queued
  snapshot of a session absorbs a newer request by widening its window; a git failure is retried three
  times (0.15 s, 0.45 s) and then skipped, leaving a *gap window* for the session (see Undo). An existing
  `.git/index.lock` is no reason to wait: the copy reads the last complete index.
- **Records** in `<data>/checkpoints/<session>.json`: number, commit, base commit, `from` (when the previous
  snapshot began reading) and `at` (when this one finished), work start, source, approximate, counts, the
  first 400 paths, unreadable files. The next number is the highest of the records and the
  `refs/kelpie/<session>/` refs plus one, so numbering survives a restart and a lost record file. The last
  50 turns are kept (plus the base of the oldest). A baseline made after earlier work (a restart) covers that
  work as a stretch too. When a session closes it first waits for a snapshot of it that is running, turns any
  still queued into stretches (and a snapshot job already taken by the worker into one when it finds the
  session closed), deletes its refs, then keeps a **tombstone** (windows and file lists only) so other
  sessions' undo still sees what it touched; a tombstone is dropped when no live session's history reaches
  back to it. After
  `git worktree remove` succeeds the app calls `checkpoint.drop {worktree, root}`: records and refs of
  the sessions that worked there go (refs are deleted through `root`, the worktree folder being gone). The
  startup GC closes sessions this daemon recorded that no longer exist; it never touches other refs, so
  another daemon's snapshots in the same repository stay.
- **Auto-off.** A repository whose snapshot (the successful attempt only) takes over a second twice in a
  row stops being snapshotted until the daemon restarts, with one `checkpoint.disabled` event; a slow
  snapshot on a busy machine says nothing about the repository (a five-file repository took 2.3 s of wall time
  but 0.2 s of git CPU time with every core busy), so the verdict is on git's **CPU time**, counted through a job
  object around each git process (it includes the real git behind the Git for Windows launcher; measured: cpu
  171 ms for 115 ms of wall time on 10k files): slow means over a second of it. Only when no CPU time was counted
  (under 30 ms: non-Windows, or a counting that missed the real git) the wall time is judged, and then only for a
  repository whose index is at least 256 KiB and while a trivial `git --version` starts within 300 ms. Wall time,
  CPU time and the probe of a long snapshot are logged. Git messages are read in English (`LC_ALL=C`).
  `checkpoint.set_enabled {repo}` turns it back on. Nothing about it is saved to disk.
- **Undo** (`checkpoint.undo_plan`, `checkpoint.undo`; both, and `drop`, answer from their own thread so the
  app's other requests are not held up). Allowed only when the owning session is idle: its status is not
  Working or Waiting and it has printed nothing for 1.5 s (a report without the session's token cannot make a
  busy agent look idle). A turn's diff covers everything since the session's previous snapshot, so the
  stretch compared with other sessions is `from`..`at`, not just the time the agent worked; another session's
  edits during the owner's idle time are in the diff too. The plan lists every file of the turn (restore, delete,
  or skip for links and submodules) with a state: *shared* when a stretch of another session overlaps and
  its record lists the file, or may list it (a gap window, a record with too many files or unreadable ones),
  or that session is working in the folder right now; *modified* when the folder no longer matches the end of
  the turn, the file differed between turns (the look at the start), could not be read by the plan itself, by this
  or by the previous snapshot, was written before the turn's start (file mtime) or removed before it (its folder's mtime),
  has a file or link in its folder's place, or sits where a folder now holds files the turn did not leave there;
  else *clean*. A path inside a folder the turn made a submodule is skipped like the submodule: it is another repository's. Because every
  session's snapshot holds the others' concurrent edits, files in a shared folder are often shared. `undo` changes nothing and returns
  `needs_confirmation` unless every shared or modified file is named in `confirm`. The plan reads only the
  turn's files, by name, into a temporary index filled from the turn's tree (`read-tree`, then `add -A` with
  literal pathspecs from stdin, `-f` and `core.sparseCheckout=false`): it has no stat data or assume-unchanged
  marks to trust, and leaves out neither a file the turn stopped tracking and ignored nor one outside a sparse
  checkout, so a same-size edit cannot pass for the state the turn left, and nothing else in the folder is read.
  A path outside a sparse checkout is read when it is present and counts as changed when it is absent, as a sparse
  checkout leaves it, which asks more often than it must. This cost is not counted towards auto-off. Just before writing, `undo` compares each
  file's size and modification time with what they were just before the read; a file saved since is reported in
  `needs_confirmation` again, even if it was confirmed. That leaves the moment until `git` reaches the
  file, and a same-size save that also keeps its time: the gap is much smaller, not gone. After any refusal or
  error the dialog reads the plan again and keeps only the safe files ticked, so the next press does not carry a
  tick made on the old plan. A confirmation still names a path, not a version: a file ticked in the dialog and saved
  again while the dialog stays open, with no refusal in between, is overwritten. Deletes run first, so a case-only
  rename or a file and folder that swapped places go back cleanly; they remove only paths that pass `safe_rel`
  and are not behind a link, then folders they leave empty. Restores are `git restore --source=<base> --worktree`
  with literal pathspecs from stdin, on a copy of the index stamped second 1 of 1970, so a file that only looks
  like its index entry is still written and the real index's lock is not involved. The copy is made before anything
  is written. If a write fails, what was done stays done, no `undo` step is recorded, and repeating the undo
  finishes it. A file already equal to its state before the turn
  is skipped, so an undo can be repeated. The result is recorded as its own `undo` step. Restores follow the
  user's git settings (CRLF with `core.autocrlf`): a file can come back with other line endings, and the dialog
  says so.
- **Reading.** `checkpoint.list`, `diff` (files of a turn with counts), `blob` (a file at the end of a turn or,
  with `before`, as the turn found it; 8 MiB cap), `owners` (who touched which files in the folder, closed
  sessions included).
- **App.** Right panel tab *Turns* (`turn-timeline.tsx`, lazy): turns, expanded files, the files a turn produced,
  the owners view and the undo preview. The panel stays on the session chosen (or the focused one when it
  opened) and the dialog is bound to the session and turn it was opened for. A file opens a `diff` pane or a
  `file` pane with `rev` (the diff view and `turn-file-view.tsx` read the snapshot instead of the folder; paths
  are made project-relative with the repository prefix); markdown renders block by block and a comment becomes a
  review note on that block's source line. The watcher ignores `.git/refs/kelpie/**`. `DiffView` is lazy too
  (it freed more entry-chunk space than the new views use).

Measured, Windows 10, release build, quiet machine, `cargo test -p kelpied --release snapshot_cost -- --ignored
--nocapture` (`KELPIE_CP_FILES`, `KELPIE_CP_RUNS`): 10,000 files, a turn that edits 3 files and adds 1. First
version (12 turns, below-normal priority, 8 git starts): baseline 0.53 s, changed turn p50 0.74 s / p95 0.80 s,
unchanged turn p50 0.25 s / p95 0.28 s. Now (10 turns, normal priority, repository remembered, HEAD resolved by
`commit-tree`): baseline 0.38 s, changed turn **p50 0.38 s / p95 0.39 s**, unchanged turn p50 0.15 s / p95 0.16 s;
repository growth about 870 KiB per 100 turns. After the second review a detection-only look runs at each
turn's start (p50 133 ms / p95 145 ms on 10k files, like an unchanged snapshot) and the later measurement reads
baseline 0.34 s, changed turn p50 0.33 s / p95 0.35 s, unchanged p50 0.14 s: a turn now costs about 0.46 s of git
work. Most of the time is git walking 10k files and starting processes; it still does not meet the 150 ms budget for a changed turn, hence the default.

Reading every file instead of trusting the stat cache was measured for snapshots and rejected (debug test binary,
same bench, `KELPIE_CP_REPO` reuses one repository, `KELPIE_CP_REPEATS` sets the file size; Windows 10, 10k files,
3.3 MB). Trusting it: unchanged turn p50 153-160 ms, git CPU 156-203 ms; changed turn p50 357-392 ms, git CPU
265-296 ms. Reading every file: unchanged turn p50 1004 ms, git CPU 1000 ms; changed turn p50 1232 ms, git CPU
1156 ms, and two such snapshots switched the repository off. The kept design is as cheap as before, also on 10k files
of 208 MB (unchanged p50 157 ms, changed p50 363 ms). An undo reads only the turn's files: `undo_plan` of a four-file
turn takes p50 411-433 ms on 3.3 MB and 402-410 ms on 208 MB (it took 1.14-1.18 s and 1.97 s reading the whole folder),
on its own thread and outside the auto-off count, but under the repository's lock, so snapshots wait behind it. Turns
with large files cost what reading those files costs, and turns with many files cost more per file: on a repository of
10k small files, `git add` of the named paths took 150 ms for 100 paths, 1.17 s for 1,000 and 9.26 s for 10,000 (an
unrestricted `add` on the same temporary index took about 5 s), and `git restore` 238 ms, 1.40 s and 12.7 s. On 30k
files `add` took 226 ms for 100 paths; larger turns there were not measured. Matching paths costs roughly entries times
paths, so a turn touching most of a much larger repository is slow to preview. No fallback to an unrestricted `add` is
used: it reads the whole folder, and could not take `-f` without adding every ignored file.

A 100,000-file repository was not measured (building the fixture did not finish in 90 minutes); expect several seconds per snapshot there, so such a repository switches itself off after two.

## App-side services (Rust core)

| Module | Does |
|---|---|
| `agent_history.rs` | Lists past Claude / Codex / OMP conversations from their transcripts (`~/.claude/projects`, `~/.codex/sessions` incl. `.jsonl.zst`, `~/.omp/agent/sessions`). Only the first 512 KB of a file (plus Claude's tail for its latest title) is read; results are cached by mtime/size in `history-cache.json`. Prompt counts run on two background threads, resume from the last counted line of append-only files, and emit `agent-history-counted`. |
| `session_export.rs` | Markdown export of one listed conversation (`agent_session_export {agent, id, cwd?, home?, title?, path}` → `{path, skipped, truncated}`; claude / codex / omp only). The transcript is found by id under the agent's own folder (`session_usage::resolve_in`, plus Codex `.jsonl.zst`), never through a path inside a transcript; it is streamed (lines over 32 MiB skipped, output capped at 16 MiB with a note) on a blocking thread. Each text piece passes `kelpie_proto::redact` before it is cut (tool input / output: 40 lines, 4,000 characters; only that much plus a 4 KiB margin is redacted) and fenced; structured tool input and JSON tool output (whole, or one JSON value per line) have every string redacted before serialising (JSON escapes hide line starts from the patterns; every number or string under a secret-named key, at any depth, is masked), then the text again: the ranges `kelpie_proto::redact::redact_ranges` finds in the text as written and as read with JSON escapes undone are merged and masked, then filtered once more. User / assistant text is contained (`contain`): every message (an entry's text) has its own heading, so a list or code block cannot run on into the next; `pulldown-cmark` (parse only, GFM tables / task lists / strikethrough like the app's `marked`) gives the ranges of fenced, indented and inline code, and every tag-like `<` (then a letter, `/`, `!` or `?`) outside them is escaped; the result is parsed again and must hold no raw HTML and leave a following heading a heading (escaping is redone by the new code ranges at most three times). A message left inside an open code fence (an interrupted reply), one with a fence `marked` would end early (its closer rule accepts the opener run followed by any mix of backticks and tildes, CommonMark's does not), one nested more than 100 blockquotes / lists deep (`marked` overflows its stack), or one that does not pass, is written whole as plain text in an outer fence longer than any backtick or tilde run in it. Escaping walks the sorted code ranges with a cursor (linear). The golden files, and `adversarial.md` (every hostile message from the reviews as an export writes it, rewritten by the ignored `bless` test and checked byte for byte), are rendered with `marked` by `app/src/lib/session-export-goldens.test.ts` (part of `pnpm test`; alone: `pnpm exec vitest run src/lib/session-export-goldens.test.ts`): every heading and `<details>` survives and no tag outside an allow-list, comment, processing instruction or declaration appears outside code. Thinking is dropped, images and attachments are named. OMP sessions are trees: only the active branch (leaf, or an off-branch entry's `activeLeafId`, back to the root by `parentId`, a root's parent being none or the session header) is exported; Claude (whose `parentUuid` chain also forks for parallel tool results) and Codex are exported in file order. LF line endings; written beside the chosen file through a uniquely named, newly created temporary file that is renamed over it and removed on any failure (refused for a relative path, a device path, the transcript itself, or a network account home). Conversation ids must be file-safe (no `:`, `..` or separators; the shared resolver checks this for usage too). Golden files: `app/src-tauri/tests/fixtures/session-export/` (synthetic), rewritten by the ignored `session_export::tests::bless` test. With `KELPIE_E2E`, `KELPIE_AGENT_CONFIG_HOME` also replaces the home under which OMP's sessions are read (list, usage, export). |
| `session_usage.rs`, `usage_report.rs` | Context / tokens / cost of a conversation from its transcript (path resolution and the per-file aggregate cache; the Claude, Codex and OMP parsers, reverse tail and prices are `kelpie_proto::usage`, shared with the daemon) and the cost report for the Usage page. See "Context, tokens and cost". |
| `usage.rs`, `usage/` | Plan windows per agent for the status bar's quota chips (`usage_fetch {claude_dir?, codex_dir?, manual?}`), from the sources in "Plan usage sources" below. Tokens never leave this module; the webview gets percentages, reset times, the plan and, for reported numbers, when they were current (`updated_at`). |
| `sys_stats.rs` | Memory of the app + WebView tree, the daemon and its descendants (PID-reuse safe). |
| `git.rs` | Status, branch summary, diffs, staging, commits, worktrees (`add` new or existing branch / `remove` / `prune`, file at a revision, commits only a detached HEAD reaches). |
| `git_basics.rs` | Branch switcher (refused before git when another worktree holds the branch, the tree is dirty, an operation is in progress, or a detached HEAD has commits no ref reaches; hooks run as in a terminal), compact log (last 100), stash list with apply / drop. Branch names must be existing `refs/heads/` names that cannot read as options. A stash action names `stash@{N}` plus the commit the list showed and is refused when they no longer match (the stash is per repository, shared by worktrees); apply then uses the commit itself; after a drop the list is compared with the one taken just before (never git's message, which a remote host may translate), any other stash that went missing is stored back, and anything unconfirmed is an error naming the commit. |
| `updater.rs` | Updates through `tauri-plugin-updater`: `latest.json` from GitHub Releases, verified with the minisign public key in `tauri.conf.json`. Install = download (signature checked) → installer (Windows, passive with restart; the app exits) or in-place bundle swap and restart (macOS; Linux: the AppImage, or a `.deb` through `pkexec dpkg -i`). The daemon is never stopped. Dev builds and `KELPIE_E2E` runs never check. Endpoint/key overrides and a dry install exist only with the `e2e-updater` feature. |

### Plan usage sources

Each source fails on its own; an error starting with `not signed in` or `no ` means there is nothing to read (the app shows
no "!" for it, and an agent with Kelpie's own measure shows that). Every credential is only read: never refreshed, written
or moved, and an expired one waits for the agent to renew it. Requests identify as Kelpie (`kelpie/<version>`), never as the
vendor's CLI. The endpoints marked internal are not documented APIs (CodexBar uses the same ones) and may change.

| Agent | Where the numbers come from | Credential read | Windows |
|---|---|---|---|
| Claude Code | Its status line input (`rate_limits`), kept by `kelpied hook claude-status` in `<data>/claude-limits/<key>.json` per config home (`kelpie_proto::claude_limits`). Every session of the account writes the same file and redraws its status line with the limits of its own last answer, so only a session with a new answer changes the numbers or their time (`seen` remembers each session's last answer). No request, no token. | none (plan from `oauthAccount` in `.claude.json`) | 5 h, week, gateway spend limit; a window past its reset is dropped |
| Codex | `chatgpt.com/backend-api/wham/usage` (internal) | `$CODEX_HOME/auth.json` | 5 h, week, extra per-model limits |
| Gemini CLI | Code Assist `loadCodeAssist` → `retrieveUserQuota` (internal) | `~/.gemini/oauth_creds.json` | daily per model |
| Antigravity | `agy --log-file <temp> usage --json`, run by the app with no shell, no window and a 30 s limit, at most every 15 minutes (on Refresh: 30 s); the temporary log is removed | none (agy's own sign-in, inside agy) | per model group: 5 h, week |
| Devin | `https://<devin_webapp_host>/api/<org>/billing/quota/usage` (internal; the host must be a `devin.ai` one) | `credentials.toml` (`%APPDATA%\devin`, else `$XDG_DATA_HOME/devin` or `~/.local/share/devin`), org from the CLI's `config.json` `devin.org_id` | day (unless hidden), week |
| GitHub Copilot | `api.github.com/copilot_internal/user` (internal) | `COPILOT_GITHUB_TOKEN`, Windows Credential Manager entries naming `copilot-cli`, or a token in `$COPILOT_HOME/config.json` (`~/.copilot`); the macOS keychain is not read (it would ask for a password) | month: premium requests, chat |
| Cursor | `cursor.com/api/usage-summary` (internal), the JWT as the `WorkosCursorSessionToken` cookie | `accessToken` of the CLI's `auth.json` (`$XDG_CONFIG_HOME/cursor`, `~/.config/cursor`, `~/.cursor`) while valid | billing cycle: total, Auto, API |
| Kimi | `api.kimi.com/coding/v1/usages` (internal) | `access_token` of `credentials/kimi-code.json` in `$KIMI_CODE_HOME`, `~/.kimi-code` or `~/.kimi`, while valid | 5 h, week, month |

**Claude's status line.** The `--settings` file Kelpie gives the Claude sessions it starts sets `statusLine` to
`"<kelpied>" hook claude-status` (with `padding`, `refreshInterval` and `hideVimModeIndicator` copied from the person's user
settings). That command keeps the limits (written only when they change or the record is a minute old), then runs the
person's own status line, the first `statusLine` command of `<project>/.claude/settings.local.json`,
`<project>/.claude/settings.json` and `<config home>/settings.json` (the project from the input's `workspace`), with the same
input on stdin through the shell Claude Code uses (Git Bash, else PowerShell, on Windows; `/bin/sh` elsewhere), no window,
for at most 10 s, and prints its output and ends with its code. Without one it prints nothing. No settings file of the person
is written. The numbers exist only once a session has had an answer: the card says how old they are and dims the chip
after an hour. The key of a config home is FNV-1a of its path (one separator style, lower case on Windows), so the hook
(`CLAUDE_CONFIG_DIR`, else `~/.claude`) and the app (the active account's folder) find the same file.

**Updates keep sessions running.** Windows cannot replace a running program, so the app
(`daemon_runtime.rs`, release builds) starts the daemon from a copy in one of two fixed slots,
`<data dir>/daemon/a` or `…/b` (`kelpied.exe`, `conpty.dll`, `OpenConsole.exe` — the sideloaded ConPTY
starts its console hosts from its own folder; `build.txt`, written last, names the build). A new
build goes into the slot no daemon runs from; two fixed paths keep firewall rules (phone access)
and paths an agent was told valid across updates. The installer replaces the install folder while that daemon
and every session keep running; the installer restarts the app, which reconnects to them.
`checkDaemonApi` (run before interrupted agents resume) sees the older daemon and keeps it until no
session runs on it — checked again from the daemon's own list after 10 s of quiet, since a session can
be down for a moment (restart keeping the conversation, terminal↔chat switch); newer daemons also
refuse `daemon.shutdown {if_idle}` while anything runs — then it shuts it down and the app starts
the new copy; or the user picks *Switch now* (graceful stop: sessions come
back interrupted, agents resume). An updated app therefore has to work with an older daemon (API level
6 or newer): features that need newer RPCs check `daemon.info.api` and stay hidden until the
switch. A daemon started from a slot
removes anything else in `daemon/` no daemon runs from (`runtimes.rs`). A release that fixes a
daemon security problem raises `DAEMON_SECURITY_LEVEL`; against an older daemon the app then keeps a
*Switch session daemon* chip in the status bar until the user switches — it never stops sessions
by itself. macOS replaces
the bundle in place while the daemon keeps running from the old inode.

The NSIS hooks (`installer/hooks.nsh` → `installer/stop-daemon.ps1`) close the app first (Tauri's
`CheckIfAppIsRunning`), then stop only programs **directly in `$INSTDIR`** — a daemon started by
Kelpie 0.1.x before copies existed, gracefully with `kelpied stop --wait` and a wait for its exit —
compared in 8.3 form. The uninstaller an upgrade runs in place ("uninstall before installing",
`$EXEDIR == $INSTDIR`) does the same; only a real uninstall also stops and removes the copies in
`$LOCALAPPDATA\Kelpie\daemon`. `daemon.info.exe` tells the update dialog whether this update still has
to stop sessions (a daemon from the install folder: the one-time move from 0.1.x). A legacy daemon whose session runs the installer makes it refuse
(exit 3) rather than end that session. A graceful stop keeps sessions resumable: `persist(true)`
saves them as running before the process exits, and `restore()` marks them interrupted. Releases: tag `v<version>` → `.github/workflows/release.yml` builds and signs
(`tauri.updater.json` turns on updater artifacts; macOS as one `universal-apple-darwin` build whose
sidecars `build-release.sh` stages for each architecture before joining them with `lipo`
when `KELPIE_TARGET` says so), and
`scripts/release/latest_json.py` writes the manifest (`darwin-aarch64` and `darwin-x86_64` both point
at the universal bundle; `linux-x86_64` at the signed AppImage from the `ubuntu-22.04` job) into a
**draft** release; apps see it once the draft is published.
The release job fetches the remote tag object into a separate ref before reading its
description; a checkout-local lightweight ref must not turn annotated release notes into
the merge commit message.
Each runner checks only its own platform's app binary before uploading artifacts. A missing
binary or a compiled updater test override stops the build before a draft can be published.

## Worktrees

A git worktree is a project with `parentId` (its repository) and `branch`; it has its own
tabs, layouts and sessions and switches like any project. Removal checks for changes and
commits only the worktree holds, leaves the worktree, stops sessions in its folder and waits
for their processes (Windows cannot delete a folder in use), stops watching the folder (an
unwatch that arrives while the watcher is still being created cancels it), then runs `git
worktree remove` — never deleting the branch; a deleted folder that something still holds open
lingers until the handle closes, so the leftover check waits up to 3 s. `.kelpie.yaml` (setup commands, default tabs) is read from the base
commit, shown in full, and runs only when the user opts in; approval is remembered per
repository by the file's hash.

Kelpie's local worktree commands share an OS file lock in the common Git directory
(`kelpie-proto/src/worktree_lock.rs`). Daemon run creation, desktop add/list/remove/prune,
and Finish scratch-worktree commands use the same lock across processes and linked
worktrees. This prevents Git from scanning another creation's incomplete administrative
files. The desktop waits on a blocking thread; copying/linking ignored files and running
checks happen after the lock is released. The lock file is kept permanently so all openers
lock the same inode. Remote Git and independently invoked external Git commands do not
participate in this local coordination.

Folder links use filesystem APIs, not a command interpreter: Unix symlinks and Windows
mount-point reparse points (junctions). Windows targets are canonicalized and encoded as
UTF-16; shell metacharacters in a directory name remain literal. A failed junction creation
removes only its newly-created empty destination, never source contents or an existing target.

### Review queue and Finish

The queue is the board status (`meta.rs`: todo / progress / review / done, shared with agents through
`kelpied worktree set --status`; `meta.updated` moves the card). Nothing else stores "in review".
`app/src-tauri/src/git_finish.rs` holds the git side; `lib/review-queue.ts` and `lib/finish.ts` decide
and sequence.

- **Summaries** (`review_changes`): per worktree, the files changed against the merge base with its
  repository's current branch (committed, staged, edited and untracked, once each), +/- lines, commit and
  uncommitted counts, and whether the change touches `.kelpie.yaml`. Answered from a cache keyed by the
  mtimes of the worktree's `HEAD` and index, the branch's and the base's references and `packed-refs`
  (read without running git), for at most 30 s because edits of tracked files do not touch the index;
  `force` skips it. 20 cached summaries answer in about 10 ms; cold, one costs ~130 ms of git on Windows.
- **Overlap watch**: for a repository with two or more worktrees (the repository's own folder counts)
  that have a live agent, every 30 s while the window is visible and 1.5 s after a `session.turn`, the
  summaries are intersected and each row shows "Also changed in <worktree>". With fewer than two active,
  no scan runs.
- **`.kelpie.yaml` `check:`** (a list of commands, one program and its arguments each, no shell) is read
  from the base branch's committed file (`configAtRef`), never from the working copy or the branch being
  merged, and runs only when that file's hash is the approved one (`approveSetup`, which also remembers
  the approved list so a change is shown as a diff). A change that touches `.kelpie.yaml` is flagged on the
  card and blocks the checks unless the user allows the base's list explicitly.
- **Finish** order (`finish_integrate` does 3-7, the app does 1-2 and the removal):
  1. the app stops the worktree's sessions and waits for their processes, then `finish_inspect` lists the
     worktree again; its HEAD must be on the branch the dialog named (`symbolic-ref`; the backend refuses a
     detached HEAD or another branch in the WIP commit and in `finish_integrate`);
  2. `finish_wip_commit(paths)`: only the confirmed files, as literal pathspecs; files that appeared since
     are returned in `extra` and nothing is committed; embedded repositories are refused; one commit
     "WIP from <agent>". `finish_integrate` itself refuses a worktree that still has uncommitted files;
  3. `merge-tree --write-tree` of base and branch (squash: `commit-tree` with the base as parent; merge:
     both parents; rebase: each commit replayed as a three-way merge against its parent, authors kept,
     merge commits refused). A conflict stops here;
  4. the approved commands run in a scratch worktree (`git worktree add --detach`) at that commit, with the
     base's `copy:` / `link:` brought in; the program is looked up on PATH, never in the checked-out
     folder; the scratch folder is deleted by Kelpie (`unlink_shared`, then `remove_dir_all`), not with
     `--force`; the first failure stops;
  5. `update-ref <base> <new> <old>` (compare-and-swap; a base that moved is `base_moved`, nothing changed).
     Where the base is checked out (the main checkout or another worktree) must have no change to tracked
     files, and no path the merge adds may already exist there (`diff --diff-filter=A old new`, covering
     untracked and ignored files), checked before the checks and again before the swap; afterwards that
     folder is brought up to date with `read-tree -m -u <old> <new>`, and if that fails the reference is put
     back. The `.kelpie.yaml` rule is enforced here too: a candidate that edits `.kelpie.yaml` / `.erka.yaml`
     with checks to run is `config_blocked` unless `allow_config_change` is passed;
  6. the branch is deleted only after `merge-base --is-ancestor`, or when merging it into the new base
     would change nothing (tree equality, for squash and rebase). A worktree that has it checked out is
     detached at the tip first (files unchanged), otherwise the worktree would read as full of staged files
     and `git worktree remove` would need `--force`;
  7. the worktree is removed last by the existing removal (its shared links are taken out first and put back
     if the removal fails; the branch is restored and the worktree re-attached to it).
  The card is set to Done after step 5, and errors after it are reported with the merge (`merged` with the
  branch note), never as "stopped". Nothing uses `--force` or `reset`. The sequence's own git runs with
  `core.hooksPath=/dev/null` (user hooks do not run for Kelpie's bookkeeping commits and reference updates;
  git resolves it itself on Windows, and nothing can be planted in a path that is not a folder; the daemon's
  snapshot git calls use the same), `LC_ALL=C` and no prompts; the user's commit identity is used, or
  "Kelpie". `commit-tree` ignores `commit.gpgSign`, so
  when it is true (`config --type=bool`) every `commit-tree` gets `-S` and git applies the key and format;
  signing, like every other wait, is bounded by two minutes and Cancel and fails before
  anything moves. Cancel belongs to one Finish (`finish_cancel(worktree)`, cleared by `finish_reset` when a
  Finish begins and ends and when `finish_integrate` returns): the app checks it between steps (stopping
  sessions, listing, WIP commit, merge), the backend ends a running signing or check; before the base moves it
  means nothing changed, after it the run only skips the cleanup and reports the merge as it is. Approvals are
  stored as content, not a hash: the canonical text of `setup`/`tabs`/`copy`/`link`, and the exact `check:` list.
  The check folder gets the base's `copy:`/`link:` only when the first is approved. Stale `kelpie-finish-<pid>-*`
  worktrees of dead processes are removed (links first) before each check run. Checks run in a Windows Job object with kill-on-close (a process group elsewhere), so a
  timeout or Cancel ends the whole tree; output is kept as a tail ring, not buffered. Summaries and overlap
  scans run on their own two-slot git pool (`git_review`) so they never queue interactive git calls; the
  overlap watch asks for names only. A worktree records the branch it was created from (`Project.baseBranch`)
  and Finish merges into that; for older worktrees it is the repository's current branch, confirmed in the
  dialog. Before removing a worktree Finish asks the daemon to `checkpoint.drop` it, so a turn-end snapshot
  does not hold files open; a removal that fails relinks the shared folders only while git still lists the
  worktree.
- **Automations** carry `deliver` (`review` or empty, API 11): when the run's first turn ends (or the
  session exits) the daemon does `meta.set status=review` on the automation's folder (the existing record
  above it, like `kelpied worktree set`). An older daemon ignores the field; the app hides the option below
  API 11. The mapping lives in memory, so a daemon restart during a run drops the delivery.
- **Event-triggered automations** (API 15) are described under "Automations" in the daemon list above. The
  window reports what only it can see: `app/src-tauri/src/watcher.rs` sends each batch's changed files
  (at most 200) to the daemon, `lib/pull-requests.ts` reports a failing pull request once, `lib/finish.ts`
  reports a finished worktree, and `lib/automation-events.ts` holds the global switch and the five-minute
  pull request look. File, pull request and finish triggers therefore fire only while the window runs; the
  settings page says so next to each.

### Cross-review and best-of-N

Review notes, run worktrees that bring ignored files, and the compare view (API 13). An app that
finds an older daemon keeps everything it did before: notes stay in `app-state.json`, run
worktrees start as clean checkouts, and the new buttons that need the daemon say so.

- **Review notes in the daemon** (`notes.rs`, `review-notes.json`): `note.add|list|clear`, keyed by the
  worktree folder (the folder holding `.git` at or above the path given, spelled like `meta.rs` keys
  folders; a path that does not exist is its own key, never the repository around it), broadcast as
  `notes.changed {path, notes}` to the user's connections and to the session of that worktree only (the
  daemon records each connection's role at `auth`; unauthenticated ones are sent nothing). A note is `{id, path, line, side, text, note, at,
  by?}`; text is stripped of control and bidi characters, 500 notes per worktree, 4000 characters each.
  One store feeds the diff gutter, the review card's *Request changes*, `@note` of the composer and an
  agent's `kelpied review add <file>:<line> "<text>" [--old] [--base REF]`. The app gives `side` and
  `text` (it showed the line); for an agent the daemon works them out: `git diff -U0` of the file
  against `--base`, else the uncommitted changes, then the default branch's merge base (`--no-ext-diff
  --no-textconv`, literal pathspecs, the ref checked not to be an option); a line outside every diff is
  quoted from the file (a regular file whose real path is inside the worktree), a removed line must be in
  a diff. Capability: `note.add|list` are in the session surface and also in the restricted one, but
  `auth.rs` rewrites their params for a session — `path` becomes its own worktree (another worktree is
  refused), `id`, `at`, `side`, `text` and `by` are dropped, `by_session` names the agent — so a program
  cannot write a note elsewhere or in the user's name, and `note.list` without a folder (every worktree's
  notes) answers the user only. For every method a session (or claimed id) calls, missing params are `{}`
  and any other non-object is refused before the method sees it (a struct deserialises from an array).
  `note.clear` and `note.keys` (which key a folder's notes are filed under) are the user's. `removeWorktree`
  clears a worktree's notes before it removes the folder.
- **Checks owed** (`owed.rs`, `daemon/owed_rpc.rs`, `owed.json`, API 47): the record of real-world checks a change still owes. An entry is
  `{id, project, pr?, commit?, kind, what, closes_by, opened_by, opened_ms, closed_ms?, closed_by?, evidence?}`: `kind` is `real_app`,
  `phone`, `clean_machine`, `soak` or `owner`; `what`, `closes_by` and `evidence` are one line each, with control and bidi characters
  dropped and cut at 300, 300 and 500 characters; `opened_by` is `user` or `session:<id>`. `owed.open {project, pr?, commit?, kind, what,
  closes_by}` refuses an entry that says nothing about how it closes; the same open check (project, pull request, kind, text) is one entry.
  `owed.close {id, evidence}` needs the evidence (a path, a link, the owner's word) and closes once. `owed.list {project?}` answers the open
  entries first, oldest first, then the closed ones, last closed first. At most 50 open entries a project, 200 open in all and 500 closed
  (the one closed longest ago goes first). The file is written through `save_state` (durable, with `.prev`); when it exists and can be used
  neither from the file nor from `.prev`, the record starts empty and read-only: every write is refused and the file is left as it is (a
  copy of a damaged one is kept beside it). A session's programs may call `owed.open|list` for their own project only (a project named in
  the request must be the session's; `authorize` writes `session_id`) and never `owed.close`. Changes are broadcast as `owed.changed
  {project, owed}` to the user's connections. `sub.report` and `run.report` take an optional `owes: [{kind, what, closes_by}]` (at most 4):
  each valid item opens an entry for the reporting session's project (a run's task falls back to the run's), opened by that session. The
  report is recorded first and is never refused for its `owes`; the answer carries `owes: {opened, refused}`, and each refusal says which
  item and what is wrong.
- **Migration**: when the app meets a daemon of API 13 or newer it first asks for `note.list`, then — once
  per run of the app — takes `ipc.stateBackup("notes")` (the existing versioned copy of `app-state.json`),
  sends every note of `AppState.reviewNotes` with its own id, time, side and text, and drops a project's
  notes from the state only after the daemon has all of them (a note id the daemon already has is kept
  once, so a stop in the middle repeats safely). Without a backup nothing moves. `store.notesFor` reads
  the notes filed under the project's own key (`note.keys`; exact, so a worktree inside another folder
  never shows or sends that folder's notes) plus whatever is still local. *Request changes* clears the
  notes it sent, by id.
- **Run worktrees bring `copy:` / `link:`** (`kelpie-proto/src/materialize.rs`, shared with the app's
  `worktree_files.rs`; same order of checks as before, each entry looked at again just before it is brought,
  and an entry inside or around one already brought is skipped, so a copy never writes through a link onto
  the repository's own file; one `git check-ignore` run per worktree, one per entry if it fails):
  `create_task_worktree` calls `materialize` after `git worktree add` when the run has a
  `materialize: {copy, link}`. The daemon cannot see the app's approvals, so the app sends the field only
  for a repository whose `.kelpie.yaml` the user approved (then `.worktreeinclude` entries are read too,
  as for any new worktree; nothing approved, nothing sent, nothing brought) — from Try with N agents and
  from the Runs page's New run editor, which shows the same size line; a session's `run.create` has the
  field removed whatever shape its params have. A task records `base` (the branch the run folder was on,
  for Finish) and `brought` (structured: linked, copied, left out with the reason; the app words it). `worktree_materialize_estimate` measures the same selection
  for the size shown before a run starts. Tasks start on blocking threads; worktree Git metadata
  operations are serialized per repository, while materialization and independent repositories
  remain parallel. The five-worktree regression starts all creators together and checks that
  each receives its approved dependency link. A task retried or sent back by review reuses its branch and
  folder; when the folder was removed, the branch is checked out there again.
- **Review with…** (`lib/review-with.ts`, lazy dialog): a new session in the worktree with the review
  prompt (the quick command called *Review prompt*, else a built-in text; editable in the dialog), the
  instruction for `kelpied review add` (when the daemon takes notes) and the diff against the worktree's
  base — `git_context` branch + worktree parts, 48 KB at most, in fences longer than any backtick run
  inside — all passed through `redact` and `startWithPrompt`/`store.newSession(prompt)`, i.e. the daemon's
  first-prompt path (an argument up to 8 kB, else a bracketed paste, sanitised there).
- **Try with N agents** (`lib/try-agents.ts`, lazy dialog): one prompt, 2–5 agents, creates an ordinary
  Run of N tasks with `worktree: true`, no dependencies and no new field. The prompt is redacted once
  and capped at 64 KB.
- **Compare** (`run-compare.tsx`, lazy; the model is `lib/run-compare.ts`): a tab of the Runs page for a run
  with two or more worktree tasks. It reads each candidate's worktree once (`review_changes` cache, the
  base's checks, turns from `checkpoint.list`, cost from the usage readings) and again when a task
  changes state; only the elapsed time of a candidate still running ticks. *Use this one* confirms,
  listing what goes, stops the other candidates at once (`run.task_skip`, their sessions closed and waited
  for) and records each one's commit and uncommitted files, then opens the winner's Finish with a hook
  (`finishSucceeded`). When Finish has merged the work and removed the worktree, a candidate that still holds
  exactly what was recorded has its uncommitted files saved in a WIP commit (`finish_wip_commit`, the files
  that were recorded), its worktree removed the ordinary way (never `--force`) and its branch deleted with
  `branch -d`, which refuses an unmerged one: the branch stays with the candidate's work and the Activity
  entry says so. A candidate that changed after the confirmation (a commit, a file), could not be stopped
  or cannot be removed without force is left as it is, with the reason. *Discard…* does the same for one
  candidate. The run engine's adoption of worktree tasks as sidebar projects skips folders that no longer
  exist and worktrees removed in this session.

### Spec workspace

The Plan tab (`plan-panel.tsx`, lazy; the model is `lib/spec-index.ts`) reads the repository's markdown plans
as phases and tasks. It has no daemon part and no store of its own: checkbox state is the file's, and a
task's run status is the Runs engine's.

- **Detection**: `plans/*/plan.md` + `phase-*.md` (one folder level), `specs/**`, `.kiro/specs/**` and
  `docs/plans/**` (to six levels, 300 files, 256 KB each). Only paths found by walking the project are used,
  never a path named inside a file; symlinks and junctions are not entered (a root that is one is skipped),
  and names with control, bidirectional or quote characters are not listed. A remote project has the tab too: the same
  calls go through `fs_list_dir` / `fs_read_file` / `fs_write_file` / `fs_create`, which speak ssh for an `ssh://` root
  (the link check uses the listing's symlink flag; times are whole seconds, content is compared by digest). There
  is no watcher on a host: the panel reads again on demand.
- **Parsing**: marked's block lexer over the whole file, inline tokens only for headings and the first block
  of a task (most of the cost); line numbers come from the raw text of the tokens, which is checked against
  the checkbox pattern on that line (a task whose line cannot be confirmed is shown but not tickable).
  `parseSpec` never throws. A task's id is `spec-` plus a hash of the file path, its text and its occurrence.
- **Live**: the index listens to the existing `fs-changed` events only while the tab is open. Events for
  folders outside the four roots are ignored; the rest are debounced for 300 ms and reconcile only the
  folders named (a new folder is found through its parent's listing, which also tells whether it is a link).
  A root created later (`specs/`, `docs/plans/`, `.kiro/specs/`, found from the project root's, `docs`' or `.kiro`'s own event and the new root's) is
  looked for in its parent's listing, only while one of the four is unknown; no deeper watcher root is added. `stats` counts scans, reads
  and parses (the e2e checks they stay still while the tab is closed). A file is always parsed whole (any cut changes what is a task: html
  comments and blocks, nested fences and reference definitions reach across lines). Files over 8 KB are parsed in a worker
  (`spec-worker.ts` runs `parseSpec`; `spec-parse-client.ts` is the page's side, with a parse in place when there is no worker or it
  fails), because marked's list tokenizer slows with every item of one list (a 256 KB list takes a few hundred milliseconds): the
  page only posts the text and receives the plain result. Rows are keyed by position, so an edit does not rebuild them. `docs` and
  `.kiro` are checked as plain folders too, not only the root inside them.
- **Tick**: `index.tick` re-reads the file, requires its time and content digest to be the ones parsed and
  the task's line to be unchanged, checks that the file and every folder above it are still plain entries,
  then writes through `fs_write_file` with the time it just read as `expectedMtime` and the POSIX `cksum` of the bytes it read as
  `expectedCksum` (on a host both are checked right before the write, and the content goes to a temporary file made by `mktemp "<target>.kelpie-tmp.XXXXXX"` in the target's own folder (exclusive, mode 0600,
  removed by a trap on every failure; no `mktemp` on the host means no write), whose size and checksum are checked before it replaces the
  file; the values reach the script as positional parameters (`set -- <quoted values>` in front of a constant script), never pasted into
  its text, so a file name cannot reach it, and a project at `/` confines nothing out of itself; a link is followed to its target (confined to the project for the index, not for the editor's save), the mode is copied with
  `chmod`, never `cp -p`, the owner is not touched, and a folder that cannot be written to gets an in-place write after the content
  is verified in a temporary file; a conditional write never recreates a file that is gone); it changes the one
  character and nothing else. A mismatch writes nothing and reads the file again. Text is decoded strictly as
  UTF-8 (a byte order mark is kept), so what is written back is exactly what was read.
- **Run with…** (`createSpecRun` in `lib/runs.ts`): a run with one task (`worktree` as chosen, the profile's
  flags, `materialize` only from an approved `.kelpie.yaml`). The prompt is the scrubbed instruction text
  followed by the file's mention expanded by `expandMentions` for the agent's kind; the heading and task text
  are added after the expansion so they cannot become mentions. `runOfSpecTask` finds a row's latest run by
  its task id, so there is no `task_ref` store.
- **Tasks on a host** (API level 14): `runs::Task.host` (`TaskHost`: ssh destination, port, `-F` config, absolute
  folder there) next to `worktree`. `build_run` validates it (destination of letters, digits and `._@:%[]-` that does not
  start with `-`; port other than 0; an absolute folder without control characters) and refuses a worktree on a host.
  `start_task` hands it to the ordinary session path as `remote` and `cwd`, so the launch is `agents::build_remote_launch`
  (ssh -t, the host's login shell) with `tmux: false` always: the task's end is the ssh session's exit (0 = done; any other code, including
  ssh's 255 for a dropped connection, = failed with "the agent on <host> stopped with the connection"), which tmux would make
  meaningless (a detach and a crash both exit 0, a dropped connection leaves the agent running). `Runs::step` also skips idle completion for
  such a task, and a task whose session came back `interrupted` after a daemon restart is failed and released (`Action::Release`
  clears the flag) so the app does not resume it as an agent no task follows. The same rule runs once at the end of `restore()` (`settle_host_tasks`),
  before any client is served, so an app set to resume sessions at once cannot restart the agent first; `release_session` marks the session
  data dirty, so a second stop does not bring the session back as interrupted. A worker that does not answer in 15 s is stopped: the file
  is parsed in place when it is at most 64 KB, and shown as too slow to read otherwise. The prompt of such a task leaves out the report command: it is a program of
  this computer. `auth::scope_session_params` refuses a `run.create` whose tasks name a host when the caller is a session
  (it does not drop it, which would run the task here), and refuses any `tasks` that is not a list of objects (a task sent as an array is
  deserialised field by field, and its tenth element is the host); claimed sessions cannot create runs at all. This does not stop a
  session from starting an ssh session through `session.create` with a `remote` (a separate, older door, noted as a follow-up). The app asks for a host
  only when `daemonApi() >= RUN_HOST_API` (an older daemon ignores the field and would run the task here), takes the folder from
  the remote project or from the folder linked to the project on a saved host, and adds that host's askpass environment
  (`ssh_session_env`) like any remote session.
- **New spec**: `createSpec` slugifies the name (ASCII, at most 48 characters, no Windows device names),
  refuses when `specs/` or the spec's folder is a link or any of the three files exists, and creates each
  file with `fs_create` (which refuses an existing one) before writing it.

## Sub-sessions

An agent in a session opens other agent sessions, steers them, and gets their reports back as a
new turn. Why this shape: the daemon owns sessions, mailboxes and delivery, so it works with the
window closed; a child is an ordinary session the user can open; nothing a child or a message says
counts as the user's consent. Rules live in `crates/kelpied/src/subs.rs` (pure, unit-tested) and
`daemon/sub_rpc.rs` (RPCs, spawn, delivery); the guide agents read is `sub_guide.rs`.

- **Lineage.** `SessionSpec` gains `parent`, `depth` (a person's session is 0; at most 3) and `report`
  `{status, summary, at, auto}`, all serde-default and persisted in `sessions.json`; old files load
  unchanged. Only the daemon sets them. Closing a parent leaves its children (the app shows an orphan
  in its project); `is_descendant` follows `parent` links, so closing a session in the middle of a
  chain cuts the ancestors off from what is below it. The sidebar nests a child only under a parent
  with the same `project_id`.
- **Policy** (`policy.json`, written atomically with its previous version, unknown keys kept, a damaged file
  restored from that version, one with no usable previous version copied to `policy.json.unreadable`): `sub_sessions` `off|ask|allow` (default `ask`) and `sub_max` (0 = auto, at
  most 64). `off` also stops launch-time injection (below) for sessions started afterwards; running
  sessions keep their tools and every call is refused.
- **Caps** (`subs::check_caps`; one `Slot` is held from the check until the child exists so concurrent
  spawns cannot overshoot, and the check repeats after an approval): policy not `off`, caller not
  `restricted` or remote, depth below 3, fewer than 10 busy children of the caller, fewer busy
  sub-sessions in all than the cap, machine load below L3. Auto cap = clamp(min(cores/2,
  (RAM GiB - 4)/2), 2, 8), worked out once per daemon run. *Busy* = alive and not finished, where
  finished = its run task ended, or it last reported itself `done`/`failed`, and it is not working or
  waiting on the user now (a finished child given more work counts again). Refusals say what runs and
  what to do. A run task made by a session passes the same check each tick: full limits make it wait
  (`Task.note`, one mail to the creating session); a policy turned off, a creator that is gone or a
  depth at the limit fails it.
- **Permissions.** A child never has more than its opener, by two best-effort classifiers in `subs.rs`.
  Strict `args_full_bypass` (the preset's Yolo flags, Claude `--dangerously-skip-permissions` or
  `--permission-mode bypassPermissions`, Codex `--dangerously-bypass-approvals-and-sandbox` or `--yolo`,
  Gemini `--yolo`/`--approval-mode yolo`, omp `--auto-approve`, a chat's runtime bypass) decides whether
  the child gets its own agent's Yolo flags. Broad `args_skip_permissions` (also `--allowedTools`,
  `--full-auto`, `-a never`, `-y`, ...) is used only for the message rule. A chat's mode comes from its
  launch command line and from what the daemon saw written (`ChatSession::skips_permissions`); a chat
  restored from `sessions.json` has no flags until the app starts it again. omp's preset now has
  `yolo: ["--auto-approve"]`, so Settings → Agents → Yolo launches omp with it.
- **Approvals** (`ask`). The caller's reply is deferred (thread `kelpie-sub-ask`, 5 minutes, at most 8
  pending and 3 per session). `sub.request` carries a task preview, `model`, `worktree` and
  `skips_prompts`. `sub.answer` is `once|session|always|deny`: `session` is a grant held in memory until
  that session closes or the daemon restarts; `always` sets the policy to `allow`. `sub.request_done`
  follows an answer, a `timeout` or a `cancelled`. A caller that hangs up, or a session that closes,
  withdraws its request at once and nothing starts. The app keeps a card in a signal, in Activity and in
  the inbox, because the window may be hidden.
- **Mailbox** (`Subs.mail`). Per recipient: text cleaned and cut to 4000 characters, 50 queued (the oldest
  are dropped and counted), the same text from the same sender within 60 s is one mail, 20 mails per
  minute per sender (automatic reports are not limited). What a program in a session sends (`sub.message`, `sub.report`) is
  refused above 2000 characters (`MAX_SENT_TEXT`), with the advice to name a file. A new report takes the place of the same
  child's unread `progress` notes and idle notice. Messages go to agent sessions only (a shell
  would run the text); a user-token message is labelled "a program run by the user". **Message rule:** a
  session that asks before it acts cannot message one that does not (broad classifier); the user token
  always may.
- **Delivery** (`deliver_mail`, the one-second ticker). Only to an agent that is alive and `Idle`
  (never `waiting`, `working` or exited), at most 6000 characters per turn, the rest stays queued; shells
  read mail with `sub.inbox`. A terminal session gets it in the background (`hand_over`, `mail_channel.rs`), without its prompt
  line, so a draft there and the place the person scrolled to stay:
  - Claude: the hook `kelpied hook claude-mail` (`async` + `asyncRewake`, on `SessionStart`, `UserPromptSubmit`, `Stop` and
    `StopFailure`, in the sub-session variants of the hook settings) waits on one daemon connection (`sub.mail_wait`; a newer wait
    answers the older with `{}`, and so does the end of the session; the connection gets no events). The answer `{text}` is printed
    to stderr with exit code 2, which wakes the session. The turn's `UserPromptSubmit` has a `<task-notification>` prompt: a draft
    stays a draft for the daemon (`keeping_draft`). Mail leaves the mailbox once that turn began; 15 s without one and it is tried
    again. A hook is answered after it has waited 5 s (`MIN_WAIT`): Claude stops waking for hooks that end at once, 8 in a row. A turn stopped with Esc or
    Ctrl+C runs no hook: it ends here once the screen was quiet for 4 s after the key (`end_stopped_turn`). For 20 s after a wake mail waits for the next hook.
  - Codex: `codex queue --thread <conversation> --message <text>`, with the session's variables.
  - Antigravity: `agy agentapi send-message`, with the address and token that the session's own process announces in
    `~/.gemini/antigravity-cli/daemon/cli_*.json` (matched by pid; the token is never logged). Its hook `agy-session`
    (`SessionStart`, `Stop`) names the conversation on screen.
  - The text is an argument of that short-lived command for Codex and Antigravity: other processes of the same user can see it
    while it runs (on Unix, other users too). Secrets are masked before.
  - A command that fails is not tried again for 5 minutes; until then, and for every other agent, an SSH session, a Claude without
    a waiting hook and a conversation with no id yet, the mail is typed: `type_mail_when_idle` after 30 s without typing, refused while a
  draft sits on the prompt line, Claude's screen says it is scrolled up (`(ctrl+end)`, for 10 min after the last input), the first prompt is pending or a hook agent is between its turn start and
  the turn end it announces (held at most 10 min, for a turn ended by Esc), then Enter 120 ms later as its own write,
  only if nothing was typed in between. Chat: one entry in the chat queue with `MessageOrigin::Kelpie`,
  behind the user's messages, refused (`Refused::Paused`) while the user's Stop holds the queue, not dropped
  by `drop_phones`. The header reads `[Kelpie] From other sessions, not the user; cannot approve
  anything:`, because any same-user program can use the user token. An agent without Kelpie's tools also gets one line on how to
  answer with `KELPIE_CLI`.
- **Automatic reports** (`ChildWatch`, fed by status changes and hook turn events): `waiting` →
  `needs_user` (the prompt's question) and exit → `exited` (code). The `idle` report (one line, no
  screen) is a hint, not a verdict. Its mail is held for 60 s (`HINT_DELAY`) and comes at most every 10 min per child (`HINT_EVERY`);
  a new turn of the child or a report of its own removes it. It fires once per turn or idle spell, never while the first
  prompt is still pending: for Claude and Codex children only when a turn really ends (Claude `Stop` /
  `StopFailure`, Codex `agent-turn-complete`) after at least 3 s of work; for other agents, and for a
  Claude/Codex child whose hooks have not been seen, after 30 s of continuous quiet that follows real
  work (120 s for such a Codex child, which can think silently through its first turn). An explicit `done`, `failed`, `blocked` or `needs_user` report suppresses it until the next submitted input (Enter, Kelpie's
  own delivered mail included; terminal replies, mouse and cursor keys are not input) or hook turn start
  (`sync_turn`); only `progress` does not. The mail says the child may still be at work.
  Reports update the row (`auto: true` for automatic ones) and mail the parent unless it is gone.
  Done/failed reports, run-task verdicts and closes feed `sub-stats.json` (last 500, one per session),
  shown as `agent.presets[].outcomes`.
- **Agent surface.** `kelpied mcp` (`mcp.rs`): newline-delimited JSON-RPC on stdio with tools
  `kelpie_agents|spawn|sessions|message|read|wait|report|close` while sub-sessions are not `off`, `kelpie_browser_*` (`browser.call`;
  `mcp/browser.rs` marks a page's text as data, redacts it and its errors, keeps a snapshot's elements out of `structuredContent`, and turns a
  screenshot into an image item with no `structuredContent`) while browser control is not `off`, and `kelpie_open_page` (`page.open`) while
  either is; each as `browser.policy` says when the agent lists its tools (or starts, for the `instructions`). Each call opens its own daemon connection
  as the calling session, so `ping` and `tools/list` answer while a wait blocks and
  `notifications/cancelled` aborts one call. Outside a Kelpie session the server lists no tools and a call answers "Start this agent
  from Kelpie"; a session of another daemon is refused rather than falling back to the user token.
  `kelpied sub agents|spawn|list|send|read|wait|report|inbox|close|open` (`cli.rs`) runs the same
  `mcp::run_tool`; `inbox` is CLI only. `kelpie_wait` (`wait_outcome`) ends on mail, nothing to wait for (a child already exited when
  it began is shown, not waited for), a watched child exiting or, having worked, stopping, no child working
  after 3 s, or its timeout (default 600 s, **at most 1500 s**: Claude aborts an MCP call silent for 1800 s,
  measured on Claude 2.1.319).
- **Injection** (`agents::build_launch`; only while the sub-session policy or browser control is not `off`,
  `agent_tools_on`; the decision is taken at launch). `KELPIE_CLI` (the `kelpied` path) goes to every local session; a session's `env` cannot replace
  it or `KELPIE_SESSION_*`.
  - Claude terminal: `--mcp-config <data>/claude-mcp.json` first (it is variadic and would swallow the
    prompt), then `--settings <data>/claude-hooks-sub.json` (the usual hooks plus allow rules
    `mcp__kelpie__<tool>` for the sub-session tools and the browser tools that only look, `agents::kelpie_allow_rules`, so
    acting on a page or `eval` asks in Claude; in full bypass `claude-hooks-sub-bypass.json` with `mcp__kelpie`; `off` keeps
    `claude-hooks.json`, so a running session's rules never change). No `env`
    block: Claude passes its environment to a stdio server, so the token is never written to disk. Claude
    stream-json chat: the same config plus `claude-chat-sub.json` (`-bypass` in full bypass), which holds only the allow rules.
  - Codex terminal and `app-server` chat: `-c mcp_servers.kelpie.*` with `command`, `args`, `env_vars` (the
    session id, token and endpoint, `KELPIE_ENDPOINT`, `KELPIE_DATA_DIR`, `XDG_DATA_HOME`, by name),
    `tool_timeout_sec=1900` (the default 60 s would cut `kelpie_wait`) and
    `default_tools_approval_mode="approve"` (Kelpie's policy is then the only prompt); a terminal not in full bypass also gets
    `tools.kelpie_browser_<click|type|press|navigate|eval>.approval_mode="prompt"`, so acting on a page asks in Codex. The chat keeps every
    tool approved: its view has no card for Codex's approval of an MCP tool.
  - ACP chats: the daemon rewrites `session/new|load|resume` lines in `ChatSession::input` and
    `commit_turn`, appending a `kelpie` stdio server to `mcpServers` with the session variables by value
    (an ACP agent's environment is not known to reach its MCP servers; the token never reaches the
    webview). A server of that name already there wins. The adapter does not auto-approve ACP permission
    prompts for these tools, so such an agent may ask once per tool as well as Kelpie's card.
  - Antigravity: it has no flag for a server, so Kelpie keeps an entry `kelpie` in `~/.gemini/config/mcp_config.json` (and
    `kelpie-session` in `hooks.json`; `gate_hooks::update_agy`). The server inherits the session's variables. A server of that name
    that is not Kelpie's stays, one the person disabled stays disabled, and the uninstaller takes both entries out. A session
    is started with `--settings <data>/agy-settings.json`: the person's own `permissions` plus an allow rule for each tool Claude may
    use unasked (`write_agy_settings`); not with a `--settings` of theirs, another home, or settings that are not plain JSON.
  - Any other agent: `KELPIE_CLI` plus the brief in the child's first prompt (`subs::child_brief`).
- **Mode switch.** Terminal ↔ chat creates a session with a new id. `session.create {lineage_from}` (user
  path; `parse_create` refuses it from a session) gives the new one the old one's parent, depth and report,
  re-points the old one's children and any run it created, and moves its mailbox, grant and birth time
  (`hand_over_lineage`). `session.update {handover: true}` before the stop marks the old session
  `switching` for 15 s: its stop sends no exit report, and the parent gets one note naming the new handle.
  The old handle or id is not aliased afterwards (names keep working). A pending approval belongs to the
  process that asked and is cancelled with it.
- **Generated files** in the data dir: `claude-mcp.json`, `claude-hooks-sub.json`, `claude-chat-sub.json`
  (all compare-before-write), `sub-stats.json`, and the `policy.json` keys above.
- **Known limits.** A cancel in the one daemon round trip between taking the mail and the reply loses that
  mail. Whether Codex strips `*TOKEN*` from its shell commands depends on the user's config (not stripped
  on the version tested); the MCP path does not depend on it. `sub.review` (Ctrl/Cmd+Shift+A) is
  registered only while a request is open, so the chord reaches the terminal otherwise.

## Daemon services beyond sessions

- **Agent presets** (`agents.rs` `PRESETS`): binary, launch args, skip-permission flags,
  "continue latest" flags and how a first prompt is passed (argument, flag, or typed). The UI
  reads them with `agent.presets` (with an installed check) and adds the Yolo flags itself.
  Agents without hooks restart with their "continue latest" flags.
- **Typed prompts** (`session.rs` `PendingPrompt`): a prompt for an agent that takes none at
  launch, or a shell startup command, is written once the program has run ≥ 2.5 s and been
  quiet for 1.2 s (30 s at most): a bracketed paste for agents, keystrokes for shells, then
  Enter as a separate write.
- **One-shot runs** (`oneshot.rs`, `agent.run`): `claude -p` / `codex exec -` with the prompt on
  stdin, on its own thread; the reply is sent later on the client's channel, so a slow model
  never blocks that client's ordered request queue.
- **Workspace notes** (`meta.rs`, `meta.*`, `workspace-meta.json`): comment + board status
  per canonical folder path; `meta.updated` is broadcast. `kelpied worktree get|set` defaults to
  the git top level of the current folder.
- **Processes and ports** (`procs.rs`, `ports.rs`, `daemon/process.rs`, API 16): a session's tree is the
  descendants of its process by parent PID (a parent that started after its child is a reused PID, not a parent;
  shared `kelpie_proto::procs::child_map`/`descendants`, also used by the app's memory meter) plus, on Windows,
  the members of its Job Object (`QueryInformationJobObject(JobObjectBasicProcessIdList)`): a program a shell
  starts is not always in the job (the children of a packaged PowerShell are not), so the job alone is not the
  tree. A scan reads the process table once: on Windows one `NtQuerySystemInformation(SystemProcessInformation)`
  call (parents, start times, names, working set and CPU time of every process, ~2 ms; a Toolhelp snapshot or
  sysinfo cost ~6 ms each for the same), with the executable path read from the handle of each process listed;
  on Unix sysinfo without threads (`without_tasks`; Linux would list each thread as a process), through one
  long-lived `System` for every reading (one boot time, so start times agree after a clock step), the executable
  path read fresh for each process listed and again before each stop. Every process is keyed by its identity
  (pid, start time, exe path); one remembered in a tree that still runs as the same process outside it is listed
  as an orphan, one whose identity changed is dropped. The session's own process is the one the session reports
  now, checked against the start time the session recorded when it started it (a PID reused before the session
  learnt its process ended is not the root, and nothing is walked from it). So after a restart under the same
  session id the new process is the root, never a child, and the reported PID is always in the keep set; what
  the previous run left is remembered as orphans. Ports: Windows `GetExtendedTcpTable` (listeners, both
  families), Linux `/proc/net/tcp*` with socket inodes, macOS one `lsof` for all the PIDs of a look. Nothing
  scans by itself: `process.ports` (for an agent's web pages: `lib/agent-web-pages.ts`, which sends `browser_probe` a port once per session to learn whether it answers with a page) is asked by the app for the visible sessions, once when they
  appear, ~0.8 s after their terminal prints (at most every 2 s), and every 3 s only while the last look found
  children; on macOS it runs `lsof` only when some session has children or orphans or is a custom session (whose
  own process is often the server), elsewhere whenever a session has a process. `process.list` while the Processes panel is open (every 2 s). `daemon.info.process_scans`
  counts scans. `process.kill {session, pid, start_time, exe?}` refuses unless the process is in the session's
  tree (or its orphans) with that identity, never the session's own process or the daemon; it stops the process
  and its descendants deepest first. Each victim is re-checked against its identity through the handle that
  stops it (Windows: an open process handle, so the PID cannot be reused in between; Unix: re-read before
  `SIGTERM` and again before `SIGKILL`). Graceful first (Windows: `WM_CLOSE` to its top-level windows, then
  forced after 3 s; a console program has none and is not asked — no console control event is sent — but
  terminated at once, or after the grace when a program with windows in the same stop was asked;
  Unix: `SIGTERM`, forced after 3 s). `process.kill_children` keeps the session's process and, in an agent
  session, the agent's process (the root when named like the agent; under a launcher the child named like the
  agent, or whatever a batch file run by `cmd` starts directly; a launcher with neither is the agent) and the
  agent's direct children (MCP servers, tool shells); their descendants are stopped. Kills answer from their own
  thread.
- **Resources** (`resources.rs`, `resources/{windows,unix,ledger}.rs`, `daemon/resource_rpc.rs`, API 51): sampled always,
  on a thread of its own (`kelpie-resources`), every 2 s while a session works and every 10 s otherwise; `KELPIE_RESOURCE_MONITOR=0`
  turns it off. A sample reads the machine once:
  - Windows: `GetSystemTimes`, `GlobalMemoryStatusEx` (memory and commit), the low-memory notification, and one PDH query for disk idle time, queue and bytes,
    the processor queue, GPU engine use and GPU memory per adapter and per process.
  - Linux: `sysinfo`, `/proc/pressure/*` and `/proc/diskstats`.
  - macOS: `sysinfo` only, so disks and GPUs read as unknown.
  - Every platform: free space of the volumes holding the session folders and the data folder.

  It also reads the process table with a reader of its own (`procs::Sampler`), so `process_scans` is untouched and nothing is remembered about
  orphans. Each local session's tree is summed (working set, private bytes, CPU in cores, I/O per second from per-process byte counters,
  GPU), along with the job's `PeakJobMemoryUsed` on Windows. Ten minutes are kept per session.

  Five gauges, `cpu`, `ram`, `disk`, `space` and `gpu`, are `ok`, `busy` or `saturated`, or null when the machine cannot tell. A gauge rises
  after two samples in a row and falls after 10 s. For each contended resource, the snapshot names its biggest users: sessions, and
  programs outside them grouped by name.

  Samples are at least 1 s apart: a command starting wakes the sampler from an idle pause, and a burst of starts cannot shrink
  the interval. A gauge that misses one or two readings (a counter that did not answer) holds its state. Volumes are read per
  drive root, and network drives and UNC paths are skipped.

  Commands are measured between Claude's `PreToolUse` on `Bash` and the matching `PostToolUse` or `PostToolUseFailure`, by `tool_use_id`.
  A command's demand is what the processes started since it began take of the session's tree: private memory at peak, CPU,
  I/O and GPU. The agent's own process, its MCP servers and an earlier dev server are never charged to it.
  - A command with no end report (denied, blocked by another hook, stopped with Esc) is dropped unlearned at the next
    `UserPromptSubmit` or `Stop`.
  - A `run_in_background` command is not measured.
  - The ledger file is also written when the daemon saves its state on the way out.
  - A ledger file that cannot be read is never written over: learning then stays in memory.
  - Commands seen in at least one sample are learned per (project, fingerprint, parallelism) in `command-ledger.json`, written with
    `save_state` at most every 30 s. Each entry keeps an EWMA with spread, and the last five memory peaks.
  - The fingerprint keeps:
    - the program;
    - its subcommand, skipping flag values such as `git -C path`;
    - a run script (`npm run build`);
    - an interpreter's script file (`python render.py`);
    - `--release`-like flags;
    - cargo packages and pnpm filters.
  - Parallelism is read from `-j`, `--jobs`, `--workers`, `--maxWorkers`, pytest's `-n`, go's `-p` and `CARGO_BUILD_JOBS`.
  - Wrappers are stripped first: `cd … &&`, `VAR=` prefixes, `timeout`, `npx`, `pnpm exec`, `uv run` and `python -m`.
  - At most 500 commands are kept, and 200 per project.

  `resources.get {history?, session?}`, `resources.ledger {project?}` and the `resources.changed` event (after each sample) are the
  user's only. The sub-session caps read the larger of the phone's load level and the monitor's: `L3` while memory is saturated.
- **Priorities** (`resource_policy.rs`, `daemon/priority_rpc.rs`, `resource-policy.json`, API 52): the person's ranking of work.
  - **Projects:** a tier (critical, normal, background; weights 4, 2, 1) and a rank inside it. The top of a tier weighs 1.5 times
    its bottom.
  - **Sessions:** an optional tier of their own.
  - **Boosts:** 30 min, 1 h, 2 h or `turn` (until the ticker sees the session's turn end, two hours at most), weight 8. At most
    two; a third is refused naming both unless `replace` names one.
    - The 1 s ticker ends boosts past their time and boosts of sessions whose process ended, and drops the policies of closed
      sessions.
    - A sub-session capped by its parent still reports `boosted`, so the boost can be seen and ended.
    - `turn` boosts are dropped when the file is loaded.
  - **Reservations** (cores, MiB, GPU MiB) per project or session.
    - All together must stay within memory minus the larger of 3 GiB and 40 %, and within cores minus one; a change that breaks
      that is refused and undone.
    - GPU memory is refused while the monitor reads no GPU capacity.
  - `Daemon::effective_map` computes every session's priority in one pass, capping each child at its parent's.
  - Activity's waiting order, "next waiting session" and the admission queue read it. The command gate, the contention ladder and
    the token router are planned to read it.
  - The file is read with its `.prev` fallback; an unreadable one is never written over.
  - `policy.resources.changed` (with a `seq`, so a client keeps the newest) follows every change and every session that starts or
    closes.
    - The file is written off the ticker, after the policy is released.
    - A `switches` update changes only the switches it names.
  - The phone's `boost` verb (write permission) sets a boost the same way. Its session list carries `boosted` and `boost_until`,
    and is sent again on each change.
  - Activity's waiting list and "next waiting session" order sessions of the same kind by this weight.
- **Admission queue** (`admission.rs`, `daemon/admission_gate.rs`): one queue for the run tasks and sub-sessions Kelpie starts.
  A session a person opens is never held back, but it counts.
  - **Run tasks:** the queue's answers are worked out before the step locks the run list.
    - Every ready task of every run is a candidate each tick (`Runs::ready`).
    - A run a program made must first pass the sub-session limits; a task the limits refuse takes no place.
    - A task on an SSH host is not held for this computer's resources.
    - A task that becomes ready inside a step (its dependency just finished) gets `Gate::Later` and is asked about at the next tick.
  - **Sub-sessions:** `sub.spawn` and `session.create` from a session are checked in the same line as the waiting tasks, before
    the person is asked and again before the agent starts (before its place is claimed).
  - **Order:** by effective priority (`Daemon::effective_priority` of the parent, or the project's), doubled per 15 minutes of waiting
    (never past a boost), then by who waited longest (`Task::waiting_since`).
  - **Admission conditions:** a candidate starts while all of these hold:
    - running agent sessions are under `max_agents`, where 0 means the memory beyond the system's share at 400 MiB per agent,
      from 2 to 32. The system's own figure is used before the first sample or with the monitor off;
      - agents of finished run tasks are not counted;
      - tasks starting without a session yet and spawns under way are counted (the larger of the two);
    - its project is under `max_agents_per_project`;
    - no CPU, memory, disk or disk-space gauge is saturated;
    - available memory covers its agent's start: the mean private memory of that agent's running sessions, or 400 MiB.
      - Available memory is reduced by 12 % of memory (at least 1 GiB) and the live reservations of others.
      - Its project's reservation and its opener's are its own to use.
      - What tasks starting and sessions under a minute old will still take is counted as already taken.
  - **Critical or boosted work** skips the last two conditions and keeps only 256 MiB free.
  - **Each start** takes its share before the next candidate is looked at.
  - **Waiting:** a task that waits shows `Queued: <why> (in line: N)` as its note in the Runs page.
    - The note holds no live figure, so it changes only with its place or reason.
    - The app translates its fixed words (`locales/vi/backend.json`).
    - A refused sub-session is told why, and to wait with `kelpie_wait`.
  - **Background automations:** these are not in the queue. A clock automation of a background-tier project waits while a CPU, memory,
    disk or disk-space gauge is busy or saturated.
    - It looks a minute at a time, on one waiting thread per automation; a firing during the wait is folded into it.
    - It does not run if it was turned off meanwhile, and is recorded as skipped after 30 minutes.
    - Automations of other tiers start as before.
- **Command gate** (`gate.rs`, `daemon/gate_rpc.rs`, `kelpied hook claude-gate`): a heavy shell command waits, or runs with fewer
  jobs, when the computer has no room for it as written.
  - **Hook:** Claude's settings carry a second `PreToolUse` entry (matcher `Bash`, timeout 120 s) that pipes the tool call to
    `kelpied hook claude-gate`.
    - A light command is known in the hook and asks nothing.
    - A heavy one asks `gate.acquire {call, command, permission_mode, timeout_ms}`. `auth` sets `session_id` to the caller's own,
      so a session asks for itself only.
    - It prints nothing (the command runs as written), or `hookSpecificOutput` with `updatedInput` (the changed command, every
      other field kept) and/or `additionalContext` (a note for the model).
    - It never prints a `permissionDecision`. Claude checks the person's rules against the command as changed, and a change keeps
      the command's first words (`cargo build` → `cargo build -j 2`), so a prefix rule such as `Bash(cargo build:*)` still matches.
    - Any failure prints nothing.
  - **Heavy commands:** a profile per tool (cargo, make/ninja, go, package installs and builds, next/vite/webpack/turbo, tsc,
    playwright, vitest/jest, pytest, gradle/mvn/dotnet/xcodebuild, docker, ffmpeg, image tools). Each has a base and a per-job memory
    figure and its parallelism knob. The ledger's measured plan replaces the profile once the command ran in the project.
  - **Decision:**
    - Cores and memory are shared by effective-priority weight with the heavy commands the gate let through and that have not ended.
    - Memory is what is available, minus 12 % for the system, others' live reservations, and the estimates of commands started in
      the last 30 s. Critical work keeps only half the system's share and ignores others' reservations.
    - A command runs as written when its share holds it.
    - Otherwise it runs with the most jobs that fit. The parallelism goes right after the subcommand (cargo `-j N`, before any
      `--`; go `-p N`; playwright `--workers=N`; vitest and jest `--maxWorkers=N`) or at the end (make, ninja `-jN`), or the
      command's own value is changed.
      - This needs the tier's `rewrite` switch and Claude's default, acceptEdits or bypassPermissions mode. Auto mode refuses
        changed calls, and dontAsk denies what no rule covers.
      - It is only done in the very segment that does the work, and never for a command of several lines, behind a wrapper
        (`timeout`, `nice`, `env`), or with an unclosed quote.
      - The ledger learns such a run at the parallelism it really had.
    - Otherwise it waits. A command that cannot be lowered is never held for cores alone, only for memory, the disk or the GPU.
    - Two disk writers on a busy disk, or two GPU jobs, take turns. A command alone always runs.
  - **Waiting:**
    - A held command is looked at every 2 s for at most 90 s (and half the tool's timeout). Then it runs with one job where it
      may be lowered, as written otherwise.
    - A hold ends at once when the hook that asked has gone.
    - The decision and the grant are made under one lock.
    - Past 16 holds on the computer, or 8 grants in one session, a command runs as written.
    - The note says how long it waited and why.
  - **Release:** a command is released at its `PostToolUse`, at a turn boundary, when its session goes, or after the tool's
    timeout and a minute (ten minutes without one), so a call stuck at a permission prompt or denied holds no share.
  - **Off switch:** `KELPIE_COMMAND_GATE=0` turns the gate off.
  - **Codex (`agents::codex_gate_args`):** given its hooks for one run, as Claude is: `-c hooks.PreToolUse=…` and
    `-c hooks.PostToolUse=…`, Codex's session-flags layer, matcher `Bash`. The person's `hooks.json` and `config.toml` are not
    changed, so the positions Codex keys trust by never move.
    - **Trust:** Codex runs the hooks once the person trusts them in its `/hooks` view (keys
      `<session-flags>/config.toml:pre_tool_use:0:0` and `…:post_tool_use:0:0`). The trust holds while the daemon's path does.
    - **Command:** `commandWindows` is the PowerShell form, since Codex runs a hook through PowerShell on Windows.
    - **No `cmd` symbols:** the values hold none of `& | < > ^`, because a Codex that is a batch file is started through `cmd /c`.
    - **Checked with real Codex:** 0.169, `hooks/list`, started through `codex.CMD`.
  - **Gemini, Devin and Antigravity (`gate_hooks.rs`):** read hooks only from their own files.
    - **Where:** Gemini's `settings.json` in `$GEMINI_CLI_HOME/.gemini` or `~/.gemini`, `BeforeTool`/`AfterTool` on
      `run_shell_command`, timeout in ms. Devin's `%APPDATA%\devin\config.json` (Windows) or `~/.config/devin/config.json`,
      `PreToolUse`/`PostToolUse` on `^exec$`. Antigravity's `~/.gemini/config/hooks.json`, `PreToolUse`/`PostToolUse` on
      `^run_command$`, timeout in seconds.
    - **Writing:** Kelpie's group is recognised by its command and updated where it is. It is never moved, a group that is all
      Kelpie's is the only thing taken out, and a `.kelpie-backup` copy is kept. A file that is not plain JSON is left alone
      (logged), and its keys come back sorted. Antigravity's file is a map of named entries instead: Kelpie owns exactly the
      entry `kelpie-gate`, replaced wholesale on each write and taken out whole, and every other entry is the person's.
    - **Who writes:** only the real daemon: not a debug build or a `KELPIE_DATA_DIR` daemon, unless `KELPIE_GATE_HOOK_FILES=1`.
    - **Removal:** the entries go with `KELPIE_COMMAND_GATE=0` and on uninstall (`kelpied gate-hooks off`, from the NSIS hook).
  - **The command line:** every entry runs the installed `kelpied` (`gate_hooks::stable_exe`, the folder a runtime slot's
    `source.txt` names), whose path stays the same across updates. It is run as `kelpied hook <cli>-gate` / `-gate-end` and
    does nothing outside a Kelpie session. On Windows Gemini's entry uses a bare path, or `. "path"` when it has spaces, since Gemini and
    Codex run hooks with PowerShell `-Command`; Devin's path uses forward slashes, bare or single-quoted, because Devin runs
    hooks through Git Bash. Elsewhere the path is single-quoted. A test runs each form in PowerShell, `cmd`, Git Bash and `sh`.
  - **Only held:** these agents' commands are only held, never changed (`gate.acquire {rewrite: false}`) — except
    Antigravity, whose `overwrite` changes the call's arguments without approving them (measured against the live CLI), so it
    is rewritten like Claude: its answer is `{"decision": "allow"}` (required, and never `auto_approve`) with the changed
    command in `overwrite.CommandLine` and a hold's note in `reason`. Codex needs `allow` to
    change one, and that is a decision Kelpie never makes. Codex also reads the note.
  - **Release:** `gate.release {call?}` (the after-tool hook) frees the command's share. Gemini and Devin name no call, so
    theirs frees the session's grants. Antigravity names it (`toolCall.id`), as Claude does.
  - **Antigravity's payload** is camelCase (`toolCall {id, name, args {CommandLine}}`, `conversationId`, `transcriptPath`,
    `modelName`, `hookEventName`); on Windows `cmd` runs the hook (measured: the hook's parent is `cmd.exe`), so its command
    line is a bare path or a double-quoted one. The pre-tool question carries the conversation id, transcript and model with
    it, and the daemon records them for the session — the first report wins, because a subagent's hooks
    (`invoke_subagent`, `/swarm`) fire inside the parent's session with the subagent's own conversation id and must not take
    its resume target or ledger over (measured: the subagent's `conversationId` names a brain folder of its own). The ledger
    then reads `brain/<id>/.system_generated/logs/transcript.jsonl`
    under `~/.gemini/antigravity-cli`: every `PLANNER_RESPONSE` line's tokens, with no price guessed for the subscription-only
    models. Outside a Kelpie session the hooks still answer `{"decision": "allow"}` / `{}` and exit, because Antigravity
    requires a decision even from a hook that has nothing to say.
  - **Chat sessions (`Daemon::hold_chat_approval`):** an answer that approves a heavy shell command waits for the gate on a
    thread of its own, then is written.
    - **Where from:** the window's input (`ChatSession::approved_command`) and a phone's `chat_answer`. The phone is answered
      at once, and the answer is given only if it may still answer (not revoked, read-only or locked).
    - **Not held:** a remote chat, and Gemini's and Devin's chats, whose own hooks gate them.
    - **Gone:** the hold ends when the session goes.
    - **Grant:** it is freed 30 s after the answer, once the command's memory is in the readings, or at once when nothing was
      given.
  - **Turn end:** the end of any agent's turn frees its session's grants.
  - **Out of memory:** a failed command (`PostToolUseFailure`: its `error`, or its response) whose output says it ran out of
    memory is learned with a fifth more memory and as failed. The signatures are what a dying process prints: a JS heap, an
    allocation failure, LLVM, cargo's `signal: 9, SIGKILL: kill`, `0xC0000017`, and "out of memory" unless it is a GPU's.
- **Contention ladder** (`pressure.rs`, `Daemon::pressure_step`, API 53): while the CPU or memory is saturated, the builds and tests
  of lower-ranked agent sessions give way.
  - **Who is demoted:** after each sample, the processes of background-tier agent sessions are demoted on each saturated
    resource. After 30 s of saturation, normal-tier sessions' processes are demoted too. Everything is given back when the
    resource is no longer saturated, when a process leaves its session, and when its session comes on screen. A change of focus
    wakes the sampler.
  - **Never touched:**
    - critical work; boosted, reserved and on-screen sessions; a tier whose `demote` switch is off;
    - shell and command sessions, since what runs in them is the person's;
    - every agent session's own program: the root, the agent and what the agent runs directly, as `procs::keep_set` keeps.
  - **How:**
    - **Windows:** EcoQoS for the CPU, given back to the system's choice (no mask), not kept out of EcoQoS. Memory priority low
      for memory. EcoQoS is not inherited, and on a processor without efficient cores it may slow a process little.
    - **Linux:** `oom_score_adj` 500 for memory, and the value the process had is written back.
    - **macOS:** nothing.
    - **Never:** priority classes are never lowered, and nothing is killed or suspended. Each change checks the process's start
      time first, so a reused pid is left alone.
  - **Event:** `resources.pressure {cpu, ram, disk, space, gpu, demoted}` (`demoted`: processes the ladder wants demoted), sent
    when it changes. It is logged when what is saturated changes.
  - **The window** (`lib/resource-pressure.ts`):
    - adds an Activity card per short resource, at most one per 10 minutes, naming who uses it most;
    - when the person has turned on the background tier's `park` switch (off by default), and memory has stayed short for 30 s,
      puts idle background agents to sleep: alive, idle at least 5 minutes, resumable, not on screen, not boosted and with no
      live sub-session. They resume when opened.
- **Token ledger** (`usage_ledger.rs`, `daemon/usage_rpc.rs`, `usage-ledger.json`, API 54): what each agent conversation spent.
  - **Reading:** a Claude Code or Codex session's transcript is read when its turn ends, from where the last read stopped,
    with the window's own parsers and prices (`kelpie_proto::usage`). Claude's sub-agent files are included.
  - **Finding the file:** Claude's comes from a hook's `transcript_path` (only one under the config home) or
    `projects/<folder>/<id>.jsonl`. Codex's is in its dated `sessions` folders. The config home is the session's own
    `CLAUDE_CONFIG_DIR` / `CODEX_HOME`, else the daemon's, else the default.
  - **What is kept:** only numbers: tokens and estimated cost per hour and model, the last 35 days. A line still being
    written waits for the next read.
  - **Totals:** per session, per project and local day, and per project's 5-hour window. A window starts at the hour of the
    first use after the last window ended, and lasts five hours (ccusage's blocks). Its burn rate is read over at least
    15 minutes.
  - **`usage.get {project?}`** (the user's) answers per project today, the window, the budget and the standing; per
    session its spending and whether its cache has gone cold; per agent kind (`agents`, any project) what it spent today
    and over the last seven days, which the status bar's quota card shows as "measured by Kelpie". A daemon without
    `agents` leaves that line out. `usage.changed` follows a read.
  - **Budgets** (`resource_policy::Budget` on a project: `day_usd`, `day_tokens`, `window_usd`, `window_tokens`):
    - `warn` at 80 %, `over` at 100 %, `pace` when the window's rate would spend its budget before the window ends;
    - over or pace: a background project's run tasks wait in the admission queue (`Capacity::budget`), unless boosted, and
      its clock automations are skipped with the reason;
    - over: the project's `sub.spawn` and `session.create` from a session are refused;
    - a running session is never stopped.
  - **Cache TTL** (`cache_ttl_ms`): Claude 1 h (measured: main conversations), everything else 5 min.
  - **Mail hold:** a `sub.message` from a session that is neither critical nor boosted, and not sent with `now`, may wait
    (`Mailboxes::let_wait`). While its recipient is idle past its cache TTL and everything waiting for it may wait, it is
    not delivered; it goes once the recipient has worked again. Reports to a parent never wait. The answer says `held`.
  - **Scheduled continues** (a limit reset) are not held: they are the person's own, and the cache is cold by then anyway.
- **Holds and held mail, for the person** (API 54):
  - `gate.holds` lists the commands the gate holds now `{session, call, command, why, since}`; `gate.holds` is also the
    event sent when one starts or stops waiting.
  - `gate.run_now {session, call}` lets one run as if its wait were over, with the parallelism that fits.
  - `sub.deliver_now {to}` lets what waits for a session go at its next idle moment; `usage.get` gives each session's
    `held_mail`.
  - All three are the user's only. The window's view is the Priorities page (`components/orchestrator-view.tsx`), fed by
    `resources.changed` and `gate.holds`, with a status-bar meter.
- **Lead/sidekick pairs and tier models** (`resource_policy::{Pair, Role}`, `daemon/sub_rpc.rs`, API 54):
  - **Roster** (`resource_policy::{Roster, Seat, Role}`, API 56): a project's `roster` is an ordered list of seats per
    role (`plan`, `implement`, `review`, `research`), a seat `{agent, model?, effort?, strong?}`. `sub.spawn {role}`
    without an agent takes the first seat that is installed, not usage-limited and healthy (outcomes: its last three
    judged tasks of the role did not all fail, though health never empties the last candidate); the reasons seats were
    skipped are part of the error when none is left. `sub.roster` tells a session its project's effective roster with the
    pick per role, `policy.roster {project}` the app's, and `kelpie_agents` says it with the guide's advice. A seat's
    `effort` becomes the agent's effort args at spawn (`subs::effort_args`: Codex `model_reasoning_effort`, Antigravity
    `--effort`; other agents have none). The effective seats per role fall through, in order: the project's roster, its
    pair (below), the machine-wide `default_roster`, the built-in default filtered by what is installed — an empty list
    falls through for that role alone. `roster_only` refuses agents not on the effective list when a role is named.
    **Limits:** `agent_limits.rs` is the daemon's memory of which agent is usage-limited until when, set by the terminal
    limit hook and the chat's `LimitLine::Stopped` (the reset time it carries, or now + 60 min when unknown), local
    sessions only, never persisted. **Review rule:** when the review list did not come from the project's own roster, the
    first available seat of another vendor than the implement pick is preferred; an explicit list keeps its order.
    Budgets are not a pick filter: the existing enforcement at spawn stands. Setting a roster also fills `pair` from its
    first plan and implement seats, so an older app still shows it; the old pair API is unchanged.
  - **Pair:** a project's `pair {lead: {agent, model?}, sidekick: {agent, model?}}`. Without a roster, `sub.spawn {role}`
    (`implement`: sidekick; `plan`, `review`, `research`: lead) takes the seat's agent when none is named, and its model
    when the agent is the seat's. `sub.pair` keeps answering a session its project's pair, for an older MCP.
  - **Tier models:** `models {tier: {agent: model}}`: the model a sub-session or run task of that tier (its opener's, never
    above) starts with when it names none. Applied only at the start.
  - **Review loop:** a run task with `reviews: <task>` (it must depend on it) that fails for the first time sends its
    findings back. That task runs again with them added to its prompt, then the review again; a second failure stays.
  - **Seat stats:** `sub_stats` records each sub-session's and each run task's outcome (`Outcome`): role, model, project
    (run `project_id` else its folder), tokens and cost (from the ledger), minutes, and for an implement task how often a
    review sent it back (`review_rounds`). Per agent (`by_agent`), per seat (`by_seat`) and per project-and-seat
    (`seat_costs(project)`, None = machine-wide) there is the cost per task done: medians over the done outcomes only —
    `median_usd_per_done` (None when nothing was priced, a subscription agent: tokens are the measure then),
    `median_tokens_per_done`, `median_minutes`, `median_review_rounds`, with `finished`/`judged` counts and `done_share`.
    `cost_hint` (pure, unit-tested) names a cheaper seat for a role when one's cost per done is lower by a fifth or more
    with a done share not more than 0.1 below the pick's, over at least `hint_min_tasks` finished outcomes (a subs policy
    key, default 10, clamped 1..100) — dollars when both seats are priced, tokens otherwise; the project's own figures
    first, the machine-wide ones (and the hint says "on this computer") when the pick lacks them. `policy.roster` and
    `sub.roster` carry `costs` and `hints` per role; `kelpie_agents` prints them. API 59.
- **Automations** (`automations.rs`, `automation.*`, `automations.json`): hourly / daily /
  weekdays / weekly in local time (chrono). The ticker checks every 10 s and starts each due run on its own
  thread (never awaited: ten due runs cost the ticker about 2 ms); a run creates an ordinary session with
  the prompt and is broadcast as `automation.ran`. Runs missed by more than 30 min are skipped.
  Since API 15 an automation can instead carry a `trigger` (`file`, `turn`, `commit`, `pr_checks_failed`,
  `finished`) and an `action` (`agent`, `quick`, `shell`); the runtime is `daemon/automation.rs`:
  - **Events.** `turn` is raised by the ticker when a non-shell session leaves working; `commit` by comparing
    `git rev-parse HEAD --abbrev-ref HEAD` of the folder with the last look (at turn start and end, and every
    10 s for folders of commit automations): only HEAD moving on the same branch counts, so checkpoint refs
    under `refs/kelpie` and checkouts never fire it. `file`, `pr_checks_failed` and `finished` arrive as
    `automation.event` from the app connection only (the file watcher sends the changed files of each 150 ms
    batch of the roots it already watches; no new roots). An automation reacts to events whose folder is its
    folder or inside it.
  - **Guards** (`Automations::on_event`, pure and unit-tested): enabled and not paused, not busy (a session it
    started is working, its command is running, or either stopped less than 5 s ago), at most one run per 60 s
    (`KELPIE_AUTOMATION_GAP_MS` shortens it for end-to-end tests), a per-trigger daily cap (counted per local
    day, saved), and a command only when its hash is approved. Matching 100 triggers takes well under a
    millisecond.
  - **Commands** are spawned without a shell (`std::process::Command` with the program and argument list),
    `stdin` closed, `KELPIE_*` event variables added, a 5-minute limit, the end of the output redacted into
    the run's note. Whole-argument placeholders only (`{file}`, `{files}`, `{commit}`, `{branch}`); a file
    name starting with `-`, `@` or `+` is given as `./name`. The program is resolved the way a user expects
    (`resolve_program`): a path with a separator against the automation's folder, never the daemon's; a bare
    name through `PATH` and, on Windows, `PATHEXT` (`npm` is `npm.cmd`, which `std` starts with safe
    quoting, which needs Rust 1.77.2; the crate pins 1.82). The approval is the SHA-256 of the event, folder, the **resolved file** and
    the arguments **and the contents of the files it runs from the project** (the program when it is inside
    the folder, the script an interpreter runs, every argument naming a file); `automation.approve` stores it
    (an editor's copy is ignored). An agent that edits an approved script makes the automation "changed since
    approved": it does not run and the inbox says so until the user approves again.
    Event data is allowed by an **allowlist** (`check_command`, at save and again at run). The program, resolved
    (`PATH`, `PATHEXT`, the file's real name, versions such as `python3.12` or `pwsh-preview` included), is
    classified. A *remote or elevated runner* (cmd, ssh, plink, wsl, su, sudo, doas, runas, schtasks, at, start,
    conhost, wt, watch, script, forfiles, xargs, env, nohup, time, timeout, nice, npx…), a *package manager*
    (npm, pnpm, yarn: `npm run` expands `%VAR%` in a name through cmd.exe, probed) and a *build tool or task
    runner* (make, cmake, gradle, mvn, msbuild, ninja, bazel, just, rake, task, tox…), or an environment, version, secret or sandbox
    *wrapper* (uv, poetry, pdm, hatch, rye, pipenv, pixi, bundle, mise, asdf, volta, fnm, nvm, pyenv, rbenv, direnv,
    nix, nix-shell, guix, dotenv(x), devbox, flox, earthly, act, doppler, op, aws-vault, infisical, chamber,
    firejail, bwrap, proot, docker, podman, kubectl…) never get event data:
    a `{placeholder}` or `KELPIE_*` anywhere in its arguments refuses the command. A *command interpreter*
    gets it only as `interpreter [safe flags] script args` with a script file that exists inside the project
    (or in a `PATH` folder): `powershell`/`pwsh` need `-File x.ps1` after only -NoProfile, -NonInteractive,
    -NoLogo, -ExecutionPolicy <value>; `bash`/`sh`/`zsh`/`fish`… the script as first non-flag argument after
    only -e, -u, -o <name> (never -c in any form); `python`/`node`/`ruby`/`perl`/`php`/`deno`/… the script as
    first argument, no flags. A batch file called directly gets arguments quoted by `std`, but `%` and `!`
    written into its arguments are refused. Anything else (git, a real executable) gets whole-argument
    placeholders. The program is classified by its given name and by its real file name (canonical path: an 8.3
    short name or a link does not hide it), with trailing dots and spaces ignored as Windows does. Only
    `.com/.exe/.bat/.cmd` ever resolve as programs (never `.js`, `.vbs`, `.wsf`, `.hta`, `.lnk`, `.url`). A program with no rule gets whole-argument placeholders, and `shown()` flags it (`command_unvetted`) so the
    approval dialog warns that agent-chosen names will be its arguments; the safe forms (a script run by its
    interpreter, a batch file called directly) carry no warning. The refusal message points to the safe form. A command is started in a job object (a process group on Unix): after 5 minutes everything it started is
    stopped, so its output pipes close and "running" clears; at a normal end what it launched (an editor it
    opened) is left alone and its output is not waited for beyond 3 s. An "agent" of
    kind `shell` or `custom` types what it is given into a shell, so it counts as a command: app-only save,
    approval, and the prompt carries no event data. Only agents Kelpie knows can be agents.
  - **Quick** actions type the saved prompt, as one bracketed paste with ESC and other control characters
    dropped (`typed_text`), only into a session **this automation started** (never one the user opened), only
    while it is idle and nothing was typed into it in the last 30 s (checked and written under one lock), then
    Enter as a separate write if nothing else was typed. With no session of its own alive it starts one.
  - **Loops.** An automation set off while another one is busy, or fired in the last two minutes, in the same folder is one step further
    down a chain; at 3 it is not run and the inbox says so. Daily caps and the per-automation busy guard
    (sessions `Working` or `Waiting`, running commands, 5 s after) bound the rest.
  - **Storage.** `{"version": 2, "paused": bool, "automations": [...]}`. A bare list (version 1) is copied to
    `automations.json.bak` (never over an earlier one) and rewritten. A file that does not parse is renamed
    `automations.json.corrupt-<time>`; a file with a newer version is left alone; in both cases every write is
    refused, the app is told through `notify.event` (inbox, only once an app connection is there to read it)
    and `automation.state.error`, and nothing replaces the file. A set-aside file stays a problem across
    restarts until the user dismisses it (`automation.resolve dismiss` renames it `.seen`). Every save also
    writes the same bytes to `automations.json.v2`, a name older Kelpies never read: an older Kelpie reads the
    object as damaged, starts empty and replaces the file with its own list. Downgrading is not supported, but
    nothing is lost: at the next start of this version the list found beside an existing `.v2` raises a notice
    and `state.fix = "restore"`; `automation.resolve restore` merges the `.v2` list with what the older one
    added, `keep` sets the `.v2` aside (`.v2.kept-<time>`). Until then nothing is written. The app offers the
    new options only from API 15.
  - **RPCs.** `automation.list|state|save|delete|run|approve|set_paused|resolve|event` are the user's: no
    session token reaches them (none is in the session or claimed method lists). `save` of a command,
    `approve`, `resolve` and `event` also need the connection to say it is the app (`auth` with
    `client: "app"`, which the window's connection sends and `kelpied` does not). That is a convention, not a
    boundary: whoever holds the user token can send it, and the user token already allows everything these do
    (it can create sessions). The boundary against agents is the session token, which these methods refuse.
    `event` takes only `file`, `pr_checks_failed` and `finished`.
    `automation.list` adds `command_hash` to commands.
- **Keep awake** (`awake.rs`, `daemon.set_awake`): Windows `SetThreadExecutionState` from one
  dedicated thread, macOS a `caffeinate -i -w <pid>` child, Linux a `systemd-inhibit --what=idle:sleep` child that dies
  with the daemon (`PR_SET_PDEATHSIG`; logged once and skipped without systemd or when logind refuses it,
  even later); a suspend picked from the menu waits while it is held, the lid follows the system setting; mode *agents* holds it while any
  non-shell session is working.
- **Terminal palette**: `daemon.set_theme` takes an optional palette (16 ANSI + fg/bg/cursor)
  so colour-query answers match the chosen terminal theme.
- **CLI** (`cli.rs`): `kelpied terminal list|read|send|wait`, `kelpied worktree get|set` and
  `kelpied review add|list` over the same RPCs.

## File transfer (daemon)

The Files tab and transfers run in the daemon (`crates/kelpied/src/files/`), so a transfer outlives the window.
- **Engine**: `russh-sftp` 3.0.1 speaks SFTP v3 over the stdio of the user's own OpenSSH:
  `ssh -F <data>/ssh/config -T -o RequestTTY=no -o ForwardAgent=no -o ForwardX11=no -o ClearAllForwardings=yes -o Tunnel=no -o RemoteCommand=none -o PermitLocalCommand=no -o ControlMaster=no -o ControlPath=none -o NumberOfPasswordPrompts=1 -o ConnectTimeout=15 -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o LogLevel=ERROR -s <dest> sftp`.
  - Every file-transfer ssh pins these (`files/pool.rs` `PINNED`, also used for the ssh to a first host), whatever the user's config says:
    - no terminal: `RequestTTY force` would put line discipline and `~` escapes on the binary stream;
    - no forwarding: the host's agent, X11 and port forwards stay with its terminals, and a port forward bound twice would fail;
    - no configured remote or local command: a remote command would replace the subsystem;
    - a connection of its own (`ControlMaster=no`, `ControlPath=none`). A file session that became a ControlMaster would decide the forwarding of the terminals multiplexed over it and outlive the session in the background. One that rode a terminal's master would lose its own timeouts. Kelpie's terminals set no ControlMaster of their own: they are separate ssh invocations, so one the user configures still works for them.
  - ssh runs with the daemon as its askpass (`kelpie_proto::ssh::askpass_env`, the saved host found by alias), so the user's config, ProxyJump, agent and saved passwords apply exactly as in a terminal.
  - 64 requests are kept in flight.
  - The choice was measured: `plans/reports/spike-261106-sftp-engine.md`.
- **Shared launch helpers**: `kelpie_proto::ssh`, used by the app and the daemon alike:
  - `program` (on Windows, `System32\OpenSSH` first);
  - `config_path`;
  - `askpass_env`;
  - `host_id_for_alias`;
  - `valid_dest` (aliases, `user@host` and bracketed IPv6 only; nothing that starts with `-`, no spaces, quotes or control characters). `TaskHost::validate` uses the same rule.
- **Ends**: every end is a `RemoteFs`:
  - `SftpFs` for a host;
  - `LocalFs` for this computer (Windows' `""` is the list of drives; junctions count as links);
  - `MemFs` in tests.

  Host paths must be absolute and free of control characters. Names that are not UTF-8 arrive lossily from the crate (U+FFFD), so they are flagged `readable_name: false` and never selected or copied. The crate's listing has no long name and SFTP v3 attributes carry no names, so owner and group show as uid / gid numbers.
- **Sessions** (`files/pool.rs`):
  - One browse session per destination, opened on first use and closed after 5 minutes unused.
  - A session whose ssh ended is replaced on the next call, never in the middle of one.
  - Transfer jobs open their own sessions.
  - ssh's stderr (16 KiB) gives the error text, in `remote::exec`'s wording (`ssh <dest>: …`), so the app's host-key check still recognises an unknown key.
  - The children are `kill_on_drop`. The spike showed ssh, and a ProxyJump's inner ssh, exit by themselves when the daemon dies and their pipes close.
- **Methods** (API 31), answered from their own task:
  - `sftp.list {dest, path, hidden}`, `sftp.stat` (`lstat` and the followed `stat`), `sftp.stat_many {paths}` (followed `stat` of up to 512 paths, null for one that cannot be read, an error when the connection is lost; API 45, polled by a remote project's live updates), `sftp.realpath` (`~` is the login folder);
  - `sftp.mkdir`, `sftp.create` (a new empty file, exclusive: refuses a name that is taken; API 44), `sftp.rename` (refuses an existing target), `sftp.chmod {paths, mode}` (not recursive);
  - `local.list {path, hidden}`, `local.home`.

  They are open to the user's and the app's connections only. Programs in sessions cannot call them, so an agent cannot use saved passwords through the daemon.
- **Transfer queue** (`files/queue.rs`, API 32):
  - **Jobs**: `copy`, `delete` and `chmod`, between this computer and a host, or host and host (through this computer).
  - **Scheduling**: at most 3 run at once; the rest wait in order. A job copies 4 files at once, and a file of 8 MiB or more alone.
  - **Walk** (`files/walk.rs`): streamed, so copying starts before a large folder is listed. Only the queue of folders still to list is held in memory.
    - Links to files are followed. Links to folders are skipped and counted, so a loop cannot happen.
    - Delete and chmod jobs report links as themselves and never follow them. A chmod skips links, because setting a link's mode would change its target.
    - Some servers (the e2e fixture among them) report a link's target in listings and even in `lstat`. On a host a folder is walked only when `lstat` says folder **and** its `realpath` is where its name sits; anything else counts as a link. These checks run 8 at a time. This computer's `lstat` never follows a link, so no real path is asked for there. A host that cannot give a real path: a copy trusts `lstat`, a delete or chmod does not go into that folder.
    - A folder's names are walked in name order, so every attempt meets two sources for one target in the same order.
    - A delete or chmod checks each folder right before it is listed and acted on. SFTP has no `openat`-style calls, so a co-user who can write the parent folder could still swap a checked folder for a link in between. Kelpie cannot close that window.
    - A lost connection during the walk ends the attempt as a lost connection (retried), never as a job that is done with folders left out. Only missing or forbidden entries are counted and skipped.
    - Picked items with `.` or `..` parts, the root and whole drives are refused: this computer's, and a Windows host's (`/C:`).
- **One file** (`files/copy.rs`):
  - Data goes to `.<name>.<job tag>.kelpie-part` beside the target, through a bounded 8 MiB pipeline, with progress counted on bytes written. A target is claimed queue-wide while it is written, so two files (of one job or two) never write one target or one partial. When two files of one job have one target (one name in two picked folders, names that differ only in case on a target that ignores case, names that map to one Windows name), the later one in walk order gets "keep both" naming. Every name a job chooses this way (and a saved copy's) is kept in the journal (`names`), so a retry or a resume after a restart writes the same file, never a third copy, and never one over the other.
  - A fresh partial is created exclusively, mode 0600. Only when that fails is whatever has its name (a stale partial, a link) removed and the create tried again. A resume opens the partial for writing only; a partial gone meanwhile is never created again zero-filled.
  - Room: free space is measured on the target at the start of each attempt, and each file needs room only for what is left of it, once its resume offset is known. Files already complete, skipped or resumed need none. A file that does not fit ends the job as failed, and its partial stays for a retry.
  - A stop (pause, cancel, or another file losing the connection) ends a file's reads and writes at once. A chunk on its way is never dropped. The partial is kept, except on cancel, and the source counts as changed only when its end was read.
  - A resume continues from the partial's size when the job owns that partial (it is in the journal), the source has the same size and time as when it started, and the last 64 KiB match.
  - After the copy the source is checked again: a source rewritten meanwhile (same size or not) is never put in place.
  - Before the rename into place, the target is checked again: it must still be absent, or still have the size and time the person approved. Otherwise the person is asked again, never the policy; after 3 changes the file fails with "keeps changing".
  - A host without a one-step replace has the old file moved aside first (`.<name>.<job tag>.kelpie-old`, numbered when a stale one is in the way), and put back if the new one cannot take its place. The name used is written to the journal (`asides`) before the move. A stop between the two renames is repaired from that record on the job's next attempt, and when the job's partials are cleaned up: the old file is put back when the target is gone, and removed only when the target is the new one. Nothing is looked up when no move-aside was recorded. SFTP v3 has no compare-and-swap, so the check and the rename are milliseconds apart, not atomic.
  - Cancel removes the partial; pause keeps it.
  - Final mode: the partial is owner-only, so the file always gets its mode once in place. With "keep times and permissions" it gets the source's mode. Without it, or when the source has none (this computer on Windows), a replaced file keeps its old mode, and a new file gets what the host gives new files: `0666` less its umask, read back from the first file a session creates (0644 when it does not say). Only rwx is set, never setuid, setgid or sticky. Times are kept with "keep times and permissions".
  - Names Windows cannot hold are mapped (`files/names.rs`) and reported as `renamed`. Windows OpenSSH hosts (their paths start with a drive, `/C:/…`) and this computer on Windows and macOS count as ignoring case. A macOS host is not recognised as ignoring case: of two names there that differ only in case, one fails rather than both arriving.
  - A cleanup removes or puts back only the job's own hidden files (names with its tag), whatever its journal names.
- **Conflicts**:
  - The policies are `ask`, `replace`, `skip`, `keep_both`, `newer` and `skip_identical`.
  - With `ask`, the file waits on a question (`xfer.answer {id, choice, all}`) while the job's other files go on. `all` sets the policy for the rest of that job only.
  - Folders merge. A file and a folder of the same name are never replaced: only skip or keep both.
  - `expect {size, mtime}` on a one-file upload (an edited file) asks "changed on the server" when the target differs. The answers are `overwrite`, `save_copy` (`name (edited).ext`) or `discard`.
- **Failures and restarts**:
  - A lost connection is retried after 2, 5, 15, 30 and 60 s, for up to 5 minutes from the drop (state `reconnecting`, with `attempt` and `next_s`). An attempt that left the target holding more than any before it starts the count again: resumed, complete, and written and closed bytes count, never writes still on their way (a host confirms a write only some 64 writes later).
  - An SFTP status is a host's answer, also inside a file's reads and writes, where russh-sftp passes on only its text: while ssh runs, that text (a full disk, a quota, a read error) fails that file. Anything else from the session counts as a lost connection. A pause or cancel stops at once, also while a session opens or a read stalls.
  - A job task that ends without a result (a panic) fails its job; a file task that does fails the attempt.
  - A retry walks again: files already in place with the source's size and time count as done, and partials resume.
  - After a daemon restart, unfinished jobs load as `interrupted`. The person resumes them; a restart is often an update, and the source may have changed.
- **Journal** (`<data>/transfers.json`):
  - Written atomically off the async workers, in order (a snapshot carries a generation), on every state change and at most once a second for progress. Only the jobs are kept, with no per-file lists beyond 200 failures and 50 renames (both reset per attempt).
  - Unknown fields are kept.
  - A file that cannot be understood is copied aside (`transfers.json.damaged-<time>`). One that cannot be read at all turns saving off and is never written over; `xfer.list` reports it as `notice`.
  - Finished jobs are kept for 7 days or 200 entries. Their partials are removed when they go: on this computer at start, on a host once the queue runs, one host after another.
- **Methods and events**:
  - `xfer.start` → `{id}`, `xfer.list`, `xfer.control {id, action: pause|resume|cancel|retry|clear}`, `xfer.answer`, `xfer.clear_finished`.
  - `xfer.updated {job}` is sent on every change and at most 4 times a second for progress, with speed as an average over about 3 s. `xfer.removed {id}` is sent when a job is cleared.
  - Programs in sessions neither call these methods nor see the events.
- **Host to host** (`files/route.rs`, API 33): `xfer.start {route: auto|relay}`; jobs report `route_used` and `route_reason`.
  - **Never direct** when this computer reaches B through a jump host, a proxy command or a local address (loopback, link-local; `ssh -G`): A could reach another machine by that address. The reason says so.
  - **Probe** (Auto only, cached per (A, B) for 10 minutes): the ssh to A always has `-T` and the pinned options above (no terminal, no forwarding, no remote or local command, no ControlMaster). The ssh and sftp that run on A pin `RequestTTY=no`, `ControlMaster=no` and `ControlPath=none` too.
    - A fixed one-line script (csh login shells refuse newlines in quotes) runs there with quoted positional values: `sftp`, `ssh` and `ssh-keygen` must exist, and `ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes -p <port> -l <user> <hostname> true` must work.
    - **Same machine**: the script lists the keys A's known hosts hold for B (`ssh-keygen -F`). Every one must be a key this computer trusts for B (its known-hosts files, under B's host-key alias when set), so A can only have logged in to this computer's B, before any data leaves.
    - B's hostname, port and user are what this computer's ssh uses for B (`ssh -G`), so A logs in as the same user Kelpie does.
    - Exit codes and ssh's words become the one-line reason for relaying. A failure of the ssh to A itself is not cached.
  - **Direct copy**: one `sh -c 'echo "kelpie-pid $$"; exec sftp -q -b - …' kelpie <port> <user> <host>` on A per job (started again every 50 files; the pid is found past any login banner), fed per file `-put` (a fresh partial) or `-reput` (to continue one) and a `!echo` marker. A partial already complete (an empty file included) needs no sftp. The partial goes through the same resume checks as any copy (the job's own, a regular file, the tail). A copier an attempt left on A is stopped by its pid before the next starts, and only while its program (argv[0]'s base name) is exactly `sftp`. A reads that from `/proc/<pid>/cmdline` where there is a `/proc` (Linux, BusyBox included, Git for Windows / MSYS), else from `ps -o comm= -p` (macOS, the BSDs). A host where neither works says so (exit 3). Then the copier is not confirmed stopped: its pid is kept to try again, and a cancelled or paused job says *could not be confirmed stopped*. A cancelled copy's partial on B is removed once B lets go of it (a Windows server cannot remove an open file). Otherwise the job's cleanup removes it, and the journal keeps the partial until it is gone.
    - The partial is first made owner-only through Kelpie's own session to B, and progress is its size read through that session once a second.
    - Cancel kills the echoed PID on A. The re-check, rename and times use Kelpie's B session, as in every copy.
    - Names that would need more than plain double quotes in a batch line (`"`, `\`, glob characters, controls) go through this computer.
  - **Relay**: phase 3's copy, with `SftpFs(A)` as the source and `SftpFs(B)` as the sink, nothing staged on disk.
  - **Never**: Kelpie never sets agent forwarding, never writes to B as another user, and never accepts a host key on A.
- **Hand-overs wait**: `daemon.info` reports `transfers`: jobs copying or about to. A job whose every file under way waits for an answer is `waiting` and does not count: on the next daemon it loads as interrupted, to answer and resume. `daemon.shutdown` with `if_idle` or `if_no_transfers` answers `{waiting_for_transfers: n}` instead of stopping while any count.
  - The app holds the switch to a newer daemon, and an update that has to stop the daemon, with a *Waiting for N file transfers* item in the status bar (click: switch now). After an update is postponed, its status-bar offer says it waits for file transfers. *Switch anyway* / *Install anyway* stops them, and they load as interrupted, with Resume.
  - The wait belongs to the daemon connection it started on (`lib/hand-over.ts`): a new connection ends it, so it never stops the next daemon. A refusal because a transfer started meanwhile waits again.
- **Recursive chmod**: *x for folders only* gives folders x wherever they have r. Files keep their own x bits, only for the classes the new mode lets read them (never 0711).
- **Logs**: job id, kind, destinations, counts and error kinds. Never file contents or names.

## Features beyond sessions

| Area | Where | How |
|---|---|---|
| Layouts | `app/src/lib/layout.ts` | A tab is a tree of n-ary splits (`children`, `sizes`) with pane leaves; grids are built from `{mode: rows\|cols, counts}`; saved layouts are templates (tree shape + session kind per leaf). Version-2 binary trees migrate on load. |
| Accounts | `app/src-tauri/src/accounts.rs`, `lib/accounts.ts` | One config home per account under `<data>/accounts/<agent>/<id>`, passed as `CLAUDE_CONFIG_DIR` / `CODEX_HOME` to every launch (terminal, chat, automations, runs, one-shot AI actions); history and usage read each home. A stopped terminal session can move to another account (`account_transcript` copies the conversation, `session.set_env_restart` restarts it there; see "Notifications and limit actions"). |
| Orchestration | `crates/kelpied/src/runs.rs` | A run is a task DAG (cycle-checked) persisted in `runs.json`. `Runs::step` starts ready tasks (deps done, approval given) as ordinary sessions, optionally in a new worktree; tasks end on `kelpied run report`, session exit, or idle after working (default 300 s). A run may carry `materialize` (ignored files its worktrees get) and a task records its `base` branch and what it `brought`; see "Cross-review and best-of-N". Every start of a task is an attempt with a fresh `dispatch_id` (`d-` + 10 hex, `attempts` counting) set before the session is created, in the session's `KELPIE_DISPATCH_ID`; the id it replaces moves to `past_dispatches` (at most 10). `run.report`/`sub.report` and the CLI/MCP report commands carry it (themselves, from the environment) since API 57: a report naming an earlier attempt changes nothing — it is noted in `late_reports` (at most 5) and answered `{"ignored": true}` — a second done/failed of the same attempt errors "this attempt already reported <status>", and one without a dispatch id behaves as before. `run report progress|needs_user` update the task's `progress`/`needs_user` without ending it; a sub-session's report of another dispatch reaches its parent prefixed "(earlier attempt d-…)" with neither row nor outcome moved, and one outcome per session stands (`sub_stats` dedups by session id). The briefs carry the worker contract: report done/failed exactly once with evidence, progress at most every `sub_heartbeat` minutes (the subs policy key, default 10, 0 = the sentence is left out), `needs_user` instead of waiting at a prompt. Progress mail is always the kind that may wait: it never wakes a parent idle past its prompt cache. The board's tasks start with the launch catalogue's arguments and environment for their kind, and its runs end a task only on a report or the session's exit (`idle_done_secs` 0, `report_required` — an exit without a report fails); a board task whose session waits at a prompt for a minute gets `needs_user` with the screen's last line. An Antigravity worktree task whose launch already skips permissions gets a session-only `--settings` trusting exactly its worktree, merged into one the launch carries — never written to the person's settings. |
| Task board | `crates/kelpied/src/board.rs`, `crates/kelpied/src/daemon/board_rpc.rs` | Cross-project work filing persisted in `tasks.json` (same store rules: atomic writes, a failed read disables the board and is never overwritten). A `BoardTask` is `k-<n>` (n monotonic in the file), with project id/name/cwd captured at filing, title (≤120), spec (≤ `subs::MAX_TASK`), template (`plan_implement_review` the default, or `single`), priority, deps (must exist, never a cycle), approval state, status `inbox|ready|dispatched|needs_you|done|failed|cancelled`, its dispatches (cap 20) and result. Caps: 500 rows, finished ones beyond the newest 200 dropped oldest first. Filing rule (owner decision): the person's tasks (app, CLI, phone) start ready unless held; an agent session's start in the inbox with `approve` forced and `created_by: session:<id>` — agents file at most 10 tasks an hour per session, and `task.approve|update|retry|cancel` are never agent-callable (auth.rs). The dispatcher runs in the run tick: ready tasks ordered by project tier/rank then priority then age, gated by deps all `done`, one dispatched per project, `board_parallel` dispatches machine-wide (a subs policy key, default 3, clamped 1..10, `daemon.set_policy`), and the project's budget standing not `over` (note "budget reached"); a dep failed or cancelled strands its dependents as `needs_you`. Dispatch builds a run through the same path as `run.create` (no creator): template `plan_implement_review` is plan (no file changes) → implement (`deps: [plan]`, `worktree: true`) → review (`deps: [implement]`, `reviews: implement`), each kind the roster pick for its role with the seat's model/effort in `args` (the review pick prefers a different agent than the implement pick unless the project set the review list); `single` is one implement task. No seat for a role → `needs_you` with the skip reasons. The run's ending maps back: Done → `done` with the review's (else implement's) summary and the implement task's branch; Failed → `failed`; Cancelled → `cancelled`; a running run with a task's `needs_user` → `needs_you`. Never merged, never finished: that is the person's. RPC `task.list` (owner and sessions), `task.add` (project = catalogue id, or an absolute folder for owner/CLI, or the catalogue name for agents), `task.approve|update|retry|cancel` (owner); every change broadcasts `task.changed`. Phone verbs `tasks` (read), `task_add`/`task_approve` (write permission, cid-deduped like a session start; phone-filed tasks are the person's) — the phone's list never carries the folder or the spec. CLI `kelpied task add|list|approve|retry|cancel` (and `task pick <id> <run>`); MCP `kelpie_task` (add/list only). API 58.
  **Race** (API 59): `race: true` is valid with the `single` template only (a validation error otherwise); the dispatch is two
  runs of one implement task each (`race_runs` holds the second; `run_id` the first), the first two seats the implement roster
  can fill preferring two different agents — one seat only falls back to one run with the note "only one seat was available".
  Each run holds a cap slot of its own. Followed together: while either runs the single-run question rules hold; both done →
  `needs_you` with "pick the result: <branch> (<agent>) or …" and both summaries in the result; one done and the other failed →
  `done` with the survivor; both failed → `failed`. `task.pick {id, run_id}` (owner only) makes the winner's summary and branch
  the result, ends the task `done` and cancels the loser when it still runs; worktrees and branches are never deleted either way. |
| Integrations | `app/src-tauri/src/integrations.rs` | Linear GraphQL, Jira REST (Cloud v3 `search/jql`, Server v2), GitLab REST v4. Tokens live in the OS keyring (`keyring`, service `Kelpie (<endpoint>)`) and never reach the webview. |
| Browser panes | `app/src-tauri/src/browser.rs`, `browser_picker.js` | Tauri child webviews positioned over the pane (hidden while an overlay covers them). Design mode injects a picker; picks travel through a cancelled navigation to a sentinel URL, are redacted and size-capped, and the element screenshot uses the WebView2 DevTools protocol on Windows and the view's native snapshot on macOS and Linux (`browser/native_shot.rs`) (end-to-end tests also send trusted page input through the DevTools protocol, `browser_test_input`, dev / e2e builds only). A sized `window.open` opens as a window of its own on the pane's WebView2 environment; a phone may take a pane over (see Browser pane takeover). A pane opened for an agent while browser control is not `off` (`browser_open {agent: true}`: a pane with `openedBy`, created while the window's policy, or the agent call that creates it, says control is on) is made private when its webview is created (`incognito`: InPrivate on Windows, a non-persistent data store on macOS, an ephemeral context on Linux), and so are its sized popups. None of the person's sign-ins are there. On Windows all private panes share one InPrivate session (across projects and sessions), forgotten once the last of them closes; on macOS and Linux each pane has its own store (its sized popups share it), forgotten when it closes. A webview keeps what it was made with; Rust records what the platform made (on Windows read back from the WebView2 profile, `IsInPrivateModeEnabled`; unreadable counts as not private) in `Browsers` (`browser_private {labels}`), and the agents' site rule (private: any http(s) site; not private: loopback and `browser_sites`) and `kelpie_browser_tabs` (`private profile`, `isolated`) take it from there. With control `off` (the default) agent-opened preview tabs are ordinary pages, as before. |
| Remote (SSH) | `app/src-tauri/src/remote.rs`, `agents.rs` `build_remote_launch` | The system OpenSSH client (on Windows `System32\OpenSSH`, never a Git Bash one from PATH): sessions run `ssh -t host` with a login shell, inside `tmux new-session -A` when available; files, search and git run as remote commands with quoted arguments. Commands never prompt: secrets come from askpass, anything else fails. |
| SSH hosts | `app/src-tauri/src/ssh_hosts.rs`, `crates/kelpied/src/askpass.rs`, `app/src/components/hosts-page.tsx` | Saved hosts and forward rules in `<data>/ssh/hosts.json`, rendered into `<data>/ssh/config` (one `Host` per saved host, then `Match all` + `Include` of the user's config) that every Kelpie `ssh` / `scp` reads with `-F`. Passwords and key passphrases live in the OS keyring (service `Kelpie (<endpoint>)`); ssh gets them through `SSH_ASKPASS=kelpied` + `SSH_ASKPASS_REQUIRE=force` + `KELPIE_ASKPASS=<host id>` — `kelpied` answers password / passphrase prompts and declines host-key questions, which the page settles with `ssh-keyscan` fingerprints first. Connecting to a host opens a remote project on it. Port forwards are `ssh -N` children of the app (stopped with it; auto-start rules restart on launch); transfers go through the daemon's queue over SFTP (see File transfer). Keys, agent and known hosts go through `ssh-keygen` / `ssh-add` and the known_hosts file. `KELPIE_SSH_DIR` replaces `~/.ssh` for the tests. |
| Phone server | `crates/kelpied/src/mobile.rs`, `crates/kelpied/mobile/` | axum on a chosen address (default port 4817), optional rustls (ring). Pairing: a one-time secret shown as a QR (2 min), then the phone's six digits typed into the verified app (see "Phone link"); devices are Noise public keys in a MAC'd store; Origin checks, CSP, failed attempts limited per source address; revoking closes the device's sockets. Protocol v2 (verbs, state sync, answers, chat): `mobile/verbs.rs`, `mobile/sync.rs`, `mobile/lanes.rs`, machine load in `load.rs`, and "Phone protocol (v2)". |
| Plugins | `app/src-tauri/src/plugins.rs`, `lib/plugins.ts` | Declarative manifests (see [plugins.md](plugins.md)); approval bound to the manifest SHA-256; agents are sent to the daemon (`agent.set_custom`, kept in `custom-agents.json`). |
| Agent setup | `app/src-tauri/src/agent_config.rs` (+ `agent_config/`), `lib/agent-setup.ts`, `components/agent-setup.tsx` | MCP servers, instruction files and skills of the agents, from their own files: Claude `~/.claude.json` / `.mcp.json`, Codex `config.toml`, Gemini `settings.json`, OpenCode `opencode.json(c)`, Cursor `.cursor/mcp.json`. One neutral `McpServer` with a codec per agent; reads happen only when the page opens. **One writer per file**: JSON and JSONC through a syntax tree (`jsonc-parser`: comments, order, indentation and unknown keys survive), TOML through `toml_edit` — the same writer `accounts.rs` uses to keep a Codex login in a file, so an MCP server copied into `config.toml` survives an account re-seed. **Trust**: a server found in a repository is `project` scope (untrusted); copying it to a user-level file needs an explicit confirmation, enforced by the app on apply, of everything it would run (argv per element, working folder, every env / header entry as the repository wrote it; relative paths are made absolute inside the project); none of its environment is carried unless opted in, and no reference to the user's variables is invented for it. A user's own environment and header values never reach the webview (names only), never a project file (they become `${VAR}`-style references in the destination's syntax, rewritten inside values too; Codex uses `env_vars`, `env_http_headers`, `bearer_token_env_var`), and are masked in every diff by position in the parsed tree. Project-scope paths (and `AGENTS.md` / `CLAUDE.md` / `GEMINI.md`, `.gemini/settings.json`, `.claude/settings.local.json`) are refused when a link or junction leads out of the project. **Writes** (one apply at a time): preview (a token over the files as read and as they would become, refused when stale) → per file, with Claude's own lock (`~/.claude.json.lock`, `mkdir`, stale after 10 s) held for `~/.claude.json`: compare with the previewed text → backup (`<data>/agent-config-backups`, private, newest 20 per file) → unique private temp file in the same folder (owner-only on unix, fsync) renamed over the target, retried and then refused, never rewritten in place → read back and parse. A write that is Kelpie's own and broken is put back (with the earlier files of the edit), but only while the file still holds what Kelpie wrote; a file another program saved since is left as it is and reported. The ACP registry (`agent_registry_fetch`) is one https GET per click (size- and time-capped); an entry becomes a custom agent (`npx` / `uvx`, an exact version; tags, ranges and URL or git specs are replaced by the registry's version or refused) that is stored in the settings and sent to the daemon with the plugin agents (`agent.set_custom`, the user's capability); it has no terminal interface, so the app starts it as a chat only. For tests only (`KELPIE_E2E`): `KELPIE_AGENT_CONFIG_HOME` replaces the user's home for every lookup (without it an end-to-end run cannot write), `KELPIE_ACP_REGISTRY_URL` moves the registry (plain http to 127.0.0.1 / localhost only), and a marker file `agent-setup-corrupt-next` corrupts the next write. |
| Voice | `crates/kelpie-stt`, `app/src-tauri/src/voice.rs`, `lib/voice.ts` | A separate helper process: sherpa-onnx (static, offline) with a Vietnamese zipformer or Whisper; `cpal` microphone capture mixed to mono; JSON lines over stdin/stdout; models downloaded on request and verified by pinned SHA-256. Kept out of the app and daemon so the native engine can never take them down. |
| Settings export / import | `app/src-tauri/src/config_transfer.rs`, `lib/config-transfer.ts`, `lib/settings-transfer.json`, `components/settings/config-transfer.tsx` | A file `{kind: "kelpie-config", version: 1, exportedAt, appVersion, sections}` (sections `settings`, `quickCommands`, `layouts`, `automations`, `sshHosts`, `plugins`, `agents`). The window passes its own sections and the daemon's `automation.list` (only at the API level with event automations); the app core adds hosts (`hosts.json`, read strictly) and the plugin list and owns the file: 2 MB cap (checked on the path's metadata before it is opened), an allowlist per section (unknown fields and sections dropped). Settings keys come from `settings-transfer.json` (`exported` / `excluded`, read by both sides; a unit test makes every default setting be classified); the window also checks each imported value against the settings page's enums and ranges. Credential filter (a heuristic, the same both ways): every string through `kelpie_proto::redact` plus `NAME=value` / `--flag value` / `--flag=value` with a secret-sounding name (a name part PASS, PWD, KEY, AUTH, COOKIE, PAT, or one ending in PASSWORD, SECRET, TOKEN, CREDENTIAL, PASSPHRASE, SSHPASS, DBPASS, PRIVATEKEY, SECRETKEY, ACCESSKEY, APIKEY, AUTHORIZATION, WEBHOOK, less a list of known non-secrets such as BYPASS; parts split at punctuation, camelCase and acronym ends; `…env_key` names a variable and is left alone), secret headers, Bearer tokens, `-u user:pass`, and `-pPASS` for mysql / mariadb / sshpass, `mysql -p…`, `curl -u user:…`; argument lists mask the element after such a flag; environment as `[{name, value?}]` with values only on request and never for such a name; automations without approvals, run history or `enabled`; hosts without credentials, with ids passwords can be saved under; one path classifier (`path_kind`: local, network — `\\server`, `//server`, `\\?\UNC\`, `\??\UNC\`, any mix of separators — or device — `\\.\`, `\\?\`, `\??\`) refuses network and device paths for a key file, an automation folder, program or any argument (the daemon reads those on save) and the terminal program and arguments, naming what was left out on export and import; device paths are never opened as the file itself. Import: plan against the current configuration (preview counts by id, then name; each section read on its own, an unreadable one shown as unavailable), with every value that decides what runs shown old → new (`shellArgs`, `agentPermissions`, `agentsScripting`, profile args / permission / env, quick-command text, automation action / kind / command / args / prompt / cwd / trigger or schedule / deliver / env, host target (new hosts) / `identityFile` / `startup`, layouts with remote panes) behind a separate confirmation; a masked value (`[redacted]`) is never written: it takes this computer's value, and the preview says so (arguments by position only: the same occurrence of the same flag for an exact marker, of `name=`, of the same header after the same flag occurrence, or the same index in a list of the same shape), else it is left empty and listed, or the item is left out when it cannot work without it (a shell command that would run differently included); an argument list with an element it could not restore is never imported in part: an agent profile, an agent automation or the terminal keeps this computer's list whole (`argsNotImported`, named in the preview with the reason), and a new automation is left out. The Rust cleaner never shortens a list either: one over 256 elements or with an element that is not text, over 64 KB or has a NUL is left out whole on export and import (the item carries `argsLeftOut` with the reason, the terminal's is named in `argsLeftOut` of the read and export results); plan again before applying (refused if any of that moved), back up to `<data>/backups/config-<ms>` (newest 5), forget the saved password of every replaced host whose user, host name, port or jump changed (first, so no failure or crash leaves a password bound to a new address; never undone, and a failure says so; a forget that fails stops the import before anything is saved), then hosts (compare-before-write) → app settings (re-planned from the current settings, saved at once) → automations (`automation.save` over the app connection, always `enabled: false`; one the daemon refuses is skipped and reported, while a lost daemon, or one that kept the automation in memory although it reported a failure, compared on every field the import saves, fails the import). A moved host's port forwards are removed and agent forwarding is off; a file never turns agent forwarding on. Applied steps are undone in reverse on failure (a replaced automation's own approval is restored by its hash). No daemon change. |
| Language | `app/src/lib/i18n.ts`, `app/src/locales/vi/*.json` | `t("English text")` looks the text up in the Vietnamese dictionaries (English is the key and the fallback); reactive on the language setting; dates through `Intl`. `pnpm i18n:check` reports missing translations. |

## UI stack: a WebView over a Rust core

The window is a WebView (Tauri) over Rust: the daemon and the app's Rust core own every process,
buffer and long-running job, and the page only draws. A native GPU UI (GPUI and the like) was
weighed in 2026-11 and not taken, for these reasons:

- **Where the memory is.** With 20 shells (`perf_gate.py`, release build, Windows 10) the
  budgeted processes take about 530 MB of working set: WebView2 about 465 (GPU 155–165,
  renderer 130, browser 115, others 65), the app 29, `kelpied` 28. A native UI would save perhaps
  250–350 MB of that; each agent CLI Kelpie runs takes about 350 MB on its own.
- **One UI codebase for the desktop and the phone.** The phone client (`app/phone`) imports the
  chat adapters from `app/src/chat`; a native desktop UI would need them a second time.
- **The browser pane needs a WebView anyway** (its takeover streams WebView2's own screencast),
  and CodeMirror, Mermaid, Markdown and xterm.js would all need native replacements, as would IME
  (Telex/VNI) and screen-reader support.

The rule that follows: work that both the desktop and the phone need, or that must outlive the
window, goes into `kelpied`; TypeScript stays presentation and protocol translation.

Revisit when at least two hold: WebView2 still takes over ~400 MB after the measures above and
users notice; GPUI (or an equal) is stable with Windows IME and screen-reader support; a native
phone app shares a Rust core; terminal rendering becomes the bottleneck (echo over one frame, or
switch p95 over 50 ms that is not the page's own work). Start with a terminal-only spike
(`alacritty_terminal` + GPUI, 20 terminals) measured against `perf_gate.py`, not with a rewrite.

## Measured (Windows 10, see `plans/reports/`)

- 20 sessions × 2 MiB output: 40 MiB in 3.9 s through the daemon, 0 sequence gaps.
- Window minimised with 20 shells (`perf_gate.py`, medians of 3 runs, see
  `perf-261109-webview-memory-ab.md`): working set 525 → 402 MB with the low memory target (the
  page's renderer 161 → 28 MB); private bytes unchanged at ~380 MB, so the pages are trimmed, not
  freed. First frame after a restore 60–159 ms without it, 103–148 ms with it (the second frame,
  before terminals re-attach). Measured while the app's own view was trimmed too; it no longer is,
  so a minimised window keeps about the higher figure. A browser pane hidden for 40 s: its
  renderer 134 → 29 MB.
- Cold start (release, idle machine) 1.07–1.80 s, about three fifths of it before the page starts
  loading (process start, Rust set-up, WebView2); the entry module then takes ~300 ms, the font
  ~30 ms, the saved state ~110 ms.
- Attach (snapshot) p50/p95: 4.4 / 5.8 ms.
- Project switch (3 projects with terminals): release p50 ≈ 30 ms, p95 40–52 ms; dev build p95 35–105 ms.
- Session history, 421 transcripts / 1.2 GB (release build): first scan 0.5 s, later launches
  (disk cache) 34 ms; the first full prompt count runs in the background (~15–30 s).
- Event classification (`Notifier::observe`, 20 sessions cycling working → waiting → idle,
  `cargo test -p kelpied classification_costs -- --nocapture`): 1.2 µs per status change in a debug
  build (budget 100 µs). With no channel switched on nothing else runs for a status change.
