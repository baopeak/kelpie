//! Ways to hand a session's agent a message without touching its prompt line (`Daemon::deliver_mail`): the person's draft, and
//! the place they scrolled to, stay as they are.
//!
//! - Claude Code: its `asyncRewake` hook (`kelpied hook claude-mail`) waits at the daemon (`sub.mail_wait`) and wakes the
//!   session with what it prints. Nothing of it is here but the list of those that wait ([`Silent`]).
//! - Codex: `codex queue --thread <conversation> --message <text>`.
//! - Antigravity: `agy agentapi send-message`, through the local server the session's own process announces in
//!   `~/.gemini/antigravity-cli/daemon/cli_*.json` (its port and a token, which is passed on and never logged).
//!
//! The text of a message to Codex or Antigravity is an argument of a short-lived process (neither command reads it from
//! elsewhere); secrets are masked before it gets here (`subs::clean_text`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use kelpie_proto::command::NoWindow;
use serde_json::{json, Value};

use crate::session::{json_out, ClientTx};
use crate::subs::Delivery;

/// How long the agent's own command may take.
const SEND_TIMEOUT: Duration = Duration::from_secs(20);
/// After a command failed, its session gets its mail typed for this long before the command is tried again.
const RETRY_AFTER: Duration = Duration::from_secs(300);
/// A Claude session that was just woken has a new waiter within moments: its mail is not typed meanwhile.
const REWAIT: Duration = Duration::from_secs(20);

/// A hook is answered at the earliest after it has waited this long. Claude takes hooks that wake it and end at once, several
/// in a row, for a loop, and leaves the next message in its queue (measured on 2.1.358: hooks of 1 s count, of 2 s do not). What
/// arrives meanwhile goes in the same message.
const MIN_WAIT: Duration = Duration::from_secs(5);
/// A woken Claude announces its turn within this time, or the mail stays and is tried again.
const TAKEN_WITHIN: Duration = Duration::from_secs(15);

struct Waiter {
    tx: ClientTx,
    id: Value,
    since: Instant,
}

/// Mail handed to a Claude session that has not begun a turn with it yet.
struct Handed {
    mail: Delivery,
    at: Instant,
    /// The session's count of turns before.
    turn: u64,
}

/// What became of mail handed to a Claude session.
pub enum Taken {
    /// Nothing was handed over lately.
    Nothing,
    /// Too early to say.
    Pending,
    /// A turn began: this mail is delivered.
    Yes(Delivery),
    /// None began in time.
    No,
}

/// What the daemon knows of the sessions' silent channels.
pub struct Silent {
    /// Claude sessions whose mail hook waits: the connection and the request to answer.
    waiters: HashMap<String, Waiter>,
    handed: HashMap<String, Handed>,
    /// When a waiter last took mail.
    woken: HashMap<String, Instant>,
    /// [`MIN_WAIT`], shorter in tests.
    pub min_wait: Duration,
    /// Sessions a command is sending to right now.
    sending: HashSet<String>,
    /// Sessions whose command failed, and when.
    failed: HashMap<String, Instant>,
}

impl Default for Silent {
    fn default() -> Self {
        Silent { waiters: HashMap::new(), handed: HashMap::new(), woken: HashMap::new(), min_wait: MIN_WAIT, sending: HashSet::new(), failed: HashMap::new() }
    }
}

fn answer(tx: &ClientTx, id: &Value, result: Value) -> bool {
    !tx.is_closed() && tx.send(json_out(&json!({"id": id, "result": result}))).is_ok()
}

impl Silent {
    /// A session's hook waits for mail. The one that waited before (an earlier turn's) is let go.
    pub fn wait(&mut self, session: &str, tx: ClientTx, id: Value) {
        if let Some(old) = self.waiters.insert(session.to_string(), Waiter { tx, id, since: Instant::now() }) {
            answer(&old.tx, &old.id, json!({}));
        }
    }

    /// Hands the mail to the session's waiting hook, if that has waited long enough. `turn`: its count of turns now, which says
    /// later whether it took it ([`Self::taken`]).
    pub fn wake(&mut self, session: &str, mail: &Delivery, turn: u64, now: Instant) {
        if self.waiters.get(session).is_none_or(|w| now.duration_since(w.since) < self.min_wait) {
            return;
        }
        let Some(w) = self.waiters.remove(session) else { return };
        if answer(&w.tx, &w.id, json!({"text": mail.text})) {
            self.woken.insert(session.to_string(), now);
            self.handed.insert(session.to_string(), Handed { mail: Delivery { text: String::new(), ids: mail.ids.clone(), ..*mail }, at: now, turn });
        }
    }

