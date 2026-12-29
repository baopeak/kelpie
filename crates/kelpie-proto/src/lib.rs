//! Wire protocol shared by `kelpied` (session daemon) and its clients (the Kelpie app, hook
//! helper, benchmarks).
//!
//! Every frame is `u32 LE length | u8 kind | payload` where `length` counts `kind + payload`.
//! - `KIND_JSON`: UTF-8 JSON (requests, replies, events).
//! - `KIND_OUTPUT`: daemon → client terminal bytes: `u32 handle | u64 seq | bytes`.
//!   `seq` is the stream offset *after* this chunk, so a client can resume with it.
//! - `KIND_INPUT`: client → daemon keystrokes: `u32 handle | bytes`.
//!
//! Terminal bytes never go through JSON so the hot path stays allocation-light.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub mod claude_limits;
pub mod command;
pub mod durable;
pub mod materialize;
pub mod procs;
pub mod redact;
pub mod ssh;
pub mod time;
pub mod usage;
pub mod worktree_lock;
pub use redact::redact;

pub const PROTOCOL_VERSION: u32 = 1;

/// Feature level of the daemon's RPC surface. Unlike `PROTOCOL_VERSION` (which names the
/// endpoint, so changing it orphans running daemons) this only lets a newer app notice an
/// older daemon that is still running and offer to restart it. 14: a run's task may run on an SSH
/// host (`runs::TaskHost`); an older daemon would ignore the field and run it here, so the app asks for it only at 14. 15: automations can have event
/// triggers and approved commands; an older daemon would ignore those fields, so the app offers them only at 15. 16: `process.*` lists a
/// session's processes and their ports and stops them; an older daemon has no such methods, so the app offers them only at 16. 17: the phone protocol (`mobile.rs`: acknowledged
/// screen frames, heartbeats, answer results, `load.status`, `chat.resolved` with its `by`); an older phone server speaks the old protocol, so the app and the phone page rely on it only at 17.
/// 20: a chat's replay log keeps the answers to the agent's questions (`kelpie_answer` lines); an older daemon writes none and its cards show what they did, an older app ignores the lines.
/// 21: chat messages go through a queue the daemon owns (`chat.send`, `chat.write_turn`, `chat.queue_op`, the `chat.queue` and `chat.turn_ready` events; a phone's `chat_send`, `chat_cancel`, `chat_stop`, `chat_resume`); an older daemon has none of it, so the app keeps its own queue below 21 and the phone composes only at 21.
/// 22: phone access is kelpie-link (end-to-end encrypted Noise pairing and reconnects on `/link`; `/ws`, `/pair` and device tokens are gone), device store v2 (`mobile.v2.json`), `mobile.set_permission` (`mobile.set_write` kept as an alias for one release), `mobile.reset`, `mobile.device_changed`, and phone-access decisions only from the verified app (`Role::App`).
/// 23: Tailscale mode (`mobile.tailscale_status`, `mobile.set_tailscale`, the verified app only to change it; `mobile.pair_start {plain}`; a `ts` endpoint in the QR code and `endpoints` beside `list` in `addrs`; `secure_origin` on a device); an older daemon has none of it, so the app offers it only at 23.
/// 24: Web Push sent by the daemon itself (the phone's `push_info`, `push_sub`, `push_unsub`, `push_test`, `push` in its `hello`; `webpush` in `notify.get` and `notify.test`; `push` on a device in `mobile.status`); an older daemon has none of it, so the phone page offers alerts only at 24.
/// 25: the app lock (the phone's `lock_challenge`, `lock_enrol`, `lock_unlock`, `lock_now`, `lock_touch`, `locked` and `locked: true` in its `hello`, the `resume` secret on the ack of an unlock or enrolment and in its first sealed frame, the `desktop` state and `needs_desktop` refusal for a phone with no window to set up a passkey, and `recheck` refusing `input` and `key` during a dangerous request; `mobile.set_lock` and `mobile.reset_lock` from the verified app; `lock` in `mobile.status`) and the daemon's risk labels (`wait` on a screen frame, `chat_request_info`); an older daemon has none of it, so the app offers the lock's settings only at 25 and the phone page counts it as out of date below it.
/// 26: Telegram's choices (`telegram.mode` and `telegram.user_id` in `notify.get`/`notify.set`, `end_binding` in `notify.set`, `telegram` in `notify.get`, `notify.telegram_bind` from the verified app, the `notify.telegram` event, and `telegram` as a `by` in `chat.resolved` and the log's answers); an older daemon has none of it, so the app offers the choice only at 26.
/// 27: the relay (`mobile.set_relay` and `mobile.relay_recreate` from the verified app, `relay` in `mobile.status`; a `relay` endpoint in the QR code and in `addrs`; the phone's `relay` cap and `relay_token`, and the `relay` message that gives it a token; padded chunks, from the hello on, for a phone whose `caps` has `pad`, and `pad` in the hello); an older daemon has none of it, so the app offers the relay only at 27.
/// 28: browser pane takeover (`provider.register`, the daemon's own requests to the app as `preq` with `provider.reply`, `provider.event` for frames, the
/// `provider.refused` event; the phone's `panes`, `tk_start`, `tk_input`, `tk_text`, `tk_ack`, `tk_stop`, `tk_rebind` and the `tk_frame`, `tk_fhb`, `tk_end` messages;
/// `control` for a browser device paired on a secure origin with its app lock set up and on, and `may_control` on a device in `mobile.status`); an older daemon has none of
/// it, so the app offers `control` to such a device and the phone offers takeover only at 28.
/// 29: the computer's screen for a phone with `control` (the `screen` provider kind and its `screen.*` requests and notices to the app; `provider.event`
/// with `sc`; the phone's `screens`, `sc_start`, `sc_stop`, `sc_ack`, `sc_input`, `sc_text`, `sc_key`, `sc_rebind`, `sc_resume`, the `sc_state`, `sc_stats`,
/// `sc_fhb`, `sc_end` messages, and binary media messages on the link, `0x01` first); an older daemon has none of it, so the phone offers the screen only at 29.
/// 30: sub-sessions (`sub.spawn`, `sub.message`, `sub.report`, `sub.inbox`, `sub.close` for programs in a session; `sub.answer`, `sub.pending` and the `sub.request` and `sub.request_done` events for the user): a session records its `parent`, `depth` and last `report`, and `daemon.policy` / `daemon.set_policy` carry `sub_sessions`, `sub_max` and `sub_auto_max`; an older daemon has none of it, so the app offers sub-sessions only at 30 (26 to 29 belong to other work).
/// 31: the daemon browses hosts over SFTP and this computer (`sftp.list`, `sftp.stat`, `sftp.realpath`, `sftp.mkdir`, `sftp.rename`,
/// `sftp.chmod`, `local.list`, `local.home`); an older daemon has none of them, so the app's file manager asks for a restart below 31.
/// 32: the transfer queue (`xfer.start` with copy, delete and chmod jobs and an `expect` for an edited file's upload, `xfer.list`,
/// `xfer.control`, `xfer.answer`, `xfer.clear_finished`; the `xfer.updated` and `xfer.removed` events; `<data>/transfers.json`; `transfers` in
/// `daemon.info` and `daemon.shutdown` waiting for them under `if_idle` / `if_no_transfers`); an
/// older daemon has none of it, so the app's file manager asks for a restart below 32.
/// 33: host-to-host copies choose their route (`xfer.start` `route: auto|relay`; jobs report `route_used` and `route_reason`): direct when the
/// first host logs in to the second by itself, else through this computer. An older daemon ignores `route` and copies through this
/// computer, so the app offers the choice only at 33.
/// 34: the phone app the relay hosts at its own origin (`mobile.pair_start {hosted}` and `hosted` on its answer; `relay.hosted`, `relay.hosted_devices`
/// and `relay.version` in `mobile.status`, and `new_store` and `lan` beside them; `page` and `page_kind` on a device and `origin_kind` on a pairing request
/// and `mobile.pair_request`; `mobile.enable {lan}`), rooms made with no registration key, and a relay of the second version told every page origin it
/// lets in (`origins`) and naming the phone's (`o`); an older daemon has none of it, so the app offers the hosted app only at 34.
/// 35: an agent asks for a web page (`page.open {url, title?}` from a program in a session, the `kelpie_open_page` tool and `kelpied sub open`), and
/// the daemon tells the app's windows alone with the `page.open` event; an older daemon has no such method, and an older app ignores the event.
/// 36: how each phone is connected now and why it may not take control: `connection` (`{route, since}` or null, `route` being
/// `relay`, `tailscale`, `lan` or `local`) on a device in `mobile.status`, the `mobile.connection {id, route}` event when a device's connection opens,
/// closes (`route` null) or changes way, and in the phone's hello `device.control` (`ok`, or the first of `hosted_app`, `not_granted`, `plain_page`,
/// `via_relay`, `lock_off`, `no_passkey`, `locked`) and `ts` (this computer is published over Tailscale). An older daemon sends none of them, so the
/// app shows when a phone was last seen and the phone works out why on its own.
/// 37: each phone's own alert choices: the phone's `push_prefs {kinds, quiet}` (`kinds` of `needs_you`, `approval`, `failed`, `done`, `automation`,
/// `cost`, or null for whatever the computer sends; `quiet` as `{from, to, tz_min, needs_you_through}` in the phone's time, or null), `prefs` and
/// `events` (the kinds this computer sends at all) in the hello's `push`, and `alerts` on a device in `mobile.status`; the daemon skips a phone whose
/// choices leave an event out before anything is queued for it. An older daemon sends every alert to every phone, so the phone offers the choices only at 37.
/// 38: starting sessions from a phone: `mobile.set_launch {projects: [{id, name, path}], agents: [{kind, label, args, env}]}` (the app's launch catalogue,
/// resolved from its profiles, the whole of it each time, kept in memory only; a refused one clears the one before), the phone's `new_options` (`ready`,
/// `projects` as `{id, name}`, the installed `agents` as `{kind, label, skips}`, `why` when not ready; `launch_refused` after a refused catalogue) and
/// `new_session {project_id, kind, prompt?, cid}` (answered `{id}`; `in_progress` while the same `cid` is still being started), the
/// `mobile.session_started {id, device, name, kind, project_id}` event, and the `session_new` audit line ending in "(session {id})", which the app
/// reads back for the starts it missed while closed (`mobile.audit {limit, action: "session_new"}`: `action` keeps one kind of line, left out every
/// kind as before; `from` in the answer says older lines were left out). An older daemon has none of it, so the phone offers "+" only at 38.
/// 39: agents use browser panes: `browser.call {tool, args}` and `browser.policy` from a program in a session (the `kelpie_browser_*` tools and
/// `kelpied browser`), the daemon's `browser.agent` request to the app's `browser` provider, `browser.audit {limit}` for the user, and the
/// `daemon.policy` / `daemon.set_policy` keys `browser_agents` (`off|read|act`), `browser_eval` and `browser_sites`; an older daemon has none of
/// it, so the app offers the settings only at 39.
/// 40: the screen's flow: `t0` (the computer's clock when the stream started) in the `sc_start` answer, the phone's `sc_sharpen {sc, rect}`, and to
/// the app `win` in `screen.flow`, the `screen.sharpen` notice and `provider.event` with kind `window {frames, bytes}` (the helper's window of frames
/// in flight, sized to the link). An older daemon has none of it, so its helper keeps 3 frames, and the phone offers Sharpen and the picture's age
/// only at 40.
/// 41: the screen through the relay: `mobile.set_screen {remote?, methods?: {tailscale, p2p, relay_turn, relay_ws}, relay_ws_kbps?, relay_ws_month_mb?}`
/// (the app only; turning `remote` on or adding a way is verified), `screen` in `mobile.status` (`remote`, `methods`, `relay_ws_kbps`, `relay_ws_month_mb`,
/// `relay_ws_used_mb`, `doubted`), `device.screen` in the phone's hello (`ok` or why not), `paths` (`[{id: auto|tailscale|relay, ok, why?}]`) and `relay`
/// (`{ours, host}`) in the `screens` answer, the phone's `sc_start {target, via?, recheck?}` (`recheck`: a passkey assertion with user verification
/// over `recheck_challenge("screen:" + target, "relay", expiry)`, at most a minute ahead, used once) answered with `via`, the refusals
/// `screen_remote_off`, `needs_face_id`, `relay_budget_spent`, `no_direct_link`, `not_on_relay`, and `max_kbps` in `screen.start` to the app. An older
/// daemon never shows the screen through the relay, so the phone offers it only at 41.
/// 42: the screen peer to peer (WebRTC data channels, `kelpie-rtc`, Windows): `p2p` in `paths` and as a `via` (`sc_start`, answered `via: "p2p"`; its `p2p: true` from a phone that can, without which Automatic never starts peer to peer only),
/// the phone's `sc_rtc_offer {sc, sdp}` (answered `{sdp, nonce, ice_servers}`), `sc_rtc_ice {sc, cand}` and `sc_via {sc, via}`, the `sc_path {sc, path,
/// state, why?}` message, the `p2p_failed` end and refusal, the `rtc_hello {sc, nonce}` first message on the `"i"` channel, chunked media on `"m"`
/// (`0x02` first), and the `screen.cap {sc, max_kbps}` notice to the app. An older daemon lists no `p2p` way, so the phone offers it only at 42.
/// 43: TURN through the relay: the phone's `sc_rtc_servers {sc, relay_only?}` (answered `{ice_servers, turn}`, `turn` null or why: `turn_not_configured`,
/// `turn_full`, `turn_budget_spent`, `method_off`, `relay_off`) and the `sc_rtc_servers {sc, ice_servers}` message renewing them, `relay_turn` in `paths` and
/// as a `via`, `relay_only` in `sc_rtc_offer`, `turn_mb` in `sc_stats`, the `turn_budget_spent` end, TURN's caps and use in `mobile.set_screen`
/// and `screen` of `mobile.status` (`turn_session_mb`, `turn_day_mb`, `turn_month_mb`, `turn_used_day_mb`, `turn_used_month_mb`, `turn`), and the
/// relay's `POST /v1/turn` and `/v1/turn/revoke`. An older daemon lists no `relay_turn` way, so the phone asks for servers only at 43.
/// 44: `sftp.create {dest, path}`: a new empty file on a host, refused when the name is taken. The Files tab offers *New file* on a
/// host only at 44.
/// 45: `sftp.stat_many {dest, paths}` (at most 512 absolute paths): `[Meta | null]` in order, null for a path that cannot be
/// read, an error when the connection is lost. A remote project's live updates poll it only at 45.
/// 46: the screen is admitted by what a stream needs: `sc_start` is refused (`host_busy`) at load L3 or with under 600 MiB of memory free, and
/// starts at L2 with the helper at its lowest rung; the refusal carries `reason` (`memory`, `cpu`, `lag`, `thermal` or `load`) and `busy {level,
/// reasons, reason, memory_free, memory_free_mb, min_free_mb, cpu, lag_ms}`, and `mobile.load` says `memory_free_mb`. An older daemon refuses at L2
/// with neither, so the phone shows its words and tries again all the same.
/// 47: the record of real-world checks a change still owes: `owed.list {project?}`, `owed.open {project, pr?, commit?, kind, what, closes_by}` and
/// `owed.close {id, evidence}` (the user's; a session lists and opens its own project's and never closes), the `owed.changed {project, owed}`
/// event, and an optional `owes` list on `sub.report` and `run.report`, answered as `owes: {opened, refused}`. An older daemon has none of
/// them, so a client offers the record only at 47.
/// 48: agents use the windows of programs they started: `window.call {tool, args}` and `window.policy` from a program in a session that may
/// script others (the `kelpie_window_*` tools; the daemon runs the `kelpie-window` helper), `window.audit {limit}` for the user, and the
/// `daemon.policy` / `daemon.set_policy` keys `window_agents` (`off|on`) and `window_visible`. An older daemon has none of it, so a client
/// offers the settings only at 48.
/// 49: a project's pull request: `pr.status {project}` (the user and the app; the project's folder is the one the window pushed with `mobile.set_launch`) answered
/// `{repo, number, title, url, base, head, line: {can, reason, detail}}` or `{none: true}`, and the phone's `pr_get {project}` (read), answered `pr` with the
/// same; and merging from the phone: `pr_challenge {project, method}` (control; the daemon reads the pull request itself and answers `{nonce, expiry, command, repo, number, head, method, title}`) and `pr_merge {…, nonce,
/// recheck}` (control, with a passkey assertion over `merge:<nonce>`, the command and the expiry; answered `{result: merged}`, `{result: pending, state}` when GitHub only queued it, or `merge_refused`), and a
/// `pr_merge` line in the phone audit log. An older daemon has none of it, so the phone shows a pull request's line and Merge only at 49.
/// 50: the screen on a Mac: the `screens` and `sc_start` answers carry `os` (`mac` | `windows`), so the phone shows ⌘ ⌥ ⌃ ⇧ and the Mac's
/// texts; a start or a text the Mac has not allowed is refused `no_screen_permission` / `no_accessibility` with a plain reason; and the
/// `secure_input` state (a password field holds the Mac's keyboard). An older daemon says no `os`, which the phone takes as Windows.
/// 51: the machine's resources, sampled always: `resources.get {history?, session?}` answers the machine's reading (CPU, run queue, memory and
/// commit, disks, volumes, GPUs), a gauge per resource (`cpu`, `ram`, `disk`, `space`, `gpu`: `ok` | `busy` | `saturated` | null when unknown), each
/// session's use now (with ten minutes of history when asked) and the commands it runs, and who uses each contended resource most; the
/// `resources.changed` event carries the same without history after each sample; `resources.ledger {project?}` lists what each command an agent
/// ran has cost so far; `daemon.info` says `resource_samples`. The user's only. An older daemon has none of it, so a client shows resources only at 51.
/// 52: the person's ranking of work: `policy.resources.get` answers `{policy: {projects: {id: {tier, rank, reserve?}}, sessions: {id: {tier?, boost?,
/// boosted_at, reserve?}}, max_agents, max_agents_per_project, switches}, effective: {session: {tier, weight, boosted, boost_until, source,
/// reserve}}, boosted, reserved, reservable, max_boosts}`; `policy.resources.set {projects?: {id: {tier?, rank?, reserve?|null}}, order?: {tier, ids},
/// max_agents?, max_agents_per_project?, switches?}` and `session.priority.set {id, tier?: critical|normal|background|project, boost?:
/// 30m|1h|2h|turn|off, replace?, reserve?|null}` answer the same, refuse a third boost (naming the two) unless `replace` names one, and refuse
/// reservations that together would leave the system less than its share; the `policy.resources.changed` event carries the same. The user's
/// only. An older daemon has none of it, so a client shows priorities only at 52.
/// 53: the contention ladder: the `resources.pressure` event `{cpu, ram, disk, space, gpu, demoted}` says which resources are saturated and how
/// many processes are demoted, sent when either changes. An older daemon sends none, so the window's Activity card waits for 53.
/// 54: the token ledger and what it decides: `usage.get {project?}` answers `{projects: {id: {today: {tokens, usd, unpriced}, window: {start,
/// end, tokens, usd, tokens_per_hour, usd_per_hour}, budget, standing: {level: ok|warn|pace|over, share, what, spent_at, until}}}, sessions: {id:
/// {tokens, usd, cache_ttl_ms, cold}}, day_start}` and `usage.changed {session, project}` follows a read; `policy.resources.set` takes
/// `projects.<id>.budget {day_usd?, day_tokens?, window_usd?, window_tokens?}|null`, `projects.<id>.pair {lead, sidekick}|null` and `models
/// {tier: {agent: model|null}}`; `sub.spawn {role?: plan|implement|review}` may leave `agent` out for the pair's seat, `sub.pair` names the
/// caller's project's pair, `sub.message {now?}` answers `held`, and a run task may have `reviews`. The user's only, but `sub.*`.
/// 55: Antigravity (`agy`) is a first-class agent: an `agy` preset in `agent.presets`, the command gate's hooks in
/// `~/.gemini/config/hooks.json` (the named entry `kelpie-gate`), and `gate.acquire` may carry the conversation's
/// `conversation_id`, `transcript_path` and `model`, which the daemon records for the session. An older daemon has no
/// `agy` preset and records nothing from the gate.
/// 56: the per-project agent roster with fallback: `Seat` gains `effort` and `strong`, roles gain `research`,
/// `policy.resources.set` takes `projects.<id>.roster {plan?, implement?, review?, research?}|null` (setting it mirrors the
/// first plan/implement seats into `pair` for older clients) and `roster_only`, plus a machine-wide `default_roster`;
/// `policy.roster {project}` (the user's) and `sub.roster` (a program's own project) answer the effective roster, its
/// sources and the pick per role with why seats were skipped; `sub.spawn` with `role` and no `agent` uses the pick and
/// may carry `effort` (codex, agy). An older daemon keeps the pair only.
/// 61: a phone held at its app lock may ask the desktop for the computer's button: the phone's `lock_ask` and `lock_ask_cancel` (passing the lock),
/// `can_ask` and `asked_s` in its lock info for the `desktop`, `broken` and `unlock` states, `window_s` while `enrol`; `lock_asks` in `mobile.status`,
/// the `mobile.lock_ask` event and `mobile.lock_ask_dismiss {id}`. Allow is `mobile.reset_lock` as before. An older daemon has none of it.
/// 62: typing text on the shared screen as the phone asks: `sc_text` may carry `nl: "shift_enter"` (a new line typed as Shift+Enter, so a chat
/// box does not send early) and `enter: true` (Enter after the text, which sends it), passed on to the app's `screen.text` and its helper. An
/// older daemon types a new line as Enter and nothing after, so the phone offers both only at 62.
/// Also at 62: the phone's `voice {op: info | chunk | cancel}` (needs `write`): 16 kHz mono PCM in acknowledged pieces, turned into text by
/// this computer's speech helper with the model chosen in Settings → Voice; the text goes back to the phone, never typed or sent by the daemon.
/// 63: forking a conversation: `session.create` may carry `fork_from` (the Kelpie session whose conversation the new one
/// copies), specs carry `forked_from {session, conversation, name}`, and `agent.presets` reports `fork` (Claude and Codex).
/// An older daemon has none of it.
/// 64: the phone's `history {id, above, skip | before}` (needs `read`): the text from before a terminal's screen, as the lines the terminal kept or,
/// when it kept none, the messages of the session's own conversation from the agent's file. An older daemon has none of it.
/// 65: the phone's live keyboard, which sends each key as it is typed: `input` and `sc_text` take `live: true` (noted once a minute, not once a
/// letter), `key` knows `alt-<letter or digit>`, `alt-enter`, `ctrl-left`/`ctrl-right`, `delete` and F1-F12, and a screen's `key` op the
/// punctuation keys (`Slash`, `Backquote`…). The phone's list also says what a sub-session last `reported`, and `screen.cap` carries `new_way`.
/// Also at 65: the phone's `photo {id, op: chunk}` (needs `write`): a picture for an agent, kept on this computer, answered with its path.
/// Also at 65: the phone's `sc_copied {sc}` (needs `control`): the text on this computer's clipboard, while the phone shows its screen.
/// 66: the phone's `sc_view {sc, rect, hevc}` (needs `control`): the part of the screen it shows while zoomed in, which alone is then encoded at the
/// source's resolution, and whether it decodes H.265; passed to the app as `screen.view`. A video message then may carry the part (flag 4) and be
/// H.265 (flag 8). An older daemon refuses it, so the phone sends it only at 66.
/// Also at 66: the phone's `files {id, op}` (needs `write`): the files and the Git repository of the session's project, to read and to change; the ops are
/// in `mobile/files.rs`. And `lasting: true` with the phone's `input`, `key`, `answer` and `chat_answer`: a choice that outlasts its prompt is meant.
/// 67: the phone's `key` knows `ctrl-home` and `ctrl-end`, which take a full-screen agent to its first and its last message. An older daemon refuses
/// them, so the phone offers the way to the last message only at 67.
pub const API_LEVEL: u32 = 67;
/// Raised by a release that fixes a security problem in the daemon. Updates keep the previous
/// daemon running with its sessions; an app whose level is higher keeps asking the user to switch
/// (it never stops sessions by itself). Daemons that predate it report none: level 1.
/// 2: phone access without device tokens (kelpie-link); a daemon at 1 still serves token-paired phones in plain JSON.
/// 3: the app lock: a copied phone key alone reaches nothing. A daemon at 2 has no lock.
pub const DAEMON_SECURITY_LEVEL: u32 = 3;
pub const KIND_JSON: u8 = 1;
pub const KIND_OUTPUT: u8 = 2;
pub const KIND_INPUT: u8 = 3;
/// Hard cap so a corrupted length prefix can never trigger a huge allocation.
pub const MAX_FRAME_LEN: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Json(Vec<u8>),
    Output { handle: u32, seq: u64, data: Vec<u8> },
    Input { handle: u32, data: Vec<u8> },
}

