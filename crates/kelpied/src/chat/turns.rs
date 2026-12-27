//! What the daemon knows of each agent's wire dialect so that it can write a plain-text turn itself
//! (a phone's message, or a desktop message whose builder is gone): the conversation ids the
//! agent printed, the three user-turn builders, the interrupt builders, and the detection of turn
//! and interrupt lines written by someone else. Rich turns (pictures, skills, picks, client-side
//! commands) stay with the desktop adapters, which build them at dequeue.
//!
//! `turn-fixtures.json` holds one line per builder; a cargo test checks it against the builders
//! here and a vitest test checks the TypeScript adapters against it, so the two cannot drift.

use serde_json::{json, Value};

/// The agent's protocol, from the session's kind as `mode-switch.ts` picks the adapter: Claude and
/// Codex have their own, every other chat agent speaks ACP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Claude,
    Codex,
    Acp,
}

impl Dialect {
    pub fn of(kind: &str) -> Dialect {
        match kind {
            "claude" => Dialect::Claude,
            "codex" => Dialect::Codex,
            _ => Dialect::Acp,
        }
    }
}

/// The ids a turn or an interrupt is addressed with, as the agent last printed them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conversation {
    /// Codex thread.
    pub thread: Option<String>,
    /// ACP session.
    pub session: Option<String>,
    /// Codex turn in progress.
    pub turn: Option<String>,
    /// The ACP session a `session/load` asked for: its answer carries no id of its own.
    loading: Option<String>,
    /// The Codex thread's sandbox as it was reported (network access, extra writable roots).
    sandbox: Option<Value>,
    /// Codex: what a phone chose (`pick`), sent with the next turn; Codex keeps it for the thread from then on.
    picks: serde_json::Map<String, Value>,
}