    /// Whether the mail last handed to `session`, whose count of turns is `turn` now, began one.
    pub fn taken(&mut self, session: &str, turn: u64, now: Instant) -> Taken {
        match self.handed.get(session) {
            None => Taken::Nothing,
            Some(h) if turn == h.turn && now.duration_since(h.at) < TAKEN_WITHIN => Taken::Pending,
            Some(h) if turn == h.turn => {
                self.handed.remove(session);
                Taken::No
            }
            Some(_) => self.handed.remove(session).map_or(Taken::Nothing, |h| Taken::Yes(h.mail)),
        }
    }

    pub fn has_waiter(&self, session: &str) -> bool {
        self.waiters.get(session).is_some_and(|w| !w.tx.is_closed())
    }

    /// It was woken a moment ago and its next hook is on its way.
    pub fn just_woken(&self, session: &str, now: Instant) -> bool {
        self.woken.get(session).is_some_and(|t| now.duration_since(*t) < REWAIT)
    }

    /// The sessions whose hooks wait.
    pub fn waiting(&self) -> Vec<String> {
        self.waiters.keys().cloned().collect()
    }

    /// Lets go of the hooks of sessions that are gone.
    pub fn sweep(&mut self, gone: &[String]) {
        self.waiters.retain(|session, w| {
            let keep = !w.tx.is_closed() && !gone.contains(session);
            if !keep {
                answer(&w.tx, &w.id, json!({}));
            }
            keep
        });
    }

    pub fn is_sending(&self, session: &str) -> bool {
        self.sending.contains(session)
    }

    /// A command may be tried for `session`: none runs, and none failed lately.
    pub fn may_send(&self, session: &str, now: Instant) -> bool {
        !self.sending.contains(session) && self.failed.get(session).is_none_or(|t| now.duration_since(*t) >= RETRY_AFTER)
    }

    pub fn sending(&mut self, session: &str) {
        self.sending.insert(session.to_string());
    }

    pub fn sent(&mut self, session: &str, ok: bool, now: Instant) {
        self.sending.remove(session);
        if ok {
            self.failed.remove(session);
        } else {
            self.failed.insert(session.to_string(), now);
        }
    }

    pub fn forget(&mut self, session: &str) {
        if let Some(w) = self.waiters.remove(session) {
            answer(&w.tx, &w.id, json!({}));
        }
        self.handed.remove(session);
        self.woken.remove(session);
        self.failed.remove(session);
    }
}

/// A message on its way to an agent that has a command for it.
pub struct Send {
    pub kind: String,
    /// The agent's own conversation id.
    pub conversation: String,
    pub text: String,
    /// The session's own variables (its account's folder among them) and where it runs.
    pub env: BTreeMap<String, String>,
    pub cwd: String,
    /// The processes of the session, to find the Antigravity server that is its own.
    pub pids: Vec<u32>,
}

/// Agents [`send`] knows a command for.
pub fn has_command(kind: &str) -> bool {
    matches!(kind, "codex" | "agy")
}

/// Hands the message over. Blocks for as long as the command takes.
pub fn send(m: &Send) -> Result<()> {
    ensure!(!m.conversation.starts_with('-') && !m.text.starts_with('-'), "not a plain argument");
    let (argv, extra) = match m.kind.as_str() {
        "codex" => (codex_argv(&m.conversation, &m.text), Vec::new()),
        "agy" => {
            let server = agy_server(&agy_dir(&m.env).context("no home folder")?, &m.pids).context("the session's Antigravity server was not found")?;
            (agy_argv(&m.conversation, &m.text), agy_env(&server, &m.conversation))
        }
        other => bail!("{other} has no message command"),
    };
    let argv = crate::agents::background_command(argv)?;
    run(&argv, m, extra)
}

fn codex_argv(thread: &str, text: &str) -> Vec<String> {
    ["codex", "queue", "--thread", thread, "--message", text].map(str::to_string).to_vec()
}

fn agy_argv(conversation: &str, text: &str) -> Vec<String> {
    ["agy", "agentapi", "send-message", "--title=Kelpie", conversation, text].map(str::to_string).to_vec()
}

/// The local server of one Antigravity process.
#[derive(Debug, PartialEq)]
struct AgyServer {
    port: u64,
    token: String,
}

fn agy_dir(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let home = env.get("GEMINI_CLI_HOME").cloned().or_else(|| std::env::var("GEMINI_CLI_HOME").ok()).filter(|h| !h.is_empty()).map(PathBuf::from).or_else(dirs::home_dir)?;
    Some(home.join(".gemini").join("antigravity-cli").join("daemon"))
}