impl Frame {
    pub fn json<T: serde::Serialize>(value: &T) -> Frame {
        Frame::Json(serde_json::to_vec(value).expect("serializable value"))
    }

    /// Encodes the frame into a single buffer (length prefix included).
    pub fn encode(&self) -> Vec<u8> {
        let mut out;
        match self {
            Frame::Json(body) => {
                out = Vec::with_capacity(5 + body.len());
                push_header(&mut out, KIND_JSON, body.len());
                out.extend_from_slice(body);
            }
            Frame::Output { handle, seq, data } => {
                out = Vec::with_capacity(17 + data.len());
                push_header(&mut out, KIND_OUTPUT, 12 + data.len());
                out.extend_from_slice(&handle.to_le_bytes());
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(data);
            }
            Frame::Input { handle, data } => {
                out = Vec::with_capacity(9 + data.len());
                push_header(&mut out, KIND_INPUT, 4 + data.len());
                out.extend_from_slice(&handle.to_le_bytes());
                out.extend_from_slice(data);
            }
        }
        out
    }

    fn decode(kind: u8, mut body: Vec<u8>) -> io::Result<Frame> {
        match kind {
            KIND_JSON => Ok(Frame::Json(body)),
            KIND_OUTPUT => {
                if body.len() < 12 {
                    return Err(invalid("short output frame"));
                }
                let handle = u32::from_le_bytes(body[0..4].try_into().unwrap());
                let seq = u64::from_le_bytes(body[4..12].try_into().unwrap());
                body.drain(..12);
                Ok(Frame::Output { handle, seq, data: body })
            }
            KIND_INPUT => {
                if body.len() < 4 {
                    return Err(invalid("short input frame"));
                }
                let handle = u32::from_le_bytes(body[0..4].try_into().unwrap());
                body.drain(..4);
                Ok(Frame::Input { handle, data: body })
            }
            other => Err(invalid(&format!("unknown frame kind {other}"))),
        }
    }
}