/// The setting `setting` of a chat as one line to its agent, as the window's adapters write it (`setSetting`); the ids are the window's too, which
/// read a value back out of some. `legacy`: an ACP agent from before config options. `None`: there is no such setting, or no conversation yet.
pub fn setting_line(dialect: Dialect, conv: &Conversation, setting: &str, value: &str, legacy: bool, n: u64) -> Option<Value> {
    let named = |s: &str, max: usize| !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control);
    if !named(setting, 60) || !named(value, 200) {
        return None;
    }
    if dialect == Dialect::Acp {
        let session = conv.session.as_deref()?;
        let (id, method, params) = match (legacy, setting) {
            (false, _) => (format!("kelpie-config-d{n}"), "session/set_config_option", json!({"sessionId": session, "configId": setting, "value": value})),
            (true, "mode") => (format!("kelpie-config-mode:d{n}:{value}"), "session/set_mode", json!({"sessionId": session, "modeId": value})),
            (true, "model") => (format!("kelpie-config-model:d{n}:{value}"), "session/set_model", json!({"sessionId": session, "modelId": value})),
            _ => return None,
        };
        return Some(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
    }
    let plain = value.chars().all(|c| c.is_ascii_alphanumeric() || "-_.[]/@:".contains(c));
    if dialect != Dialect::Claude || !plain {
        return None;
    }
    let (id, request) = match setting {
        "model" => (format!("kelpie-req-d{n}"), json!({"subtype": "set_model", "model": value})),
        "effort" if !value.contains(':') => (format!("kelpie-effort:{value}:d{n}"), json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": value}})),
        "mode" if ["default", "acceptEdits", "plan", "auto", "bypassPermissions"].contains(&value) => (format!("kelpie-mode:{value}:d{n}"), json!({"subtype": "set_permission_mode", "mode": value})),
        _ => return None,
    };
    Some(json!({"type": "control_request", "request_id": id, "request": request}))
}

impl Conversation {
    /// Codex takes a model, an effort or a mode with a turn (`codex-adapter.ts`, `overrides`): kept until the next one. False: no such setting.
    /// `effort`: the one a new model starts with, since Codex would go on with the last, which the model may not have.
    pub fn pick(&mut self, setting: &str, value: &str, effort: Option<&str>) -> bool {
        let plain = |v: &str| !v.is_empty() && v.len() <= 120 && v.chars().all(|c| c.is_ascii_alphanumeric() || "-_.[]/@:".contains(c));
        if !plain(value) {
            return false;
        }
        match setting {
            "model" => {
                self.picks.insert("model".into(), json!(value));
                self.picks.remove("effort");
                if let Some(e) = effort.filter(|e| plain(e)) {
                    self.picks.insert("effort".into(), json!(e));
                }
            }
            "effort" => {
                self.picks.insert("effort".into(), json!(value));
            }
            "mode" => {
                let (approval, kind) = match value {
                    "read-only" => ("on-request", "readOnly"),
                    "auto" => ("on-request", "workspaceWrite"),
                    "full-access" => ("never", "dangerFullAccess"),
                    _ => return false,
                };
                let own = self.sandbox.clone().filter(|s| s["type"] == kind);
                self.picks.insert("approvalPolicy".into(), json!(approval));
                self.picks.insert("sandboxPolicy".into(), own.unwrap_or_else(|| json!({"type": kind})));
            }
            _ => return false,
        }
        true
    }
}

impl Conversation {
    /// Learns from a line the agent printed.
    pub fn learn_agent_line(&mut self, dialect: Dialect, v: &Value) {
        match dialect {
            Dialect::Claude => {}
            Dialect::Codex => {
                if v.get("id").and_then(Value::as_str).is_some_and(|id| id.starts_with("kelpie-thread")) {
                    if let Some(id) = v.pointer("/result/thread/id").and_then(Value::as_str) {
                        self.thread = Some(id.to_string());
                        self.turn = None;
                        self.sandbox = v.pointer("/result/sandbox").cloned().or(self.sandbox.take());
                    }
                }
                match v.get("method").and_then(Value::as_str) {
                    Some("thread/started") => {
                        if let Some(id) = v.pointer("/params/thread/id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            self.thread = Some(id.to_string());
                        }
                    }
                    Some("turn/started") => {
                        let id = v.pointer("/params/turn/id").or_else(|| v.pointer("/params/turnId")).and_then(Value::as_str);
                        self.turn = id.map(str::to_string);
                    }
                    Some("turn/completed") => self.turn = None,
                    _ => {}
                }
            }
            Dialect::Acp => {
                if v.get("id").and_then(Value::as_str).is_some_and(|id| id.starts_with("kelpie-session")) && v.get("result").is_some() {
                    let id = v.pointer("/result/sessionId").and_then(Value::as_str).map(str::to_string).or_else(|| self.loading.take());
                    if id.is_some() {
                        self.session = id;
                    }
                }
            }
        }
    }

    /// Learns from a line written to the agent (by the desktop, or by this daemon): a request that
    /// opens another conversation makes the old id wrong until the answer comes.
    pub fn learn_written(&mut self, dialect: Dialect, v: &Value) {
        if dialect == Dialect::Codex && v["method"] == "turn/start" {
            // Whoever built it: this daemon with the picks, or the window, which heard of them from the log (`kelpie_setting`).
            self.picks.clear();
        }
        match (dialect, v.get("method").and_then(Value::as_str)) {
            (Dialect::Codex, Some("thread/start" | "thread/resume")) => {
                self.thread = None;
                self.turn = None;
            }
            (Dialect::Codex, Some("turn/start")) if self.thread.is_none() => {
                self.thread = v.pointer("/params/threadId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            }
            (Dialect::Acp, Some("session/new")) => {
                self.session = None;
                self.loading = None;
            }
            (Dialect::Acp, Some("session/load")) => {
                self.session = None;
                self.loading = v.pointer("/params/sessionId").and_then(Value::as_str).map(str::to_string);
            }
            (Dialect::Acp, Some("session/prompt")) if self.session.is_none() => {
                self.session = v.pointer("/params/sessionId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            }
            _ => {}
        }
    }

    /// Whether a turn can be addressed to the agent: Codex and ACP need the conversation.
    pub fn ready(&self, dialect: Dialect) -> bool {
        match dialect {
            Dialect::Claude => true,
            Dialect::Codex => self.thread.is_some(),
            Dialect::Acp => self.session.is_some(),
        }
    }
}

/// The line that starts a turn with `text` (plain text, no pictures; for Codex with what a phone picked). `n` and `ms`
/// make the request id unique; `None` when the conversation is not known yet.
pub fn user_turn(dialect: Dialect, conv: &Conversation, text: &str, n: u64, ms: u64) -> Option<String> {
    let line = match dialect {
        Dialect::Claude => json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}}),
        Dialect::Codex => {
            let mut params = json!({"threadId": conv.thread.as_deref()?, "input": [{"type": "text", "text": text, "text_elements": []}]});
            params.as_object_mut()?.extend(conv.picks.clone());
            json!({"id": format!("kelpie-turn-d{n}-{ms}"), "method": "turn/start", "params": params})
        }
        Dialect::Acp => json!({
            "jsonrpc": "2.0", "id": format!("kelpie-prompt-d{n}-{ms}"), "method": "session/prompt",
            "params": {"sessionId": conv.session.as_deref()?, "prompt": [{"type": "text", "text": text}]},
        }),
    };
    Some(line.to_string())
}

/// The line that stops the turn in progress; `None` when there is nothing to address it to (Codex
/// needs the turn's id: before it started there is nothing to stop).
pub fn interrupt(dialect: Dialect, conv: &Conversation, n: u64) -> Option<String> {
    let line = match dialect {
        Dialect::Claude => json!({"type": "control_request", "request_id": format!("kelpie-interrupt-d{n}"), "request": {"subtype": "interrupt"}}),
        Dialect::Codex => json!({
            "id": format!("kelpie-int-d{n}"), "method": "turn/interrupt",
            "params": {"threadId": conv.thread.as_deref()?, "turnId": conv.turn.as_deref()?},
        }),
        Dialect::Acp => json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": conv.session.as_deref()?}}),
    };
    Some(line.to_string())
}

/// What a line written to the agent is, as far as the queue cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    /// Starts a turn; `req` is the id of its request, whose error answer ends the turn.
    Turn { req: Option<String> },
    Interrupt,
    Other,
}

pub fn written(dialect: Dialect, v: &Value) -> Written {
    let method = v.get("method").and_then(Value::as_str);
    let req = || v.get("id").and_then(super::id_key);
    match dialect {
        Dialect::Claude => match v.get("type").and_then(Value::as_str) {
            Some("user") => Written::Turn { req: None },
            Some("control_request") if v.pointer("/request/subtype").and_then(Value::as_str) == Some("interrupt") => Written::Interrupt,
            _ => Written::Other,
        },
        Dialect::Codex => match method {
            Some("turn/start" | "thread/compact/start" | "review/start") => Written::Turn { req: req() },
            Some("turn/interrupt") => Written::Interrupt,
            _ => Written::Other,
        },
        Dialect::Acp => match method {
            Some("session/prompt") => Written::Turn { req: req() },
            Some("session/cancel") => Written::Interrupt,
            _ => Written::Other,
        },
    }
}

/// Whether `text` is something the desktop's client runs itself instead of sending to the agent.
/// Codex: every `/command` and `!shell`. ACP: the commands that start another conversation.
pub fn needs_desktop(dialect: Dialect, text: &str) -> bool {
    // A byte-order mark is not whitespace to Rust, but the desktop's JS trims it: both sides agree.
    let text = text.trim().trim_start_matches('\u{feff}').trim_start();
    match dialect {
        Dialect::Claude => false,
        Dialect::Codex => text.starts_with('/') || text.starts_with('!'),
        Dialect::Acp => text.strip_prefix('/').is_some_and(|rest| {
            let mut parts = rest.splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("");
            matches!(name, "new" | "clear" | "reset") && parts.next().is_none_or(|args| args.trim().is_empty())
        }),
    }
}

/// Whether the desktop may leave `text` to the daemon when its own builder is gone: plain text.
pub fn plain(text: &str) -> bool {
    let text = text.trim_start();
    !text.starts_with('/') && !text.starts_with('!')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> Value {
        serde_json::from_str(include_str!("turn-fixtures.json")).unwrap()
    }

    /// The request ids carry a counter and a time: they are not part of the format.
    fn without_ids(mut v: Value) -> Value {
        if let Some(o) = v.as_object_mut() {
            for key in ["id", "request_id"] {
                if o.contains_key(key) {
                    o.insert(key.into(), json!("*"));
                }
            }
            if let Some(r) = o.get_mut("request").and_then(Value::as_object_mut) {
                r.remove("request_id");
            }
        }
        v
    }

    fn conv() -> Conversation {
        Conversation { thread: Some("T1".into()), session: Some("S1".into()), turn: Some("TURN1".into()), ..Conversation::default() }
    }

    #[test]
    fn the_builders_match_the_shared_fixture() {
        let f = fixtures();
        let conv = conv();
        for (name, dialect) in [("claude", Dialect::Claude), ("codex", Dialect::Codex), ("acp", Dialect::Acp)] {
            let turn: Value = serde_json::from_str(&user_turn(dialect, &conv, "hello", 1, 2).unwrap()).unwrap();
            assert_eq!(without_ids(turn), without_ids(f[name]["turn"].clone()), "{name} turn");
            let stop: Value = serde_json::from_str(&interrupt(dialect, &conv, 1).unwrap()).unwrap();
            assert_eq!(without_ids(stop), without_ids(f[name]["interrupt"].clone()), "{name} interrupt");
        }
    }

    #[test]
    fn what_the_builders_write_is_recognised_as_a_turn_or_an_interrupt() {
        let conv = conv();
        for dialect in [Dialect::Claude, Dialect::Codex, Dialect::Acp] {
            let turn: Value = serde_json::from_str(&user_turn(dialect, &conv, "hi", 3, 4).unwrap()).unwrap();
            assert!(matches!(written(dialect, &turn), Written::Turn { .. }), "{dialect:?}");
            let stop: Value = serde_json::from_str(&interrupt(dialect, &conv, 3).unwrap()).unwrap();
            assert_eq!(written(dialect, &stop), Written::Interrupt, "{dialect:?}");
        }
        let codex: Value = serde_json::from_str(&user_turn(Dialect::Codex, &conv, "hi", 3, 4).unwrap()).unwrap();
        assert_eq!(written(Dialect::Codex, &codex), Written::Turn { req: Some("s:kelpie-turn-d3-4".into()) });
        for line in [
            (Dialect::Claude, json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r"}})),
            (Dialect::Claude, json!({"type": "control_request", "request_id": "x", "request": {"subtype": "set_permission_mode"}})),
            (Dialect::Codex, json!({"id": "s", "method": "turn/steer", "params": {}})),
            (Dialect::Codex, json!({"id": "s", "method": "thread/shellCommand", "params": {}})),
            (Dialect::Acp, json!({"id": "s", "method": "session/set_config_option", "params": {}})),
        ] {
            assert_eq!(written(line.0, &line.1), Written::Other, "{}", line.1);
        }
        assert!(matches!(written(Dialect::Codex, &json!({"id": 4, "method": "review/start"})), Written::Turn { .. }));
        assert!(matches!(written(Dialect::Codex, &json!({"id": 4, "method": "thread/compact/start"})), Written::Turn { .. }));
    }

    #[test]
    fn nothing_is_built_without_the_conversation_it_is_addressed_to() {
        let none = Conversation::default();
        assert!(user_turn(Dialect::Claude, &none, "hi", 1, 1).is_some(), "Claude needs no id");
        assert!(user_turn(Dialect::Codex, &none, "hi", 1, 1).is_none());
        assert!(user_turn(Dialect::Acp, &none, "hi", 1, 1).is_none());
        assert!(!none.ready(Dialect::Codex) && !none.ready(Dialect::Acp) && none.ready(Dialect::Claude));
        // Codex stops a turn by its id: before one started there is nothing to stop.
        let thread_only = Conversation { thread: Some("T".into()), ..Default::default() };
        assert!(interrupt(Dialect::Codex, &thread_only, 1).is_none());
        assert!(interrupt(Dialect::Acp, &none, 1).is_none());
        assert!(interrupt(Dialect::Claude, &none, 1).is_some());
    }

    #[test]
    fn conversation_ids_come_from_the_handshake_answers() {
        let mut c = Conversation::default();
        c.learn_agent_line(Dialect::Codex, &json!({"id": "kelpie-thread", "result": {"thread": {"id": "T9"}}}));
        c.learn_agent_line(Dialect::Codex, &json!({"method": "turn/started", "params": {"turn": {"id": "U1"}}}));
        assert_eq!((c.thread.as_deref(), c.turn.as_deref()), (Some("T9"), Some("U1")));
        c.learn_agent_line(Dialect::Codex, &json!({"method": "turn/completed", "params": {"turn": {"id": "U1"}}}));
        assert_eq!(c.turn, None);
        // /new: the old thread is wrong from the request on, until the answer names the new one.
        c.learn_written(Dialect::Codex, &json!({"id": "kelpie-thread", "method": "thread/start", "params": {}}));
        assert!(!c.ready(Dialect::Codex));
        c.learn_agent_line(Dialect::Codex, &json!({"id": "kelpie-thread", "result": {"thread": {"id": "T10"}}}));
        assert_eq!(c.thread.as_deref(), Some("T10"));

        let mut a = Conversation::default();
        a.learn_written(Dialect::Acp, &json!({"id": "kelpie-session", "method": "session/load", "params": {"sessionId": "OLD"}}));
        a.learn_agent_line(Dialect::Acp, &json!({"id": "kelpie-session", "result": {}}));
        assert_eq!(a.session.as_deref(), Some("OLD"), "a load answers without an id");
        a.learn_written(Dialect::Acp, &json!({"id": "kelpie-session-new", "method": "session/new", "params": {}}));
        assert!(!a.ready(Dialect::Acp));
        a.learn_agent_line(Dialect::Acp, &json!({"id": "kelpie-session-new", "result": {"sessionId": "NEW"}}));
        assert_eq!(a.session.as_deref(), Some("NEW"));
        // Other answers name no conversation.
        a.learn_agent_line(Dialect::Acp, &json!({"id": "kelpie-config-3", "result": {"sessionId": "X"}}));
        assert_eq!(a.session.as_deref(), Some("NEW"));
    }

    #[test]
    fn commands_the_client_runs_stay_with_the_desktop() {
        for text in ["/compact", "/review now", "/new", "!ls -la", "  /model x"] {
            assert!(needs_desktop(Dialect::Codex, text), "{text}");
        }
        assert!(!needs_desktop(Dialect::Codex, "fix the bug in a/b"));
        for text in ["/new", "/clear", "/reset", " /new  "] {
            assert!(needs_desktop(Dialect::Acp, text), "{text}");
        }
        for text in ["/new project", "/help", "new", "/newer"] {
            assert!(!needs_desktop(Dialect::Acp, text), "{text}");
        }
        assert!(!needs_desktop(Dialect::Claude, "/compact"), "the Claude CLI runs its own commands");
        assert!(plain("hello") && !plain("/x") && !plain("  !x"));
    }

    #[test]
    fn a_setting_is_one_line_of_the_windows_own_kind() {
        let conv = Conversation { session: Some("s1".into()), ..Conversation::default() };
        let line = |d, s, v, legacy| setting_line(d, &conv, s, v, legacy, 3);
        let claude = |s, v| line(Dialect::Claude, s, v, false).map(|l| (l["request_id"].as_str().unwrap().to_string(), l["request"].clone()));
        assert_eq!(claude("mode", "plan"), Some(("kelpie-mode:plan:d3".into(), json!({"subtype": "set_permission_mode", "mode": "plan"}))));
        assert_eq!(claude("effort", "high"), Some(("kelpie-effort:high:d3".into(), json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": "high"}}))));
        assert_eq!(claude("model", "opus[1m]"), Some(("kelpie-req-d3".into(), json!({"subtype": "set_model", "model": "opus[1m]"}))));
        for (s, v) in [("mode", "dontAsk"), ("model", ""), ("model", "a\nb"), ("effort", "a:b"), ("hooks", "x")] {
            assert!(claude(s, v).is_none(), "{s} {v:?}");
        }
        let acp = line(Dialect::Acp, "thought_level", "very high", false).unwrap();
        assert_eq!((acp["method"].as_str(), &acp["params"]), (Some("session/set_config_option"), &json!({"sessionId": "s1", "configId": "thought_level", "value": "very high"})));
        assert_eq!(line(Dialect::Acp, "mode", "plan", true).unwrap()["params"], json!({"sessionId": "s1", "modeId": "plan"}));
        assert!(line(Dialect::Acp, "other", "x", true).is_none() && line(Dialect::Acp, "a", "b\n{}", false).is_none());
        assert!(setting_line(Dialect::Acp, &Conversation::default(), "mode", "plan", false, 1).is_none(), "no session yet");
    }

    #[test]
    fn codex_gets_what_was_picked_with_the_next_turn_and_only_that_one() {
        let mut conv = Conversation::default();
        conv.learn_agent_line(Dialect::Codex, &json!({"id": "kelpie-thread", "result": {"thread": {"id": "t"}, "sandbox": {"type": "workspaceWrite", "networkAccess": true}}}));
        assert!(conv.pick("model", "gpt-x", Some("medium")) && conv.pick("mode", "auto", None));
        assert!(!conv.pick("mode", "root", None) && !conv.pick("hooks", "x", None) && !conv.pick("model", "a b", None));
        let turn: Value = serde_json::from_str(&user_turn(Dialect::Codex, &conv, "hi", 1, 2).unwrap()).unwrap();
        let p = &turn["params"];
        assert_eq!((p["model"].as_str(), p["effort"].as_str(), p["approvalPolicy"].as_str()), (Some("gpt-x"), Some("medium"), Some("on-request")));
        assert_eq!(p["sandboxPolicy"], json!({"type": "workspaceWrite", "networkAccess": true}), "the thread's own sandbox is kept");
        conv.learn_written(Dialect::Codex, &turn);
        let next: Value = serde_json::from_str(&user_turn(Dialect::Codex, &conv, "hi", 1, 2).unwrap()).unwrap();
        assert!(next["params"].get("model").is_none());
    }
}