/// The server announced by one of `pids` (files of processes that ended stay behind, so the process has to match).
fn agy_server(dir: &Path, pids: &[u32]) -> Option<AgyServer> {
    std::fs::read_dir(dir).ok()?.flatten().filter(|f| f.file_name().to_string_lossy().starts_with("cli_")).find_map(|f| {
        let v: Value = serde_json::from_slice(&std::fs::read(f.path()).ok()?).ok()?;
        let pid = u32::try_from(v.get("pid")?.as_u64()?).ok()?;
        pids.contains(&pid).then_some(())?;
        Some(AgyServer { port: v.get("httpPort")?.as_u64()?, token: v.get("csrfToken")?.as_str()?.to_string() })
    })
}

fn agy_env(server: &AgyServer, conversation: &str) -> Vec<(String, String)> {
    vec![
        ("ANTIGRAVITY_LS_ADDRESS".into(), format!("http://127.0.0.1:{}", server.port)),
        ("ANTIGRAVITY_CSRF_TOKEN".into(), server.token.clone()),
        ("ANTIGRAVITY_CONVERSATION_ID".into(), conversation.to_string()),
    ]
}

/// Runs the command without a window or a terminal. Its output may quote the message, so an error says only how it ended.
fn run(argv: &[String], m: &Send, extra: Vec<(String, String)>) -> Result<()> {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).envs(&m.env).envs(extra).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).no_window();
    if Path::new(&m.cwd).is_dir() {
        cmd.current_dir(&m.cwd);
    }
    let mut child = cmd.spawn().context("could not start the agent's message command")?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "the agent's message command ended with {status}");
            return Ok(());
        }
        if started.elapsed() >= SEND_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the agent's message command took too long");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_antigravity_server_is_the_one_of_the_sessions_own_process() {
        let dir = std::env::temp_dir().join(format!("kelpie-agy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |n: u32, pid: u32| std::fs::write(dir.join(format!("cli_{n}.json")), json!({"pid": pid, "httpPort": 5000 + n, "httpsPort": 1, "csrfToken": format!("t{n}")}).to_string()).unwrap();
        file(1, 11);
        file(2, 22);
        std::fs::write(dir.join("cli_3.json"), "not json").unwrap();
        assert_eq!(agy_server(&dir, &[7, 22]), Some(AgyServer { port: 5002, token: "t2".into() }));
        assert_eq!(agy_server(&dir, &[33]), None, "another window's server is never used");
        assert_eq!(agy_server(&dir.join("none"), &[11]), None);
        let env = agy_env(&AgyServer { port: 5002, token: "t2".into() }, "conv");
        assert_eq!(env[0].1, "http://127.0.0.1:5002");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_message_is_one_argument_and_never_an_option() {
        assert_eq!(codex_argv("id", "a b\nc"), ["codex", "queue", "--thread", "id", "--message", "a b\nc"]);
        assert_eq!(agy_argv("id", "a b")[4..], ["id", "a b"]);
        let m = Send { kind: "codex".into(), conversation: "--resume".into(), text: "x".into(), env: BTreeMap::new(), cwd: String::new(), pids: vec![] };
        assert!(send(&m).is_err());
    }

    #[test]
    fn mail_a_session_did_not_take_is_tried_again() {
        let (mut s, t0) = (Silent { min_wait: Duration::ZERO, ..Default::default() }, Instant::now());
        let mail = Delivery { text: "x".into(), ids: vec![4], count: 1, dropped: 0 };
        let (tx, _rx) = crate::session::client_channel();
        s.wait("a", tx, json!(1));
        s.wake("a", &mail, 7, t0);
        assert!(matches!(s.taken("a", 7, t0 + Duration::from_secs(5)), Taken::Pending));
        assert!(matches!(s.taken("a", 7, t0 + TAKEN_WITHIN), Taken::No), "no turn began");
        assert!(matches!(s.taken("a", 8, t0 + TAKEN_WITHIN), Taken::Nothing), "and that is said once");
        let (tx, _rx) = crate::session::client_channel();
        s.wait("a", tx, json!(2));
        s.wake("a", &mail, 8, t0);
        assert!(matches!(s.taken("a", 9, t0), Taken::Yes(m) if m.ids == [4]));
    }

    #[test]
    fn a_failed_command_is_not_tried_again_for_a_while() {
        let (mut s, t0) = (Silent::default(), Instant::now());
        assert!(s.may_send("a", t0));
        s.sending("a");
        assert!(!s.may_send("a", t0) && s.is_sending("a"));
        s.sent("a", false, t0);
        assert!(!s.may_send("a", t0 + Duration::from_secs(10)));
        assert!(s.may_send("a", t0 + RETRY_AFTER));
    }
}