fn push_header(out: &mut Vec<u8>, kind: u8, payload_len: usize) {
    out.extend_from_slice(&((payload_len + 1) as u32).to_le_bytes());
    out.push(kind);
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Reads one frame. Returns `Ok(None)` on clean EOF at a frame boundary.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<Frame>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err(invalid(&format!("bad frame length {len}")));
    }
    let mut kind = [0u8; 1];
    reader.read_exact(&mut kind).await?;
    let mut body = vec![0u8; len - 1];
    reader.read_exact(&mut body).await?;
    Frame::decode(kind[0], body).map(Some)
}

pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &Frame) -> io::Result<()> {
    writer.write_all(&frame.encode()).await
}

/// Per-user endpoint. Windows: named pipe `\\.\pipe\kelpie-<user>-v1`.
/// Unix: socket file in the user's private data dir (not world-shared `/tmp`).
pub fn endpoint() -> Endpoint {
    if let Ok(custom) = std::env::var("KELPIE_ENDPOINT") {
        return if cfg!(windows) { Endpoint::Namespaced(custom) } else { Endpoint::Path(custom.into()) };
    }
    if cfg!(windows) {
        Endpoint::Namespaced(format!("kelpie-{}-v{PROTOCOL_VERSION}", endpoint_user()))
    } else {
        Endpoint::Path(data_dir().join(format!("kelpied-v{PROTOCOL_VERSION}.sock")))
    }
}

/// Where a daemon of the pre-rename install listens: it outlives its app, so it may still be
/// running when Kelpie starts for the first time.
fn legacy_endpoint() -> Endpoint {
    if cfg!(windows) {
        Endpoint::Namespaced(format!("erka-{}-v{PROTOCOL_VERSION}", endpoint_user()))
    } else {
        Endpoint::Path(data_base().join(LEGACY_NAME).join(format!("erkad-v{PROTOCOL_VERSION}.sock")))
    }
}

fn endpoint_user() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "user".into())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

#[derive(Debug, Clone)]
pub enum Endpoint {
    Namespaced(String),
    Path(std::path::PathBuf),
}

impl Endpoint {
    pub fn display(&self) -> String {
        match self {
            Endpoint::Namespaced(n) => format!(r"\\.\pipe\{n}"),
            Endpoint::Path(p) => p.display().to_string(),
        }
    }
}

// ---------- who is calling ----------
//
// The endpoint only keeps other OS users out. A connection then names itself with `auth`:
// the user token (the app, `kelpied` outside a session, the user's scripts) gives full access;
// a session token (set in each session's environment) gives that session's programs the
// scripting surface and binds hook / run reports to that session.

/// Environment variable carrying a session's token, next to `KELPIE_SESSION_ID`.
pub const SESSION_TOKEN_ENV: &str = "KELPIE_SESSION_TOKEN";
/// The daemon a session belongs to ([`endpoint_key`]): its token means nothing to another one
/// (a dev daemon driven from a Kelpie terminal).
pub const SESSION_ENDPOINT_ENV: &str = "KELPIE_SESSION_ENDPOINT";

/// `endpoint` as a file-name-safe key.
pub fn endpoint_key(endpoint: &Endpoint) -> String {
    let raw = match endpoint {
        Endpoint::Namespaced(n) => n.clone(),
        Endpoint::Path(p) => p.display().to_string(),
    };
    raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// File holding the daemon's user token for `endpoint`. Keyed by the endpoint rather than the
/// data folder: a dev app and a dev daemon agree on the endpoint even when only one of them
/// sets `KELPIE_DATA_DIR`.
pub fn auth_token_path(endpoint: &Endpoint) -> std::path::PathBuf {
    data_base().join("Kelpie").join("auth").join(format!("{}.token", endpoint_key(endpoint)))
}

/// The user token the running daemon wrote for `endpoint`, if readable.
pub fn read_user_token(endpoint: &Endpoint) -> Option<String> {
    let t = std::fs::read_to_string(auth_token_path(endpoint)).ok()?;
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// Writes the user token readable by this OS user only.
pub fn write_user_token(endpoint: &Endpoint, token: &str) -> io::Result<()> {
    let path = auth_token_path(endpoint);
    if let Some(dir) = path.parent() {
        // A filesystem without Unix permissions only weakens the folder (the token file itself is 0600).
        if let Some(kelpie) = dir.parent() {
            let _ = ensure_private_dir(kelpie)?;
        }
        let _ = ensure_private_dir(dir)?;
    }
    // Replaced whole: a client reading it never meets an empty or half-written token.
    durable::write_private(&path, token.as_bytes())
}

/// `auth` params for a command-line client. Inside a session of this daemon it speaks for that
/// session: with its token, or — when the token was stripped (some agents drop variables named
/// `*TOKEN*` from the programs they run) — as an unverified claim the daemon accepts for hook
/// reports only. Never falls back to the user token there. Elsewhere: the user token.
pub fn cli_auth_params(endpoint: &Endpoint) -> Option<serde_json::Value> {
    let id = std::env::var("KELPIE_SESSION_ID").ok().filter(|s| !s.is_empty());
    let this_daemon = std::env::var(SESSION_ENDPOINT_ENV).map_or(true, |e| e == endpoint_key(endpoint));
    if let (Some(id), true) = (id, this_daemon) {
        return Some(match std::env::var(SESSION_TOKEN_ENV).ok().filter(|t| !t.is_empty()) {
            Some(token) => serde_json::json!({"session_id": id, "token": token}),
            None => serde_json::json!({"session_id": id}),
        });
    }
    user_auth_params(endpoint)
}

/// `auth` params with the user token, wherever the caller runs.
pub fn user_auth_params(endpoint: &Endpoint) -> Option<serde_json::Value> {
    read_user_token(endpoint).map(|token| serde_json::json!({"token": token}))
}

/// The project's name before it was renamed to Kelpie: the data folder and credential-store
/// service of existing installs still carry it, so their data is carried over once.
const LEGACY_NAME: &str = "Erka";

/// OS credential store service for Kelpie's secrets. Dev and test instances use their own
/// endpoint name, so their secrets never mix with the real ones.
pub fn keyring_service() -> String {
    keyring_service_named("Kelpie")
}

fn keyring_service_named(name: &str) -> String {
    match std::env::var("KELPIE_ENDPOINT") {
        Ok(e) if !e.is_empty() => format!("{name} ({e})"),
        _ => name.into(),
    }
}

/// Reads a secret from the OS credential store. One saved before the rename (under the old
/// service name) is moved to the current service on first read.
pub fn secret_get(key: &str) -> Option<String> {
    secret_get_moving(&keyring_service(), &keyring_service_named(LEGACY_NAME), key)
}

fn secret_get_moving(service: &str, legacy: &str, key: &str) -> Option<String> {
    let read = |service: &str| keyring::Entry::new(service, key).ok()?.get_password().ok().filter(|s| !s.is_empty());
    if let Some(value) = read(service) {
        return Some(value);
    }
    let value = read(legacy)?;
    if keyring::Entry::new(service, key).and_then(|e| e.set_password(&value)).is_ok() {
        let _ = keyring::Entry::new(legacy, key).and_then(|e| e.delete_credential());
    }
    Some(value)
}

/// [`secret_get`] for a caller that must tell "there is none" from "it could not be read": a key that protects other data
/// is made only when the store says it has none, never because a read failed.
pub fn secret_read(key: &str) -> keyring::Result<Option<String>> {
    let read = |service: &str| match keyring::Entry::new(service, key)?.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e),
    };
    match read(&keyring_service())? {
        Some(value) => Ok(Some(value)),
        None => {
            // Moved as `secret_get` moves it. A move that fails leaves the old copy, which is read next time.
            let Some(value) = read(&keyring_service_named(LEGACY_NAME))? else { return Ok(None) };
            if keyring::Entry::new(&keyring_service(), key).and_then(|e| e.set_password(&value)).is_ok() {
                let _ = keyring::Entry::new(&keyring_service_named(LEGACY_NAME), key).and_then(|e| e.delete_credential());
            }
            Ok(Some(value))
        }
    }
}

/// Saves a secret in the OS credential store. The error says what to fix (on Linux: start a
/// Secret Service); a secret is never kept anywhere else instead.
pub fn secret_set(key: &str, value: &str) -> Result<(), String> {
    keyring::Entry::new(&keyring_service(), key).and_then(|e| e.set_password(value)).map_err(secret_store_error)
}

/// Deletes a secret, including a copy still stored under the pre-rename service name.
pub fn secret_delete(key: &str) -> Result<(), String> {
    for service in [keyring_service(), keyring_service_named(LEGACY_NAME)] {
        match keyring::Entry::new(&service, key).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(e) => return Err(secret_store_error(e)),
        }
    }
    Ok(())
}

/// A credential-store failure as the user should read it.
fn secret_store_error(e: keyring::Error) -> String {
    match e {
        keyring::Error::PlatformFailure(_) | keyring::Error::NoStorageAccess(_) if cfg!(target_os = "linux") => format!(
            "no Secret Service is available to keep it: install and unlock a keyring \
             (GNOME Keyring, KWallet or another org.freedesktop.secrets provider), then try again ({e})"
        ),
        e => e.to_string(),
    }
}

/// Credential-store key of a saved SSH host's password.
pub fn ssh_password_key(host_id: &str) -> String {
    format!("ssh-password:{host_id}")
}

/// Credential-store key of a private key's passphrase. ssh names the key in its prompt with
/// mixed separators (`C:\Users\me/.ssh/id_ed25519`), so the path is normalised.
pub fn ssh_passphrase_key(key_path: &str) -> String {
    let p = key_path.trim().replace('\\', "/");
    format!("ssh-passphrase:{}", if cfg!(windows) { p.to_lowercase() } else { p })
}

/// Root for daemon state: `%LOCALAPPDATA%\Kelpie` / `~/Library/Application Support/Kelpie` /
/// `$XDG_DATA_HOME/Kelpie` (else `~/.local/share/Kelpie`). The socket, logs, settings and the
/// daemon's runtime files all live under it.
pub fn data_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("KELPIE_DATA_DIR") {
        return dir.into();
    }
    data_base().join("Kelpie")
}

/// Creates `dir` (with missing parents) for this OS user only. Unix: mode 0700, as the XDG spec asks
/// for its folders; an existing folder of ours that others may read is narrowed to 0700. A folder
/// owned by another user is refused: someone else could read or plant what Kelpie keeps there.
/// When narrowing is not possible (a filesystem without Unix permissions, such as vfat or a CIFS
/// share) the folder is still used and the returned warning says why. Windows: a plain create; the
/// per-user profile is private already.
pub fn ensure_private_dir(dir: &std::path::Path) -> io::Result<Option<String>> {
    if dir.as_os_str().is_empty() {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let meta = std::fs::metadata(dir)?;
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        if meta.uid() != me {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} belongs to another user (uid {}, not {me}): remove it, or point KELPIE_DATA_DIR or XDG_DATA_HOME at a folder of your own",
                    dir.display(),
                    meta.uid()
                ),
            ));
        }
        if meta.mode() & 0o077 != 0 {
            if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
                return Ok(Some(format!("{} stays readable by other users: its filesystem does not take Unix permissions ({e})", dir.display())));
            }
        }
        Ok(None)
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir).map(|()| None)
}
fn data_base() -> std::path::PathBuf {
    if cfg!(windows) {
        std::env::var("LOCALAPPDATA").map(Into::into).unwrap_or_else(|_| std::env::temp_dir())
    } else if cfg!(target_os = "macos") {
        std::env::var("HOME")
            .map(|h| std::path::PathBuf::from(h).join("Library/Application Support"))
            .unwrap_or_else(|_| std::env::temp_dir())
    } else {
        xdg_data_home(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME")).unwrap_or_else(std::env::temp_dir)
    }
}

/// The XDG base directory for user data: `$XDG_DATA_HOME`, else `$HOME/.local/share`. The spec
/// says an empty or relative `XDG_DATA_HOME` is invalid and must be ignored.
fn xdg_data_home(xdg: Option<std::ffi::OsString>, home: Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    let absolute = |v: std::ffi::OsString| Some(std::path::PathBuf::from(v)).filter(|p| p.is_absolute());
    xdg.and_then(absolute)
        .or_else(|| home.and_then(absolute).map(|h| h.join(".local").join("share")))
}

// ---------- moving data from the pre-rename install ----------

/// Files whose presence means a data folder holds user state.
const STATE_FILES: [&str; 2] = ["app-state.json", "sessions.json"];
/// Written into the new data folder once everything was carried over.
const MIGRATED: &str = ".migrated-from-erka";
/// Present while a move is under way, or after one that was interrupted or partly failed: the
/// next start finishes it.
const MIGRATING: &str = ".migrating-from-erka";

/// Moves user data from the pre-rename data folder into the current one, once.
///
/// A daemon of the old install that is still running is stopped first, with its sessions (they
/// come back here as exited and resume from their conversation), so no agent ever runs twice.
/// Entries are moved, not copied: instant on the same volume, even for speech models. State
/// files go last and paths stored in them are pointed at the new folder. Skipped for dev and
/// test instances (`KELPIE_DATA_DIR`) and debug builds, so they never touch real data.
pub fn migrate_legacy_data_dir() -> io::Result<bool> {
    if std::env::var_os("KELPIE_DATA_DIR").is_some() || cfg!(debug_assertions) {
        return Ok(false);
    }
    migrate_data(&data_base().join(LEGACY_NAME), &data_dir(), &stop_legacy_daemon)
}

fn migrate_data(legacy: &std::path::Path, dir: &std::path::Path, stop_old_daemon: &dyn Fn()) -> io::Result<bool> {
    let has_state = |d: &std::path::Path| STATE_FILES.iter().any(|f| d.join(f).is_file());
    let resuming = dir.join(MIGRATING).exists();
    if dir.join(MIGRATED).exists() || (!resuming && (!has_state(legacy) || has_state(dir))) {
        return Ok(false);
    }
    std::fs::create_dir_all(dir)?;
    // The app and its daemon both start here; the second one waits for the first to finish.
    let Some(_lock) = MigrationLock::acquire(&dir.join("migrate.lock"))? else {
        return Ok(false);
    };
    std::fs::write(dir.join(MIGRATING), b"")?;
    stop_old_daemon();
    let mut failed = Vec::new();
    move_tree(legacy, dir, true, &mut failed);
    rename_account_markers(&dir.join("accounts"), &mut failed);
    rewrite_state(dir, legacy, &mut failed);
    if let Some(e) = failed.into_iter().next() {
        return Err(e);
    }
    std::fs::write(dir.join(MIGRATED), b"")?;
    let _ = std::fs::remove_file(dir.join(MIGRATING));
    Ok(true)
}

/// Held while moving. Another process that finds it waits until it is gone (moves are quick)
/// and then leaves the work to its owner; a lock left by a killed process expires.
struct MigrationLock(std::path::PathBuf);

impl MigrationLock {
    fn acquire(path: &std::path::Path) -> io::Result<Option<MigrationLock>> {
        const STALE: std::time::Duration = std::time::Duration::from_secs(120);
        for _ in 0..2 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(_) => return Ok(Some(MigrationLock(path.to_path_buf()))),
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                Err(_) => {}
            }
            let age = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if age.is_some_and(|a| a > STALE) {
                let _ = std::fs::remove_file(path);
                continue;
            }
            for _ in 0..300 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if !path.exists() {
                    return Ok(None);
                }
            }
            return Ok(None);
        }
        Ok(None)
    }
}

impl Drop for MigrationLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What the old install keeps next to its data: program files, the uninstaller, runtime locks
/// and pids, and logs. The generated Claude hook settings are rewritten on every launch.
fn left_behind(name: &str) -> bool {
    const NAMES: [&str; 2] = ["logs", "claude-hooks.json"];
    const EXTS: [&str; 5] = [".exe", ".dll", ".lock", ".pid", ".sock"];
    let n = name.to_lowercase();
    NAMES.contains(&n.as_str()) || EXTS.iter().any(|e| n.ends_with(e))
}

/// Moves `from`'s entries into `to`, merging into folders that already exist there and never
/// overwriting a file. When a rename fails (another program holds the file), it copies instead.
/// Errors are collected per entry so one stubborn file never strands the rest.
fn move_tree(from: &std::path::Path, to: &std::path::Path, top: bool, failed: &mut Vec<io::Error>) {
    let mut entries: Vec<_> = match std::fs::read_dir(from) {
        Ok(rd) => rd.filter_map(Result::ok).filter(|e| !(top && left_behind(&e.file_name().to_string_lossy()))).collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Err(e) => return failed.push(e),
    };
    // State files last: once the new folder holds them, everything else is there too.
    entries.sort_by_key(|e| STATE_FILES.contains(&e.file_name().to_string_lossy().as_ref()));
    if let Err(e) = std::fs::create_dir_all(to) {
        return failed.push(e);
    }
    for entry in entries {
        let (src, dest) = (entry.path(), to.join(entry.file_name()));
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if dest.exists() {
            if is_dir && dest.is_dir() {
                move_tree(&src, &dest, false, failed);
            }
            continue;
        }
        if std::fs::rename(&src, &dest).is_ok() {
            continue;
        }
        if is_dir {
            move_tree(&src, &dest, false, failed);
        // Through a temporary name, flushed to the disk: an interrupted copy never looks like a finished file.
        } else if let Err(e) = durable::copy(&src, &dest) {
            failed.push(io::Error::new(e.kind(), format!("{}: {e}", src.display())));
        }
    }
}

/// Account homes created by the old install carry its marker file; Kelpie only removes folders
/// that carry its own.
fn rename_account_markers(accounts: &std::path::Path, failed: &mut Vec<io::Error>) {
    let homes = std::fs::read_dir(accounts).into_iter().flatten().flatten().flat_map(|agent| std::fs::read_dir(agent.path()).into_iter().flatten().flatten());
    for home in homes {
        let (old, new) = (home.path().join(".erka-account"), home.path().join(".kelpie-account"));
        if old.is_file() && !new.exists() {
            if let Err(e) = std::fs::rename(&old, &new) {
                failed.push(e);
            }
        }
    }
}

/// The moved state stores absolute paths into the old folder (account homes, the ssh askpass
/// helper and config) and environment names of the old install: point them at the new ones.
fn rewrite_state(dir: &std::path::Path, legacy: &std::path::Path, failed: &mut Vec<io::Error>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let new = rewrite_legacy_refs(&text, legacy, dir);
        if new != text {
            if let Err(e) = durable::write(&path, new.as_bytes()) {
                failed.push(e);
            }
        }
    }
}

fn rewrite_legacy_refs(text: &str, legacy: &std::path::Path, dir: &std::path::Path) -> String {
    let (old, new) = (legacy.to_string_lossy(), dir.to_string_lossy());
    let mut out = text.to_string();
    // The folder as JSON stores it: escaped backslashes, or forward slashes. The binaries of the
    // old install lived in it on Windows; the new install puts its own in the new folder.
    // Binaries first, for every form: off Windows both forms are the same string, so renaming the
    // folder inside the loop would hide the binary paths from the next form.
    let forms = [(old.replace('\\', "\\\\"), new.replace('\\', "\\\\"), "\\\\"), (old.replace('\\', "/"), new.replace('\\', "/"), "/")];
    for (old_dir, new_dir, sep) in &forms {
        for (bin_old, bin_new) in [("erkad.exe", "kelpied.exe"), ("erka-stt.exe", "kelpie-stt.exe"), ("erka.exe", "kelpie.exe")] {
            out = replace_ignore_case(&out, &format!("{old_dir}{sep}{bin_old}"), &format!("{new_dir}{sep}{bin_new}"));
        }
    }
    for (old_dir, new_dir, _) in &forms {
        out = replace_ignore_case(&out, old_dir, new_dir);
    }
    // macOS keeps the binaries in the app bundle.
    for (o, n) in [("Erka.app/Contents/MacOS/erkad", "Kelpie.app/Contents/MacOS/kelpied"), ("Erka.app/Contents/MacOS/erka-stt", "Kelpie.app/Contents/MacOS/kelpie-stt")] {
        out = out.replace(o, n);
    }
    // Environment of saved sessions (`ERKA_ASKPASS`, `ERKA_SESSION_ID`, …).
    out.replace("\"ERKA_", "\"KELPIE_")
}

/// ASCII case-insensitive replace (Windows paths compare that way). Lowercasing ASCII keeps
/// byte offsets, so indices found in the lowered text are valid in the original.
fn replace_ignore_case(text: &str, from: &str, to: &str) -> String {
    if from.is_empty() {
        return text.to_string();
    }
    let (hay, needle) = (text.to_ascii_lowercase(), from.to_ascii_lowercase());
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (i, _) in hay.match_indices(&needle) {
        out.push_str(&text[last..i]);
        out.push_str(to);
        last = i + from.len();
    }
    out.push_str(&text[last..]);
    out
}

/// Asks a daemon of the pre-rename install to stop, ending its sessions, and waits until it is
/// gone and has saved its state. Nothing happens when none is running.
fn stop_legacy_daemon() {
    use std::time::Duration;
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    let endpoint = legacy_endpoint();
    let running = rt.block_on(async {
        let Ok(Ok(mut stream)) = tokio::time::timeout(Duration::from_secs(2), transport::connect(&endpoint)).await else {
            return false;
        };
        let stop = Frame::json(&serde_json::json!({"id": 1, "method": "daemon.shutdown", "params": {"kill_sessions": true}}));
        if write_frame(&mut stream, &stop).await.is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut stream)).await;
        }
        true
    });
    if !running {
        return;
    }
    // Windows: the daemon holds its lock file without sharing until it exits, after its final
    // save. Elsewhere (flock is not available here) a fixed grace period stands in.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = data_base().join(LEGACY_NAME).join("erkad.lock");
        for _ in 0..100 {
            if !lock.exists() || std::fs::OpenOptions::new().read(true).share_mode(0).open(&lock).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    #[cfg(not(windows))]
    std::thread::sleep(Duration::from_secs(3));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses the real OS credential store, so it only runs on request:
    /// `cargo test -p kelpie-proto -- --ignored`.
    #[test]
    #[ignore]
    fn legacy_secret_moves_to_the_current_service() {
        let (service, legacy) = (format!("kelpie-test-{}", std::process::id()), format!("erka-test-{}", std::process::id()));
        let entry = |s: &str| keyring::Entry::new(s, "ssh-password:h1").unwrap();
        entry(&legacy).set_password("s3cret").unwrap();

        assert_eq!(secret_get_moving(&service, &legacy, "ssh-password:h1").as_deref(), Some("s3cret"));
        assert_eq!(entry(&service).get_password().unwrap(), "s3cret");
        assert!(matches!(entry(&legacy).get_password(), Err(keyring::Error::NoEntry)));
        entry(&service).delete_credential().unwrap();
    }

    #[test]
    fn a_missing_secret_service_says_what_to_install() {
        let failure = || keyring::Error::PlatformFailure("org.freedesktop.secrets was not provided by any .service files".into());
        let msg = secret_store_error(failure());
        assert!(msg.contains("org.freedesktop.secrets was not provided"), "keeps the cause: {msg}");
        assert_eq!(msg.contains("GNOME Keyring"), cfg!(target_os = "linux"), "{msg}");
        assert_eq!(secret_store_error(keyring::Error::TooLong("user".into(), 255)), keyring::Error::TooLong("user".into(), 255).to_string());
    }

    #[test]
    fn the_data_folder_is_created_for_this_user_only() {
        let root = std::env::temp_dir().join(format!("kelpie-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let fresh = root.join("share").join("Kelpie");
        assert_eq!(ensure_private_dir(&fresh).unwrap(), None);
        assert!(fresh.is_dir());
        assert_eq!(ensure_private_dir(&fresh).unwrap(), None, "already there: fine");
        assert_eq!(ensure_private_dir(std::path::Path::new("")).unwrap(), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&fresh), 0o700, "a new folder");
            assert_eq!(mode(&root.join("share")), 0o700, "and the parents it had to make");
            let open = root.join("open");
            std::fs::create_dir_all(&open).unwrap();
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(ensure_private_dir(&open).unwrap(), None);
            assert_eq!(mode(&open), 0o700, "an existing folder of ours that others could read");
            // Someone else's folder is refused, with what to do about it (root owns every folder: nothing to show).
            // SAFETY: geteuid has no preconditions.
            if unsafe { libc::geteuid() } != 0 {
                let err = ensure_private_dir(std::path::Path::new("/")).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
                assert!(err.to_string().contains("KELPIE_DATA_DIR"), "{err}");
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn linux_data_folder_follows_xdg_data_home_else_local_share() {
        let base = std::env::temp_dir();
        let (xdg, home) = (base.join("xdg-data"), base.join("home-me"));
        let os = |p: &std::path::Path| Some(p.as_os_str().to_os_string());

        assert_eq!(xdg_data_home(os(&xdg), os(&home)), Some(xdg.clone()), "XDG_DATA_HOME set");
        let local_share = home.join(".local").join("share");
        assert_eq!(xdg_data_home(None, os(&home)), Some(local_share.clone()), "XDG_DATA_HOME unset");
        // Invalid per the XDG spec: ignored.
        assert_eq!(xdg_data_home(Some("".into()), os(&home)), Some(local_share.clone()), "empty");
        assert_eq!(xdg_data_home(Some("relative/data".into()), os(&home)), Some(local_share), "relative");
        assert_eq!(xdg_data_home(None, Some("relative-home".into())), None, "no usable folder at all");
        assert_eq!(xdg_data_home(None, None), None);
    }

    /// The real resolution on Linux, without touching the process environment of other tests.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_data_folder_is_named_kelpie_under_the_xdg_base() {
        let expected = xdg_data_home(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME")).unwrap().join("Kelpie");
        assert_eq!(data_base().join("Kelpie"), expected);
        if std::env::var_os("KELPIE_DATA_DIR").is_none() {
            assert_eq!(data_dir(), expected);
        }
        if std::env::var_os("KELPIE_ENDPOINT").is_none() {
            let Endpoint::Path(sock) = endpoint() else { panic!("a socket path on Unix") };
            assert_eq!(sock.parent(), Some(data_dir().as_path()));
        }
    }

    fn migration_root(name: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("kelpie-migrate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        (root.join("Erka"), root.join("Kelpie"), root)
    }

    fn write_all(dir: &std::path::Path, files: &[(&str, &str)]) {
        for (path, body) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
    }

    #[test]
    fn legacy_data_is_moved_once_and_program_files_stay() {
        let (legacy, dir, root) = migration_root("once");
        write_all(&legacy, &[
            ("app-state.json", "{}"),
            ("sessions.json", "[]"),
            ("snapshots/1.bin", "screen"),
            ("speech-models/base.bin", "model"),
            ("logs/erkad.log", "log"),
            ("erka.exe", "bin"),
            ("conpty.dll", "bin"),
            ("erkad.lock", ""),
            ("claude-hooks.json", "{}"),
        ]);
        // The new installer already created the folder with its own program files.
        write_all(&dir, &[("kelpie.exe", "new")]);
        let stops = std::cell::Cell::new(0);

        assert!(migrate_data(&legacy, &dir, &|| stops.set(stops.get() + 1)).unwrap());
        assert_eq!(stops.get(), 1, "the old daemon is stopped before moving");
        assert_eq!(std::fs::read_to_string(dir.join("snapshots/1.bin")).unwrap(), "screen");
        assert_eq!(std::fs::read_to_string(dir.join("speech-models/base.bin")).unwrap(), "model");
        assert!(dir.join("app-state.json").is_file() && dir.join("sessions.json").is_file());
        assert!(!legacy.join("app-state.json").exists() && !legacy.join("snapshots").exists(), "moved, not copied");
        for left in ["logs", "erka.exe", "conpty.dll", "erkad.lock", "claude-hooks.json"] {
            assert!(!dir.join(left).exists() && legacy.join(left).exists(), "{left} stays with the old install");
        }
        assert_eq!(std::fs::read_to_string(dir.join("kelpie.exe")).unwrap(), "new");
        assert!(dir.join(MIGRATED).exists() && !dir.join(MIGRATING).exists() && !dir.join("migrate.lock").exists());

        // Done once: a later start leaves both folders alone, even if the old app wrote again.
        write_all(&legacy, &[("app-state.json", "{\"changed\":true}")]);
        assert!(!migrate_data(&legacy, &dir, &|| stops.set(stops.get() + 1)).unwrap());
        assert_eq!(stops.get(), 1);
        assert_eq!(std::fs::read_to_string(dir.join("app-state.json")).unwrap(), "{}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn moved_state_points_at_the_new_folder_and_names() {
        let (legacy, dir, root) = migration_root("paths");
        let (old, new) = (legacy.to_string_lossy().to_string(), dir.to_string_lossy().to_string());
        let sep = std::path::MAIN_SEPARATOR;
        let state = serde_json::json!({ "settings": { "accounts": [{ "dir": format!("{old}{sep}accounts{sep}claude{sep}work") }] } });
        let sessions = serde_json::json!([{ "env": {
            "SSH_ASKPASS": format!("{old}{sep}erkad.exe"),
            "ERKA_ASKPASS": "host-1",
            "CLAUDE_CONFIG_DIR": format!("{old}{sep}accounts{sep}claude{sep}work"),
        }, "remote": { "config": format!("{}/ssh/config", old.replace('\\', "/")) } }]);
        write_all(&legacy, &[
            ("app-state.json", &state.to_string()),
            ("sessions.json", &sessions.to_string()),
            ("accounts/claude/work/.erka-account", ""),
        ]);

        assert!(migrate_data(&legacy, &dir, &|| {}).unwrap());
        let state: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("app-state.json")).unwrap()).unwrap();
        assert_eq!(state["settings"]["accounts"][0]["dir"], format!("{new}{sep}accounts{sep}claude{sep}work"));
        let sessions: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("sessions.json")).unwrap()).unwrap();
        let env = &sessions[0]["env"];
        assert_eq!(env["SSH_ASKPASS"], format!("{new}{sep}kelpied.exe"));
        assert_eq!(env["KELPIE_ASKPASS"], "host-1");
        assert!(env.get("ERKA_ASKPASS").is_none());
        assert_eq!(sessions[0]["remote"]["config"], format!("{}/ssh/config", new.replace('\\', "/")));
        assert!(dir.join("accounts/claude/work/.kelpie-account").is_file());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_interrupted_move_is_finished_on_the_next_start() {
        let (legacy, dir, root) = migration_root("resume");
        // A first run moved the state files and stopped before the rest (crash, killed app).
        write_all(&legacy, &[("ssh/hosts.json", "[]"), ("plugins/p/kelpie-plugin.json", "{}")]);
        write_all(&dir, &[("app-state.json", "{}"), ("sessions.json", "[]"), (MIGRATING, "")]);

        assert!(migrate_data(&legacy, &dir, &|| {}).unwrap());
        assert!(dir.join("ssh/hosts.json").is_file() && dir.join("plugins/p/kelpie-plugin.json").is_file());
        assert!(dir.join(MIGRATED).exists() && !dir.join(MIGRATING).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_fresh_kelpie_install_is_left_alone() {
        let (legacy, dir, root) = migration_root("fresh");
        write_all(&dir, &[("app-state.json", "{\"mine\":1}")]);
        assert!(!migrate_data(&legacy, &dir, &|| panic!("nothing to stop")).unwrap());
        // Legacy data next to Kelpie state that was never migrated is not merged into it.
        write_all(&legacy, &[("app-state.json", "{}")]);
        assert!(!migrate_data(&legacy, &dir, &|| panic!("nothing to stop")).unwrap());
        assert_eq!(std::fs::read_to_string(dir.join("app-state.json")).unwrap(), "{\"mine\":1}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn slash_paths_get_the_new_folder_and_binary_names() {
        let (legacy, dir) = (std::path::Path::new("/h/Erka"), std::path::Path::new("/h/Kelpie"));
        let out = rewrite_legacy_refs(r#"{"askpass":"/h/Erka/erkad.exe","home":"/h/Erka/accounts/a"}"#, legacy, dir);
        assert_eq!(out, r#"{"askpass":"/h/Kelpie/kelpied.exe","home":"/h/Kelpie/accounts/a"}"#);
    }

    #[test]
    fn replace_ignore_case_keeps_other_text() {
        assert_eq!(replace_ignore_case("A c:\\X\\erka b C:\\x\\ERKA", "c:\\x\\erka", "D:\\K"), "A D:\\K b D:\\K");
        assert_eq!(replace_ignore_case("héllo Erka", "erka", "Kelpie"), "héllo Kelpie");
    }

    #[tokio::test]
    async fn roundtrip_all_kinds() {
        let frames = vec![
            Frame::Json(br#"{"id":1}"#.to_vec()),
            Frame::Output { handle: 7, seq: 1 << 40, data: b"\x1b[31mhi".to_vec() },
            Frame::Input { handle: 3, data: vec![] },
        ];
        let mut buf = Vec::new();
        for f in &frames {
            write_frame(&mut buf, f).await.unwrap();
        }
        let mut cursor = std::io::Cursor::new(buf);
        for f in &frames {
            assert_eq!(read_frame(&mut cursor).await.unwrap().as_ref(), Some(f));
        }
        assert!(read_frame(&mut cursor).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_oversized_length() {
        let mut bytes = ((MAX_FRAME_LEN + 2) as u32).to_le_bytes().to_vec();
        bytes.push(KIND_JSON);
        let mut cursor = std::io::Cursor::new(bytes);
        assert!(read_frame(&mut cursor).await.is_err());
    }
}

pub mod transport {
    //! Local-socket helpers shared by the daemon (bind) and clients (connect).
    use std::io;

    use interprocess::local_socket::tokio::{prelude::*, Listener, Stream};
    use interprocess::local_socket::{GenericFilePath, GenericNamespaced, ListenerOptions, Name};

    use super::Endpoint;

    fn name(endpoint: &Endpoint) -> io::Result<Name<'static>> {
        match endpoint {
            Endpoint::Namespaced(n) => n.clone().to_ns_name::<GenericNamespaced>(),
            Endpoint::Path(p) => p.clone().to_fs_name::<GenericFilePath>(),
        }
    }

    pub async fn connect(endpoint: &Endpoint) -> io::Result<Stream> {
        Stream::connect(name(endpoint)?).await
    }

    /// Binds the daemon endpoint. Callers must hold the single-instance lock first, which is
    /// what makes overwriting a stale Unix socket file safe.
    pub fn bind(endpoint: &Endpoint) -> io::Result<Listener> {
        if let Endpoint::Path(p) = endpoint {
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let _ = std::fs::remove_file(p);
        }
        let opts = ListenerOptions::new().name(name(endpoint)?);
        #[cfg(windows)]
        let opts = {
            use interprocess::os::windows::local_socket::ListenerOptionsExt;
            use interprocess::os::windows::security_descriptor::SecurityDescriptor;
            // Protected DACL: only SYSTEM and the pipe owner (the current user). The default
            // named-pipe DACL would let every local account open it for reading.
            let sddl = widestring::U16CString::from_str("D:P(A;;GA;;;SY)(A;;GA;;;OW)")
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
            opts.security_descriptor(SecurityDescriptor::deserialize(&sddl)?)
        };
        let listener = opts.create_tokio()?;
        #[cfg(unix)]
        if let Endpoint::Path(p) = endpoint {
            use std::os::unix::fs::PermissionsExt;
            // Owner-only, like the Windows DACL above.
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(listener)
    }
}
