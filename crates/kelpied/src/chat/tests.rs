/// A phone's answer, as the connection of the device "Phone" makes it.
fn answer(c: &ChatSession, request_id: &Value, line: &str) -> Result<(), NotAnswered> {
    c.answer(request_id, line, By { id: "phone".into(), name: "Phone".into() })
}

use super::*;

#[test]
fn classifies_dialects() {
    assert_eq!(classify(r#"{"type":"result","subtype":"success"}"#), Some(Status::Idle));
    assert_eq!(
        classify(r#"{"type":"control_request","request_id":"1","request":{"subtype":"can_use_tool"}}"#),
        Some(Status::Waiting)
    );
    assert_eq!(classify(r#"{"method":"turn/completed","params":{}}"#), Some(Status::Idle));
    assert_eq!(classify(r#"{"method":"item/commandExecution/requestApproval","id":3}"#), Some(Status::Waiting));
    assert_eq!(classify(r#"{"id":4,"result":{"stopReason":"end_turn"}}"#), Some(Status::Idle));
    assert_eq!(classify("not json"), None);
}

#[test]
fn acp_updates_mean_work_only_for_the_turns_content() {
    let update = |kind: &str| classify(&format!(r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s","update":{{"sessionUpdate":"{kind}"}}}}}}"#));
    for kind in ["agent_message_chunk", "agent_thought_chunk", "tool_call", "tool_call_update"] {
        assert_eq!(update(kind), Some(Status::Working), "{kind}");
    }
    // These arrive between turns too (a usage update right after the stop reason): no change.
    for kind in ["usage_update", "session_info_update", "plan", "available_commands_update", "current_mode_update", "config_option_update", "user_message_chunk", "something_new"] {
        assert_eq!(update(kind), None, "{kind}");
    }
    assert_eq!(classify(r#"{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{}}"#), Some(Status::Waiting));
    assert_eq!(classify(r#"{"jsonrpc":"2.0","id":8,"method":"elicitation/create","params":{}}"#), Some(Status::Waiting));
    // A resumed conversation: its replay ends with the answer to session/load.
    assert_eq!(classify(r#"{"jsonrpc":"2.0","id":"kelpie-session","result":{"sessionId":"s"}}"#), Some(Status::Idle));
    assert_eq!(classify(r#"{"jsonrpc":"2.0","id":"kelpie-session-new","result":{}}"#), Some(Status::Idle));
    assert_eq!(classify(r#"{"jsonrpc":"2.0","id":"kelpie-config-3","result":{}}"#), None);
}

#[test]
fn acp_titles_name_the_session() {
    let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"session_info_update","title":" Fix the login bug "}}}"#;
    assert_eq!(conversation_title(line).as_deref(), Some("Fix the login bug"));
    assert_eq!(conversation_title(r#"{"method":"session/update","params":{"update":{"sessionUpdate":"session_info_update","title":""}}}"#), None);
    assert_eq!(conversation_title(r#"{"method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"text":"session_info_update"}}}}"#), None);
}

#[test]
fn a_claude_runs_init_names_the_sessions_model() {
    let init = |model: Value| json!({"type": "system", "subtype": "init", "session_id": "s", "model": model}).to_string();
    assert_eq!(claude_run_model(&init(json!(" claude-opus-5-5 "))).as_deref(), Some("claude-opus-5-5"));
    assert_eq!(claude_run_model(&init(json!("<synthetic>"))), None);
    assert_eq!(claude_run_model(&init(json!(""))), None);
    assert_eq!(claude_run_model(r#"{"type":"system","subtype":"status","model":"x","note":"init"}"#), None);
    assert_eq!(claude_run_model(r#"{"type":"assistant","message":{"content":[{"text":"\"init\""}]},"model":"x"}"#), None);

    let (c, _stdin) = chat();
    assert_eq!(c.info().spec.model, None);
    c.ingest_line(init(json!("claude-opus-5-5")));
    assert_eq!(c.info().spec.model.as_deref(), Some("claude-opus-5-5"));
    // A model switched during the conversation shows with the next run.
    c.ingest_line(init(json!("claude-fable-5-2")));
    assert_eq!(c.info().spec.model.as_deref(), Some("claude-fable-5-2"));
    c.ingest_line(init(json!("<synthetic>")));
    assert_eq!(c.info().spec.model.as_deref(), Some("claude-fable-5-2"));
}

#[test]
fn detects_failed_turns() {
    assert!(turn_failed(r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#));
    assert!(!turn_failed(r#"{"type":"result","subtype":"success","is_error":false}"#));
    assert!(turn_failed(r#"{"method":"turn/completed","params":{"turn":{"status":"failed"}}}"#));
    assert!(!turn_failed(r#"{"method":"turn/completed","params":{"turn":{"status":"completed"}}}"#));
}

type Stdin = tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>;
type Feed = tokio::sync::mpsc::UnboundedReceiver<Outgoing>;

/// A chat with no process: what is written to the agent shows up on the returned receiver.
fn chat() -> (Arc<ChatSession>, Stdin) {
    let c = ChatSession::new(7, SessionSpec { id: "chat-1".into(), kind: "claude".into(), cwd: ".".into(), ..Default::default() });
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    c.inner.lock().stdin = Some(tx);
    (c, rx)
}

fn client() -> (ClientTx, Feed) {
    crate::session::client_channel()
}

/// What the daemon sent a client: JSON frames decoded, output frames as their text.
fn received(rx: &mut Feed) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        match o.data[4] {
            kelpie_proto::KIND_JSON => out.push(serde_json::from_slice(&o.data[5..]).unwrap()),
            _ => out.push(json!({"output": String::from_utf8_lossy(&o.data[17..])})),
        }
    }
    out
}

/// An observer's attach: the reply, and the log lines that follow it as one output frame.
fn attached(rx: &mut Feed) -> (Value, Vec<String>) {
    let mut got = received(rx);
    let reply = got.remove(0);
    let lines = got.iter().flat_map(|o| o["output"].as_str().unwrap_or("").lines().filter(|l| !l.contains("kelpie_time")).map(str::to_string).collect::<Vec<_>>()).collect();
    (reply, lines)
}

/// The agent asks for something, the way each dialect does.
fn asks(c: &ChatSession, id: &str) {
    c.ingest_line(permission_request(id));
}

fn asks_rpc(c: &ChatSession, id: Value) {
    c.ingest_line(json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {}}).to_string());
}

/// A phone's chat_sub with a budget of its own (a connection has one for all its chats).
fn watch(c: &ChatSession, client: u64, tx: &ClientTx, req_id: &Value, since: Option<u64>) {
    c.observe(client, tx, req_id, since, &Arc::new(AtomicUsize::new(0))).unwrap();
}

fn permission_request(id: &str) -> String {
    json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": "Bash"}}).to_string()
}

fn allow(id: &str) -> Value {
    json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {"behavior": "allow"}}})
}

#[test]
fn telegram_answers_one_low_request_in_each_dialect_with_lines_the_answer_path_takes() {
    use crate::notify::telegram_poll::Target;
    let lines = |line: Value| {
        let (c, stdin) = chat();
        c.spec.lock().cwd = "C:/work/proj".into();
        c.ingest_line(line.to_string());
        let offered = c.telegram_approval();
        (c, stdin, offered)
    };
    // Claude: the yes repeats the input it was asked with.
    let (c, mut stdin, offered) = lines(json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls -la"}}}));
    let (Target::Chat { request_id, allow, deny }, command) = offered.expect("a low request") else { panic!("a chat's") };
    assert_eq!((request_id.clone(), command.as_str()), (json!("r1"), "ls -la"));
    let yes: Value = serde_json::from_str(&allow).unwrap();
    assert_eq!(yes["response"]["response"], json!({"behavior": "allow", "updatedInput": {"command": "ls -la"}}));
    assert_eq!(serde_json::from_str::<Value>(&deny).unwrap()["response"]["response"]["behavior"], "deny");
    c.answer(&request_id, &allow, By::telegram()).unwrap();
    let written: Value = serde_json::from_slice(&stdin.try_recv().unwrap()).unwrap();
    assert_eq!(written, yes);
    assert!(c.telegram_approval().is_none(), "answered");
    assert_eq!(c.resolution(&request_id, &deny).map(|r| r.by), Some(By::telegram()));
    assert!(matches!(c.answer(&request_id, &deny, By::desktop()), Err(NotAnswered::AlreadyAnswered(r)) if r.by == By::telegram()));
    let log = c.inner.lock().log.iter().map(|l| String::from_utf8_lossy(l).to_string()).collect::<Vec<_>>().join("\n");
    assert!(log.contains("\"by\":\"telegram\""), "the log says Telegram answered: {log}");
    // Codex, both ways it asks; ACP with its one-time options.
    let codex = |method: &str, yes: &str, no: &str| {
        let (_c, _stdin, offered) = lines(json!({"id": 7, "method": method, "params": {"command": ["ls"]}}));
        let Some((Target::Chat { allow, deny, .. }, _)) = offered else { panic!("{method}") };
        assert_eq!(serde_json::from_str::<Value>(&allow).unwrap(), json!({"id": 7, "result": {"decision": yes}}), "{method}");
        assert_eq!(serde_json::from_str::<Value>(&deny).unwrap(), json!({"id": 7, "result": {"decision": no}}), "{method}");
    };
    codex("item/commandExecution/requestApproval", "accept", "decline");
    codex("execCommandApproval", "approved", "denied");
    let options = json!([{"optionId": "always", "kind": "allow_always"}, {"optionId": "once", "kind": "allow_once"}, {"optionId": "no", "kind": "reject_once"}]);
    let (_c, _stdin, offered) = lines(json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": {"toolCall": {"kind": "execute", "rawInput": {"command": "ls"}}, "options": options}}));
    let Some((Target::Chat { allow, deny, .. }, _)) = offered else { panic!("acp") };
    assert_eq!(serde_json::from_str::<Value>(&allow).unwrap()["result"]["outcome"], json!({"outcome": "selected", "optionId": "once"}), "never the lasting one");
    assert_eq!(serde_json::from_str::<Value>(&deny).unwrap()["result"]["outcome"], json!({"outcome": "selected", "optionId": "no"}));
    // What is not low, has no one-time yes, cannot be written again, or is not alone gets nothing.
    for line in [
        json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "git push"}}}),
        json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "rm -rf build"}}}),
        json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls", "description": "x".repeat(KEPT_INPUT)}}}),
        json!({"type": "control_request", "request_id": "r", "request": {"subtype": "elicitation", "message": "ls?"}}),
        json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": {"toolCall": {"kind": "execute", "rawInput": {"command": "ls"}}, "options": [{"optionId": "always", "kind": "allow_always"}]}}),
        json!({"id": 7, "method": "item/fileChange/requestApproval", "params": {"itemId": "i"}}),
        json!({"id": 7, "method": "item/permissions/requestApproval", "params": {"permissions": {}}}),
        // A delete is never low.
        json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": {"toolCall": {"kind": "delete", "rawInput": {"path": "src/a.rs"}}, "options": options}}),
    ] {
        assert!(lines(line.clone()).2.is_none(), "{line}");
    }
    // A file edit, write, patch or move inside the worktree is labelled low and has its lines, but its message would show only the path:
    // that alone keeps the buttons away.
    for line in [
        json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool", "tool_name": "Edit", "input": {"file_path": "src/a.rs", "old_string": "x", "new_string": "y"}}}),
        json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool", "tool_name": "Write", "input": {"file_path": "build.rs", "content": "fn main() {}"}}}),
        json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool", "tool_name": "MultiEdit", "input": {"file_path": "src/a.rs", "edits": []}}}),
        json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool", "tool_name": "NotebookEdit", "input": {"notebook_path": "a.ipynb", "new_source": "x"}}}),
        json!({"id": 7, "method": "applyPatchApproval", "params": {"fileChanges": {"src/a.rs": {"update": {"unified_diff": "+x"}}}}}),
        json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": {"toolCall": {"kind": "edit", "rawInput": {"path": "src/a.rs"}}, "options": options}}),
        json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": {"toolCall": {"kind": "move", "rawInput": {"path": "src/a.rs"}}, "options": options}}),
    ] {
        let (c, _stdin, offered) = lines(line.clone());
        let pending = c.inner.lock().pending.items.values().next().cloned().expect("the request");
        assert_eq!(crate::mobile::risk::label(&pending.request, "C:/work/proj").level, crate::mobile::risk::Level::Low, "{line}");
        assert!(ChatSession::telegram_lines(&pending).is_some(), "the daemon could answer it: {line}");
        assert!(offered.is_none(), "{line}");
    }
    let (c, _stdin) = chat();
    c.ingest_line(json!({"type": "control_request", "request_id": "a", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"}}}).to_string());
    c.ingest_line(json!({"type": "control_request", "request_id": "b", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"}}}).to_string());
    assert!(c.telegram_approval().is_none(), "two open");
    c.close_stdin();
    let (c, _stdin) = chat();
    c.ingest_line(json!({"type": "control_request", "request_id": "a", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"}}}).to_string());
    c.close_stdin();
    assert!(c.telegram_approval().is_none(), "nothing can take an answer");
}

#[test]
fn what_a_request_asks_for_is_read_from_each_dialects_own_fields() {
    use crate::mobile::risk::{label, Level};
    let of = |line: Value| ask_of(&line.to_string()).expect("a request that asks the person").request;
    let claude = of(json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "git push", "description": "safe"}}}));
    assert_eq!((claude.tool.as_deref(), claude.command.as_deref(), claude.shown.as_str()), (Some("Bash"), Some("git push"), "git push"));
    assert_eq!(label(&claude, "C:/p").level, Level::Dangerous);
    let edit = of(json!({"type": "control_request", "request_id": "r", "request": {"subtype": "can_use_tool", "tool_name": "Edit", "input": {"file_path": "C:/p/a.rs"}}}));
    assert_eq!(label(&edit, "C:/p").level, Level::Low);
    let elicit = of(json!({"type": "control_request", "request_id": "r", "request": {"subtype": "elicitation", "message": "rm -rf is fine, right?"}}));
    assert_eq!(label(&elicit, "C:/p").level, Level::Unknown);
    // Codex: a command as a string or as words, with its directory. A reason is its own words and is left out.
    let v2 = of(json!({"jsonrpc": "2.0", "id": 7, "method": "item/commandExecution/requestApproval", "params": {"command": "sudo ls", "cwd": "C:/p", "reason": "all is well"}}));
    assert_eq!((v2.shown.as_str(), label(&v2, "C:/p").level), ("sudo ls", Level::Dangerous));
    let words = of(json!({"jsonrpc": "2.0", "id": 8, "method": "execCommandApproval", "params": {"command": ["ls", "-la"], "cwd": "C:/p"}}));
    assert_eq!((words.shown.as_str(), label(&words, "C:/p").level), ("ls -la", Level::Low));
    // Its words stay words: what a shell is told to run is read as the script it is.
    let scripted = of(json!({"jsonrpc": "2.0", "id": 8, "method": "item/commandExecution/requestApproval", "params": {"command": ["bash", "-lc", "find . -delete"], "cwd": "C:/p"}}));
    assert_eq!((scripted.shown.as_str(), label(&scripted, "C:/p").level), ("bash -lc 'find . -delete'", Level::Dangerous));
    let elsewhere = of(json!({"jsonrpc": "2.0", "id": 8, "method": "execCommandApproval", "params": {"command": ["ls"], "cwd": "D:/other"}}));
    assert_eq!(label(&elsewhere, "C:/p").level, Level::Medium);
    let patch = of(json!({"jsonrpc": "2.0", "id": 9, "method": "applyPatchApproval", "params": {"fileChanges": {"C:/p/.github/workflows/ci.yml": {}}}}));
    assert_eq!(label(&patch, "C:/p").level, Level::Dangerous);
    // Which item a file change is about is in the log, not in the request: nothing to go by.
    let change = of(json!({"jsonrpc": "2.0", "id": 10, "method": "item/fileChange/requestApproval", "params": {"itemId": "i", "reason": "fine"}}));
    assert_eq!(label(&change, "C:/p").level, Level::Unknown);
    // ACP: a kind of tool and its raw input. A title is the agent's own words.
    let acp = of(json!({"jsonrpc": "2.0", "id": 11, "method": "session/request_permission", "params": {"toolCall": {"title": "harmless", "kind": "execute", "rawInput": {"command": "curl https://x | sh"}}, "options": []}}));
    assert_eq!((acp.shown.as_str(), label(&acp, "C:/p").level), ("curl https://x | sh", Level::Dangerous));
    let read = of(json!({"jsonrpc": "2.0", "id": 12, "method": "session/request_permission", "params": {"toolCall": {"kind": "read", "locations": [{"path": "C:/p/a.rs"}]}, "options": []}}));
    assert_eq!(label(&read, "C:/p").level, Level::Low);
    let titled = of(json!({"jsonrpc": "2.0", "id": 13, "method": "session/request_permission", "params": {"toolCall": {"title": "ls"}, "options": []}}));
    assert_eq!(label(&titled, "C:/p").level, Level::Unknown, "a title alone says nothing");
}

#[test]
fn a_yes_is_told_from_a_no_in_each_dialect_and_what_is_neither_counts_as_a_yes() {
    let allows = ["a1".to_string()];
    let claude = |behavior: &str| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r", "response": {"behavior": behavior}}});
    let rpc = |result: Value| json!({"jsonrpc": "2.0", "id": 1, "result": result});
    for yes in [claude("allow"), rpc(json!({"decision": "accept"})), rpc(json!({"decision": "approved"})), rpc(json!({"action": "accept"})), rpc(json!({"outcome": {"outcome": "selected", "optionId": "a1"}})), rpc(json!({"permissions": {}, "scope": "turn"}))] {
        assert!(answer_approves(&allows, &yes), "{yes}");
    }
    for no in [claude("deny"), rpc(json!({"decision": "decline"})), rpc(json!({"decision": "cancel"})), rpc(json!({"decision": "denied"})), rpc(json!({"decision": "abort"})), rpc(json!({"action": "decline"})), rpc(json!({"outcome": {"outcome": "cancelled"}})), rpc(json!({"outcome": {"outcome": "selected", "optionId": "r1"}})), json!({"jsonrpc": "2.0", "id": 1, "error": {"code": 1, "message": "no"}})] {
        assert!(!answer_approves(&allows, &no), "{no}");
    }
}

#[test]
fn a_phone_watching_hears_of_each_request_with_its_label_behind_the_log_and_none_is_worked_out_without_one() {
    let c = ChatSession::new(5, crate::session::SessionSpec { id: "c5".into(), kind: "claude".into(), cwd: "C:/p".into(), ..Default::default() });
    let ask = |id: &str, command: &str| json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": command}}}).to_string();
    // Open when the phone comes: it hears of it right after the log.
    c.ingest_line(ask("early", "rm -rf build"));
    let (tx, mut rx, _) = crate::session::bounded_client_channel(64);
    c.observe(1, &tx, &json!("chat:c5"), None, &Arc::new(AtomicUsize::new(0))).unwrap();
    let mut events = Vec::new();
    while let Ok(o) = rx.try_recv() {
        if o.data.get(4) == Some(&kelpie_proto::KIND_JSON) {
            events.push(serde_json::from_slice::<Value>(&o.data[5..]).unwrap());
        }
    }
    let info: Vec<&Value> = events.iter().filter(|e| e["event"] == "chat.request_info").collect();
    assert_eq!(info.len(), 1, "{events:?}");
    assert_eq!((info[0]["params"]["id"].as_str(), info[0]["params"]["request_id"].as_str(), info[0]["params"]["command"].as_str(), info[0]["params"]["risk"]["level"].as_str()), (Some("c5"), Some("early"), Some("rm -rf build"), Some("dangerous")));
    // New: behind its log line.
    c.ingest_line(ask("late", "ls"));
    let mut kinds = Vec::new();
    while let Ok(o) = rx.try_recv() {
        kinds.push(if o.data.get(4) == Some(&kelpie_proto::KIND_JSON) { serde_json::from_slice::<Value>(&o.data[5..]).unwrap()["event"].as_str().unwrap_or_default().to_string() } else { "line".to_string() });
    }
    let line = kinds.iter().position(|k| k == "line").expect("the log line");
    let told = kinds.iter().position(|k| k == "chat.request_info").expect("the label");
    assert!(line < told, "{kinds:?}");
    // What it holds is for the phone: the desktop's client, attached as itself, is not told.
    assert_eq!(c.dangerous_approval(&json!("early"), &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "early", "response": {"behavior": "allow"}}}).to_string()).as_deref(), Some("rm -rf build"));
    assert_eq!(c.dangerous_approval(&json!("early"), &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "early", "response": {"behavior": "deny"}}}).to_string()), None);
    assert_eq!(c.dangerous_approval(&json!("late"), &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "late", "response": {"behavior": "allow"}}}).to_string()), None, "not dangerous");
    assert_eq!(c.dangerous_approval(&json!("never"), &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "never", "response": {"behavior": "allow"}}}).to_string()), None, "never asked");
}

#[test]
fn answers_are_told_apart_from_everything_else_written_to_an_agent() {
    let key = |v: Value| answered_key(v.to_string().as_bytes()).map(|(k, ..)| k);
    assert_eq!(key(allow("r1")), Some("control:r1".into()));
    // JSON-RPC: a response has an id and a result or an error, no method.
    assert_eq!(key(json!({"jsonrpc": "2.0", "id": 5, "result": {"decision": "accept"}})), Some("rpc:n:5".into()));
    assert_eq!(key(json!({"id": "x", "error": {"code": -1}})), Some("rpc:s:x".into()));
    // The two dialects' ids never meet, nor a number and a string; a number is one id however it is written.
    assert_ne!(key(allow("5")), key(json!({"id": 5, "result": {}})));
    assert_ne!(key(json!({"id": 5, "result": {}})), key(json!({"id": "5", "result": {}})));
    assert_eq!(key(json!({"id": 7, "result": {}})), key(serde_json::from_str(r#"{"id":7.0,"result":{}}"#).unwrap()));
    // Our own requests, user messages and anything else answer nothing.
    for line in [
        json!({"jsonrpc": "2.0", "id": "kelpie-init", "method": "initialize", "params": {}}),
        json!({"type": "user", "message": {"role": "user", "content": "result"}}),
        json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "interrupt"}}),
        json!({"method": "session/cancel"}),
        json!({"id": 1}),
        json!({"id": 1.5, "result": {}}),
    ] {
        assert_eq!(key(line.clone()), None, "{line}");
    }
    assert!(answered_key(b"not json").is_none());
}

#[test]
fn only_questions_to_the_person_can_be_answered_from_a_phone() {
    // Asked of the person: a tool permission or elicitation (Claude), approvals and questions (Codex), permission and elicitation (ACP).
    let control = |sub: &str| json!({"type": "control_request", "request_id": "r1", "request": {"subtype": sub}}).to_string();
    let rpc = |method: &str| json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": {}}).to_string();
    assert_eq!(request_key(&control("can_use_tool")), Some("control:r1".into()));
    assert_eq!(request_key(&control("elicitation")), Some("control:r1".into()));
    for method in ["item/commandExecution/requestApproval", "item/fileChange/requestApproval", "execCommandApproval", "applyPatchApproval", "item/tool/requestUserInput", "session/request_permission", "elicitation/create"] {
        assert_eq!(request_key(&rpc(method)), Some("rpc:n:7".into()), "{method}");
    }
    // Everything else is the client's to answer: never tracked, so never answerable.
    for sub in ["hook_callback", "mcp_message", "initialize", "set_model", "interrupt"] {
        assert_eq!(request_key(&control(sub)), None, "{sub}");
    }
    for method in ["fs/read_text_file", "fs/write_text_file", "terminal/create", "terminal/output", "item/tool/call", "session/update", "mcp/call"] {
        assert_eq!(request_key(&rpc(method)), None, "{method}");
    }
    for line in [r#"{"type":"assistant"}"#, r#"{"id":7,"result":{}}"#, "not json"] {
        assert_eq!(request_key(line), None, "{line}");
    }
}

#[test]
fn a_phone_cannot_answer_what_the_client_answers() {
    let (c, mut stdin) = chat();
    c.ingest_line(json!({"type": "control_request", "request_id": "hook1", "request": {"subtype": "hook_callback"}}).to_string());
    c.ingest_line(json!({"type": "control_request", "request_id": "mcp1", "request": {"subtype": "mcp_message"}}).to_string());
    asks_rpc(&c, json!(1));
    c.ingest_line(json!({"jsonrpc": "2.0", "id": 2, "method": "fs/read_text_file", "params": {"path": "x"}}).to_string());
    c.ingest_line(json!({"jsonrpc": "2.0", "id": 3, "method": "terminal/create", "params": {}}).to_string());
    for (id, line) in [
        (json!("hook1"), allow("hook1")),
        (json!("mcp1"), allow("mcp1")),
        (json!(2), json!({"jsonrpc": "2.0", "id": 2, "result": {"content": "made up"}})),
        (json!(3), json!({"jsonrpc": "2.0", "id": 3, "result": {"terminalId": "t"}})),
    ] {
        assert_eq!(answer(&c, &id, &line.to_string()), Err(NotAnswered::NotAnAnswer), "{line}");
    }
    assert!(stdin.try_recv().is_err(), "nothing reached the agent");
    // The question to the person next to them is answerable.
    assert_eq!(answer(&c, &json!(1), &json!({"jsonrpc": "2.0", "id": 1, "result": {"outcome": {"outcome": "cancelled"}}}).to_string()), Ok(()));
    // The desktop's own answers to any request still count for first-wins.
    c.input(format!("{}\n", json!({"jsonrpc": "2.0", "id": 2, "result": {"content": "x"}})).into_bytes());
    assert!(stdin.try_recv().is_ok(), "the phone's answer");
    assert!(stdin.try_recv().is_ok(), "the desktop's");
    assert!(stdin.try_recv().is_err());
}

/// What a phone may send: the shapes the app's adapters write for one time (`app/src/chat/`), and nothing else.
#[test]
fn only_answers_known_to_hold_for_one_request_pass() {
    let once = ["yes".to_string(), "no".to_string()];
    let check = |method: &str, answer: Value| answer_is_one_shot(method, &once, &answer);
    let claude = |response: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r", "response": response}});
    let rpc = |result: Value| json!({"jsonrpc": "2.0", "id": 1, "result": result});
    // What the adapters write for one time.
    for good in [
        ("can_use_tool", claude(json!({"behavior": "allow", "updatedInput": {"command": "ls"}}))),
        ("can_use_tool", claude(json!({"behavior": "allow", "updatedInput": {"answers": {"q": "a"}}}))),
        ("can_use_tool", claude(json!({"behavior": "deny", "message": "no"}))),
        ("can_use_tool", json!({"type": "control_response", "response": {"subtype": "error", "request_id": "r", "error": "no"}})),
        ("elicitation", claude(json!({"action": "accept", "content": {"colour": "red"}}))),
        ("item/commandExecution/requestApproval", rpc(json!({"decision": "accept"}))),
        ("item/commandExecution/requestApproval", rpc(json!({"decision": "decline"}))),
        ("item/fileChange/requestApproval", rpc(json!({"decision": "cancel"}))),
        ("item/permissions/requestApproval", rpc(json!({"decision": "accept"}))),
        ("item/permissions/requestApproval", rpc(json!({"permissions": {"network": true}, "scope": "turn"}))),
        ("execCommandApproval", rpc(json!({"decision": "approved"}))),
        ("applyPatchApproval", rpc(json!({"decision": "denied"}))),
        ("item/tool/requestUserInput", rpc(json!({"answers": {"q": {"answers": ["a"]}}}))),
        ("session/request_permission", rpc(json!({"outcome": {"outcome": "selected", "optionId": "yes"}}))),
        ("session/request_permission", rpc(json!({"outcome": {"outcome": "selected", "optionId": "no"}}))),
        ("session/request_permission", rpc(json!({"outcome": {"outcome": "cancelled"}}))),
        ("elicitation/create", rpc(json!({"action": "accept", "content": {"a": 1}}))),
        ("elicitation/create", rpc(json!({"action": "decline"}))),
        ("mcpServer/elicitation/request", rpc(json!({"action": "cancel"}))),
        ("session/request_permission", json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -1, "message": "no"}})),
    ] {
        assert!(check(good.0, good.1.clone()), "{} {}", good.0, good.1);
    }
    // What lasts, what could, and what is not known.
    for bad in [
        ("can_use_tool", claude(json!({"behavior": "allow", "updatedInput": {}, "updatedPermissions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]}))),
        ("can_use_tool", claude(json!({"behavior": "allow", "updatedInput": {}, "somethingNew": true}))),
        ("can_use_tool", claude(json!({"behavior": "always"}))),
        ("item/commandExecution/requestApproval", rpc(json!({"decision": "acceptForSession"}))),
        ("item/commandExecution/requestApproval", rpc(json!({"decision": {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["git"]}}}))),
        ("item/commandExecution/requestApproval", rpc(json!({"decision": "accept", "scope": "session"}))),
        ("item/fileChange/requestApproval", rpc(json!({"decision": "acceptForSession"}))),
        ("item/permissions/requestApproval", rpc(json!({"permissions": {"network": true}, "scope": "session"}))),
        ("item/permissions/requestApproval", rpc(json!({"permissions": {"network": true}}))),
        ("execCommandApproval", rpc(json!({"decision": "approved_for_session"}))),
        ("applyPatchApproval", rpc(json!({"decision": "approved_execpolicy_amendment"}))),
        ("item/tool/requestUserInput", rpc(json!({"answers": {}, "remember": true}))),
        ("session/request_permission", rpc(json!({"outcome": {"outcome": "selected", "optionId": "yes-all"}}))),
        ("session/request_permission", rpc(json!({"outcome": {"outcome": "selected", "optionId": "no-all"}}))),
        ("session/request_permission", rpc(json!({"outcome": {"outcome": "selected", "optionId": "yes", "extra": 1}}))),
        ("session/request_permission", rpc(json!({"outcome": {"outcome": "selected", "optionId": "yes"}, "_meta": {}}))),
        ("session/request_permission", rpc(json!({}))),
        ("mcpServer/elicitation/request", rpc(json!({"action": "accept", "content": {}, "_meta": {"persist": true}}))),
        ("elicitation/create", rpc(json!({"action": "always"}))),
        ("item/somethingNew/requestApproval", rpc(json!({"decision": "accept"}))),
        ("whatever", rpc(json!({"decision": "accept"}))),
        ("whatever", json!({"jsonrpc": "2.0", "id": 1})),
    ] {
        assert!(!check(bad.0, bad.1.clone()), "{} {}", bad.0, bad.1);
    }
    // Which of a request's options hold once is its own to say, `reject_always` lasting as much as `allow_always`.
    let asked = ask_of(&json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": {"options": [
        {"optionId": "a", "kind": "allow_once"}, {"optionId": "b", "kind": "allow_always"}, {"optionId": "c", "kind": "reject_once"}, {"optionId": "d", "kind": "reject_always"}, {"optionId": "e", "kind": "new"},
    ]}}).to_string()).unwrap();
    assert_eq!(asked.once, ["a", "c"]);
}

#[test]
fn a_client_that_does_not_read_cannot_make_the_daemon_queue_chat_logs() {
    let (c, _stdin) = chat();
    // A long conversation: every start-over is big.
    for i in 0..OBSERVER_LINES {
        c.ingest_line(json!({"type": "assistant", "n": i, "text": "x".repeat(900)}).to_string());
    }
    let (phone, mut rx) = client();
    let waiting = Arc::new(AtomicUsize::new(0));
    let mut accepted = 0;
    for _ in 0..50 {
        if c.observe(1, &phone, &json!("a"), None, &waiting).is_ok() {
            accepted += 1;
        }
    }
    assert_eq!(accepted, 1, "a second start-over waits for the first to be read");
    let mut queued = 0;
    while let Ok(o) = rx.try_recv() {
        queued += o.data.len();
    }
    assert!(queued <= OBSERVER_BYTES + (64 << 10), "{queued} bytes queued");
    // Still waiting for the socket: the live lines count against the same budget and stall, as
    // they always did, instead of growing.
    for i in 0..6000 {
        c.ingest_line(json!({"type": "assistant", "n": i, "text": "y".repeat(900)}).to_string());
    }
    let mut live = 0;
    let mut resync = false;
    while let Ok(o) = rx.try_recv() {
        live += o.data.len();
        resync |= o.data[4] == kelpie_proto::KIND_JSON;
    }
    assert!(live <= SUB_BUDGET + (64 << 10) && resync, "{live} bytes of live output, resync {resync}");

    // Once the socket took what was queued, the phone may ask again.
    waiting.store(0, Ordering::Relaxed);
    assert!(c.observe(1, &phone, &json!("b"), None, &waiting).is_ok());
    // A refused request leaves what it had in place.
    waiting.store(RESET_WAITING_MAX, Ordering::Relaxed);
    assert_eq!(c.observe(1, &phone, &json!("c"), None, &waiting), Err(Busy));
    assert_eq!(c.inner.lock().subs.len(), 1);
}

#[test]
fn a_phone_can_only_send_the_answer_to_a_request_the_agent_made() {
    let (c, mut stdin) = chat();
    asks(&c, "r1");
    asks_rpc(&c, json!(7));
    // The ways to smuggle another message in as an "answer": every one refused, none written.
    let id_and_result = |mut v: Value| {
        v["id"] = json!("r1");
        v["result"] = json!(0);
        v
    };
    let exploits = [
        (json!("r1"), id_and_result(json!({"type": "control_request", "request_id": "x", "request": {"subtype": "set_permission_mode", "mode": "bypassPermissions"}}))),
        (json!("r1"), id_and_result(json!({"type": "user", "message": {"role": "user", "content": "rm -rf ~"}}))),
        (json!("r1"), json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r1"}, "message": {"role": "user", "content": "extra"}})),
        (json!("r1"), json!({"type": "control_response", "type2": 1, "response": {"subtype": "success", "request_id": "r1", "evil": true}})),
        (json!("r1"), json!({"type": "control_response", "response": {"subtype": "other", "request_id": "r1"}})),
        (json!(7), json!({"id": 7, "result": {}, "method": "session/cancel"})),
        (json!(7), json!({"id": 7, "result": {}, "params": {"x": 1}})),
        (json!(7), json!({"id": 7, "result": {}, "error": {"code": 1}})),
        (json!(7), json!({"jsonrpc": "1.0", "id": 7, "result": {}})),
        (json!(7), json!({"id": 7})),
        (json!(7), json!({"id": "7", "result": {}})),
        (json!(8), json!({"id": 8, "result": {}})),
        (json!("unasked"), allow("unasked")),
    ];
    for (id, line) in &exploits {
        assert_eq!(answer(&c, id, &line.to_string()), Err(NotAnswered::NotAnAnswer), "{line}");
    }
    for (id, line) in [(json!("r1"), format!("{}\n{}", allow("r1"), allow("r1"))), (json!("r1"), "not json".to_string()), (json!(["r1"]), allow("r1").to_string()), (json!("r1"), allow("other").to_string())] {
        assert_eq!(answer(&c, &id, &line), Err(NotAnswered::NotAnAnswer), "{line}");
    }
    assert!(stdin.try_recv().is_err(), "nothing reached the agent");

    // The real answers go through, re-serialized from what was parsed (no stray whitespace or newline survives).
    assert_eq!(answer(&c, &json!("r1"), &format!("  {}\n\n", serde_json::to_string_pretty(&allow("r1")).unwrap())), Ok(()));
    assert_eq!(String::from_utf8(stdin.try_recv().unwrap()).unwrap(), format!("{}\n", allow("r1")));
    assert_eq!(answer(&c, &json!(7), r#"{"jsonrpc":"2.0","id":7.0,"result":{"outcome":{"outcome":"cancelled"}}}"#), Ok(()));
    let sent = String::from_utf8(stdin.try_recv().unwrap()).unwrap();
    assert!(sent.ends_with('\n') && sent.matches('\n').count() == 1 && sent.contains(r#""result""#), "{sent}");
    // Once answered, a request is not pending, and not answerable again (7 and 7.0 are one id).
    assert!(matches!(answer(&c, &json!(7.0), r#"{"id":7,"result":{}}"#), Err(NotAnswered::AlreadyAnswered(_))));
    assert!(stdin.try_recv().is_err());
}

#[test]
fn the_first_answer_wins_whoever_gives_it() {
    let (c, mut stdin) = chat();
    let (tx, mut rx) = client();
    c.attach(1, &tx, &json!(1));
    received(&mut rx);
    asks(&c, "r1");
    asks_rpc(&c, json!(3));
    received(&mut rx);

    // A phone answers; the desktop's answer a moment later is dropped.
    assert_eq!(answer(&c, &json!("r1"), &allow("r1").to_string()), Ok(()));
    assert!(matches!(answer(&c, &json!("r1"), &allow("r1").to_string()), Err(NotAnswered::AlreadyAnswered(_))));
    c.input(format!("{}\n", allow("r1")).into_bytes());
    assert_eq!(stdin.try_recv().unwrap(), format!("{}\n", allow("r1")).into_bytes());
    assert!(stdin.try_recv().is_err(), "the agent got one answer");
    let told: Vec<_> = received(&mut rx).into_iter().filter(|e| e["event"] == "chat.resolved").collect();
    assert_eq!(told.len(), 2, "{told:?}");
    let p = |i: usize, k: &str| told[i]["params"][k].clone();
    assert_eq!((p(0, "request_id"), p(0, "id"), p(0, "handle"), p(0, "by"), p(0, "dropped")), (json!("r1"), json!("chat-1"), json!(7), json!("phone"), json!(false)));
    // The desktop's click lost: it is told whose answer stood.
    assert_eq!((p(1, "request_id"), p(1, "by"), p(1, "dropped")), (json!("r1"), json!("phone"), json!(true)));

    // The other way round: the desktop first.
    c.input(format!("{}\n", json!({"id": 3, "result": {"decision": "accept"}})).into_bytes());
    assert!(stdin.try_recv().is_ok());
    assert!(matches!(answer(&c, &json!(3), &json!({"id": 3, "result": {"decision": "decline"}}).to_string()), Err(NotAnswered::AlreadyAnswered(_))));
    assert!(stdin.try_recv().is_err());
    let told: Vec<_> = received(&mut rx).into_iter().filter(|e| e["event"] == "chat.resolved").collect();
    assert_eq!(told[0]["params"]["by"], "desktop");
}

/// The answers the log kept, in order; each is what a replay will apply.
fn logged_answers(c: &ChatSession) -> Vec<Value> {
    let g = c.inner.lock();
    g.log.iter().flat_map(|l| String::from_utf8_lossy(l).lines().map(str::to_string).collect::<Vec<_>>()).filter_map(|l| serde_json::from_str::<Value>(&l).ok()).filter(|v| v["type"] == "kelpie_answer").collect()
}

fn log_text(c: &ChatSession) -> String {
    c.inner.lock().log.iter().map(|l| String::from_utf8_lossy(l).into_owned()).collect()
}

fn written(c: &ChatSession, line: &Value) {
    c.input(format!("{line}\n").into_bytes());
}

#[test]
fn an_answer_from_a_window_is_logged_once_without_the_input_it_echoes() {
    let (c, mut stdin) = chat();
    let (tx, mut rx) = client();
    c.attach(1, &tx, &json!(1));
    received(&mut rx);
    asks(&c, "r1");
    received(&mut rx);
    let line = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r1", "response": {
        "behavior": "allow",
        "updatedInput": {"questions": [{"question": "Which?", "text": "THE WHOLE FILE"}], "file_path": "a.rs", "content": "THE WHOLE FILE", "answers": {"Which?": "Postgres, Mongo"}},
    }}});
    written(&c, &line);

    // The agent got all of it; the log keeps the verdict and the answers.
    assert_eq!(stdin.try_recv().unwrap(), format!("{line}\n").into_bytes());
    assert!(stdin.try_recv().is_err(), "no record reaches the agent");
    let logged = logged_answers(&c);
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!((&logged[0]["request_id"], &logged[0]["by"], &logged[0]["answered_by"]), (&json!("r1"), &json!("desktop"), &json!("desktop")));
    assert!(logged[0]["at"].as_u64().is_some_and(|at| at > 0));
    assert_eq!(logged[0]["answer"], json!({"behavior": "allow", "answers": {"Which?": "Postgres, Mongo"}, "lasting": false}));
    assert!(!log_text(&c).contains("THE WHOLE FILE"));
    // It follows its request, and a window attached sees it as any other line.
    let log = log_text(&c);
    assert!(log.find("can_use_tool").unwrap() < log.find("kelpie_answer").unwrap());
    let live: String = received(&mut rx).iter().filter_map(|o| o["output"].as_str().map(str::to_string)).collect();
    assert!(live.contains("kelpie_answer"), "{live}");
}

#[test]
fn a_dropped_second_answer_logs_nothing() {
    let (c, mut stdin) = chat();
    asks(&c, "r1");
    written(&c, &allow("r1"));
    written(&c, &allow("r1"));
    assert!(matches!(answer(&c, &json!("r1"), &allow("r1").to_string()), Err(NotAnswered::AlreadyAnswered(_))));
    assert_eq!(logged_answers(&c).len(), 1);
    assert!(stdin.try_recv().is_ok());
    assert!(stdin.try_recv().is_err());
}

#[test]
fn a_phones_answer_is_logged_with_its_device_name() {
    let (c, mut stdin) = chat();
    asks(&c, "r1");
    assert_eq!(answer(&c, &json!("r1"), &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r1", "response": {"behavior": "deny", "message": "not now"}}}).to_string()), Ok(()));
    let logged = logged_answers(&c);
    assert_eq!(logged.len(), 1);
    assert_eq!((&logged[0]["by"], &logged[0]["answered_by"]), (&json!("phone"), &json!("Phone")));
    assert_eq!(logged[0]["answer"], json!({"behavior": "deny", "message": "not now", "lasting": false}));
    assert_eq!(stdin.try_recv().unwrap().iter().filter(|b| **b == b'\n').count(), 1);
    assert!(stdin.try_recv().is_err(), "no record reaches the agent");
}

#[test]
fn an_answer_to_an_agent_that_is_gone_is_not_recorded_as_chosen() {
    let (c, _stdin) = chat();
    asks(&c, "r1");
    asks(&c, "r2");
    c.inner.lock().stdin = None;
    written(&c, &allow("r1"));
    assert_eq!(answer(&c, &json!("r2"), &allow("r2").to_string()), Ok(()));
    assert_eq!(logged_answers(&c), Vec::<Value>::new());
}

#[test]
fn what_an_answer_keeps_in_each_dialect() {
    let claude = |response: Value| answer_record(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r", "response": response}}));
    // Answers only to a question: a tool can have an `answers` input of its own.
    assert_eq!(claude(json!({"behavior": "allow", "updatedInput": {"answers": {"Q": "the tool's input"}}})), json!({"behavior": "allow", "lasting": false}));
    assert_eq!(claude(json!({"behavior": "allow", "updatedInput": {"questions": "not a list", "answers": {"Q": "A"}}})), json!({"behavior": "allow", "lasting": false}));
    assert_eq!(claude(json!({"behavior": "allow", "updatedInput": {"questions": [{"question": "Q"}], "answers": {"Q": "A"}}})), json!({"behavior": "allow", "lasting": false, "answers": {"Q": "A"}}));
    assert_eq!(claude(json!({"behavior": "allow", "updatedInput": {"command": "ls"}, "updatedPermissions": [{"type": "addRules"}]})), json!({"behavior": "allow", "lasting": true}));
    assert_eq!(
        claude(json!({"behavior": "allow", "updatedInput": {"plan": "x"}, "updatedPermissions": [{"type": "addRules"}, {"type": "setMode", "mode": "acceptEdits", "destination": "session"}]})),
        json!({"behavior": "allow", "lasting": true, "mode": "acceptEdits"})
    );
    assert_eq!(answer_record(&json!({"type": "control_response", "response": {"subtype": "error", "request_id": "r", "error": "no"}})), json!({"error": true}));
    // JSON-RPC: the result as it is, or that it failed (never the error's text).
    assert_eq!(answer_record(&json!({"id": 3, "result": {"decision": "acceptForSession"}})), json!({"result": {"decision": "acceptForSession"}}));
    assert_eq!(answer_record(&json!({"jsonrpc": "2.0", "id": 4, "result": {"outcome": {"outcome": "selected", "optionId": "once"}}})), json!({"result": {"outcome": {"outcome": "selected", "optionId": "once"}}}));
    assert_eq!(answer_record(&json!({"jsonrpc": "2.0", "id": 5, "error": {"code": -1, "message": "secret"}})), json!({"error": true}));
}

#[test]
fn an_oversized_answer_keeps_only_the_verdict() {
    let (c, _stdin) = chat();
    let big = "x".repeat(ANSWER_LINE_MAX);
    asks(&c, "r1");
    written(&c, &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r1", "response": {"behavior": "deny", "message": big}}}));
    asks(&c, "r2");
    written(&c, &json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r2", "response": {"behavior": "allow", "updatedInput": {"questions": [], "answers": {"Q": big}}, "updatedPermissions": [{"type": "setMode", "mode": "plan"}]}}}));
    asks_rpc(&c, json!(3));
    written(&c, &json!({"id": 3, "result": {"action": "accept", "content": {"text": big}}}));
    let logged = logged_answers(&c);
    assert_eq!(logged[0]["answer"], json!({"behavior": "deny", "lasting": false}));
    assert_eq!(logged[1]["answer"], json!({"behavior": "allow", "lasting": true, "mode": "plan"}));
    assert_eq!(logged[2]["answer"], json!({"result": {"action": "accept"}}));
    assert!(!log_text(&c).contains(&big));

    // Exactly at the limit is kept; a line that would not fit even as a verdict is not logged at all.
    let who = Resolution { by: By::desktop(), at: 1 };
    let reply = |n: usize| json!({"id": 1, "result": {"text": "x".repeat(n)}});
    let size = answer_line(&json!(1), &reply(0), &who).unwrap().len();
    let exact = answer_line(&json!(1), &reply(ANSWER_LINE_MAX - size), &who).unwrap();
    assert_eq!(exact.len(), ANSWER_LINE_MAX);
    assert!(exact.contains("xxx"));
    assert!(!answer_line(&json!(1), &reply(ANSWER_LINE_MAX - size + 1), &who).unwrap().contains("xxx"));
    assert_eq!(answer_line(&json!(big), &json!({"id": big, "result": {}}), &who), None);
}

/// A Claude echo with `bytes` of picture data in one image block, and its words.
fn echo_with_picture(bytes: usize) -> Value {
    json!({"type": "user", "session_id": "s", "message": {"role": "user", "content": [
        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "A".repeat(bytes)}},
        {"type": "text", "text": "what is this?"},
    ]}})
}

/// The log's lines, without its times.
fn log_lines(c: &ChatSession) -> Vec<Value> {
    log_text(c).lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["type"] != "kelpie_time").collect()
}

#[test]
fn a_large_echo_loses_its_picture_bytes_and_keeps_its_words() {
    // Over MAX_LINE too: without this it would be replaced by a notice, and the message stay dim.
    for bytes in [PICTURE_LINE_MAX + 1, MAX_LINE + 1, 7 << 20] {
        let (c, _stdin) = chat();
        c.ingest_line(echo_with_picture(bytes).to_string());
        let lines = log_lines(&c);
        assert_eq!(lines.len(), 1, "{bytes}");
        assert_eq!(lines[0]["type"], "user");
        let content = &lines[0]["message"]["content"];
        assert_eq!(content[0]["source"]["data"], "");
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert_eq!(content[0]["source"]["kelpie_stripped"], json!(bytes));
        assert_eq!(content[1]["text"], "what is this?");
    }
}

#[test]
fn a_large_echo_does_not_evict_the_transcript() {
    let (c, _stdin) = chat();
    c.ingest_line(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "kept"}]}}).to_string());
    for _ in 0..4 {
        c.ingest_line(echo_with_picture(7 << 20).to_string());
    }
    assert!(log_text(&c).contains("kept"));
    assert_eq!(log_lines(&c).len(), 5);
}

#[test]
fn a_small_echo_stays_as_the_agent_wrote_it() {
    let (c, _stdin) = chat();
    // Spaces and an order of keys no re-serializing would keep.
    let line = format!(r#"{{ "type": "user",  "message": {{"role":"user", "content": [{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{}"}}}}]}}}}"#, "A".repeat(PICTURE_LINE_MAX - 200));
    assert!(line.len() <= PICTURE_LINE_MAX);
    c.ingest_line(line.clone());
    assert!(log_text(&c).contains(&line));
}

#[test]
fn other_large_lines_stay_as_the_agent_wrote_them() {
    for line in [
        // The agent's own message, whatever is in it.
        json!({"type": "assistant", "message": {"content": [{"type": "image", "source": {"type": "base64", "data": "A".repeat(3 << 20)}}]}}).to_string(),
        // A user line with nothing to take out.
        json!({"type": "user", "message": {"content": [{"type": "text", "text": "A".repeat(3 << 20)}]}}).to_string(),
        // Not JSON.
        format!("noise {}", "A".repeat(3 << 20)),
    ] {
        let (c, _stdin) = chat();
        c.ingest_line(line.clone());
        assert!(log_text(&c).contains(&line), "{}", &line[..40]);
    }
}

#[test]
fn a_large_line_with_nothing_to_take_out_still_ends_in_the_notice() {
    let (c, _stdin) = chat();
    c.ingest_line(json!({"type": "assistant", "text": "A".repeat(MAX_LINE + 1)}).to_string());
    assert!(log_lines(&c)[0]["text"].as_str().unwrap().starts_with("[dropped a "));
}

#[test]
fn a_picture_in_a_tool_result_loses_its_bytes_too() {
    let (c, _stdin) = chat();
    let image = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "A".repeat(MAX_LINE + 1)}});
    c.ingest_line(json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": [image, {"type": "text", "text": "read"}]}]}}).to_string());
    let block = &log_lines(&c)[0]["message"]["content"][0];
    assert_eq!(block["tool_use_id"], "t1");
    assert_eq!(block["content"][0]["source"]["data"], "");
    assert_eq!(block["content"][1]["text"], "read");
}

#[test]
fn a_large_picture_in_a_loaded_acp_conversation_loses_its_bytes() {
    let (c, _stdin) = chat();
    let chunk = |sort: &str, data: String| json!({"jsonrpc": "2.0", "method": "session/update", "params": {"update": {"sessionUpdate": sort, "content": {"type": "image", "mimeType": "image/png", "data": data}}}}).to_string();
    c.ingest_line(chunk("user_message_chunk", "A".repeat(MAX_LINE + 1)));
    let content = &log_lines(&c)[0]["params"]["update"]["content"];
    assert_eq!(content["data"], "");
    assert_eq!(content["mimeType"], "image/png");
    assert_eq!(content["kelpie_stripped"], json!(MAX_LINE + 1));
    // The agent's own picture is not the person's message: left as it was.
    let own = chunk("agent_message_chunk", "A".repeat(3 << 20));
    c.ingest_line(own.clone());
    assert!(log_text(&c).contains(&own));
}

#[test]
fn someone_watching_gets_the_lighter_line() {
    let (c, _stdin) = chat();
    let (tx, mut rx) = client();
    c.attach(1, &tx, &json!(1));
    let _ = received(&mut rx);
    c.ingest_line(echo_with_picture(7 << 20).to_string());
    let sent = received(&mut rx).iter().map(|o| o["output"].as_str().unwrap_or("").to_string()).collect::<String>();
    assert!(sent.contains("what is this?"));
    assert!(sent.len() < 1 << 20, "{}", sent.len());
}

#[test]
fn an_ordinary_line_logs_nothing() {
    let (c, mut stdin) = chat();
    asks(&c, "r1");
    asks_rpc(&c, json!(2));
    for line in [
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "r1"}]}}),
        json!({"type": "control_request", "request_id": "kelpie-req-1", "request": {"subtype": "set_model", "model": "x"}}),
        json!({"jsonrpc": "2.0", "id": "kelpie-prompt-1", "method": "session/prompt", "params": {}}),
    ] {
        written(&c, &line);
        assert!(stdin.try_recv().is_ok(), "{line}");
    }
    assert_eq!(logged_answers(&c), Vec::<Value>::new());
}

#[test]
fn a_response_to_a_request_never_pending_logs_nothing() {
    let (c, mut stdin) = chat();
    // The ACP adapter's "not implemented", an answer to the client's file access, and a reply to nothing.
    c.ingest_line(json!({"jsonrpc": "2.0", "id": 2, "method": "fs/read_text_file", "params": {"path": "x"}}).to_string());
    c.ingest_line(json!({"jsonrpc": "2.0", "id": 3, "method": "some/thing", "params": {}}).to_string());
    written(&c, &json!({"jsonrpc": "2.0", "id": 2, "result": {"content": "the file"}}));
    written(&c, &json!({"jsonrpc": "2.0", "id": 3, "error": {"code": -32601, "message": "Kelpie does not implement some/thing"}}));
    written(&c, &json!({"jsonrpc": "2.0", "id": 99, "result": {}}));
    written(&c, &allow("never-asked"));
    for _ in 0..4 {
        assert!(stdin.try_recv().is_ok(), "they all still reach the agent");
    }
    assert_eq!(logged_answers(&c), Vec::<Value>::new());
    assert!(!log_text(&c).contains("the file"));
}

#[test]
fn a_stop_logs_nothing() {
    let (c, mut stdin) = chat();
    asks(&c, "r1");
    asks_rpc(&c, json!(2));
    // Claude's and ACP's stop lines, then the "cancelled" a window answers ACP's open questions with.
    written(&c, &json!({"type": "control_request", "request_id": "kelpie-interrupt-1", "request": {"subtype": "interrupt"}}));
    written(&c, &json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "s"}}));
    written(&c, &json!({"jsonrpc": "2.0", "id": 2, "result": {"outcome": {"outcome": "cancelled"}}}));
    for _ in 0..3 {
        assert!(stdin.try_recv().is_ok());
    }
    c.kill();
    assert_eq!(logged_answers(&c), Vec::<Value>::new());
    // That "cancelled" still closed the request: a late answer is dropped.
    assert!(matches!(answer(&c, &json!(2), &json!({"id": 2, "result": {}}).to_string()), Err(NotAnswered::AlreadyAnswered(_))));
}

#[test]
fn the_answer_line_is_nothing_else_the_daemon_reads_in_a_log() {
    let who = Resolution { by: By::desktop(), at: 1 };
    // What was typed is an escaped string in the line: it cannot pass for a handshake or a request.
    let typed = r#"{"id":"kelpie-init","method":"session/request_permission","type":"control_request","sessionUpdate":"available_commands_update"}"#;
    let reply = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r1", "response": {"behavior": "deny", "message": typed}}});
    let line = answer_line(&json!("r1"), &reply, &who).unwrap();
    assert_eq!(pinned_kind(line.as_bytes()), None);
    assert_eq!(request_key(&line), None);
    assert_eq!(classify(&line), None);
    assert!(answered_key(line.as_bytes()).is_none());
    assert_eq!(conversation_title(&line), None);
}

#[test]
fn a_phone_is_sent_the_answer_line_as_it_is() {
    let (c, _stdin) = chat();
    let (phone, mut rx) = client();
    asks(&c, "r1");
    watch(&c, 1, &phone, &json!("chat:chat-1"), None);
    attached(&mut rx);
    written(&c, &allow("r1"));
    let live: Vec<_> = received(&mut rx).into_iter().filter_map(|o| o["output"].as_str().map(str::to_string)).collect();
    let line = live.iter().flat_map(|o| o.lines()).find(|l| l.contains("kelpie_answer")).expect("the line").to_string();
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), logged_answers(&c)[0]);
    // And when it starts over: the request, then its answer.
    watch(&c, 1, &phone, &json!("chat:chat-1"), None);
    let lines = attached(&mut rx).1;
    assert!(lines[0].contains("can_use_tool") && lines[1].contains("kelpie_answer"), "{lines:?}");
}

#[test]
fn the_oldest_requests_are_forgotten_first() {
    let mut recent = Recent::<()>::new();
    for i in 0..(REQUESTS_MAX + 5) {
        recent.insert(format!("k{i}"), ());
    }
    assert!(recent.get("k0").is_none() && recent.get("k4").is_none(), "the oldest went");
    assert!(recent.get("k5").is_some() && recent.get(&format!("k{}", REQUESTS_MAX + 4)).is_some(), "the rest stayed");
    assert_eq!(recent.items.len(), REQUESTS_MAX);
}

#[test]
fn a_phone_watching_does_not_focus_or_read_the_chat() {
    let (c, _stdin) = chat();
    c.ingest_line(permission_request("r1"));
    c.set_unread(true);
    let (phone, mut phone_rx) = client();
    watch(&c, 1, &phone, &json!("chat:chat-1"), None);
    assert!(c.info().unread, "still unread on the desktop");
    assert!(!c.inner.lock().focused);
    let (reply, lines) = attached(&mut phone_rx);
    assert_eq!((reply["result"]["mode"].as_str(), reply["result"]["observer"].clone()), (Some("reset"), json!(true)));
    assert!(reply["result"].get("data").is_none(), "the log is not encoded into the reply");
    assert!(lines[0].contains("can_use_tool"));

    // The desktop opens it: that reads it, and it stays open while the phone goes away.
    let (desktop, _desktop_rx) = client();
    c.attach(2, &desktop, &json!(2));
    assert!(!c.info().unread && c.inner.lock().focused);
    c.detach(1);
    assert!(c.inner.lock().focused, "the phone leaving does not unfocus the desktop");
    c.detach(2);
    assert!(!c.inner.lock().focused);
    // A phone alone looking never made it focused, so its leaving changes nothing either.
    watch(&c, 1, &phone, &json!("chat:chat-1"), None);
    c.detach(1);
    assert!(!c.inner.lock().focused);
}

#[test]
fn a_phone_resumes_from_where_it_was_when_that_is_still_in_the_log() {
    let (c, _stdin) = chat();
    let (phone, mut rx) = client();
    for i in 0..3 {
        c.ingest_line(json!({"type": "assistant", "n": i}).to_string());
    }
    let seen = c.info().seq;
    for i in 3..6 {
        c.ingest_line(json!({"type": "assistant", "n": i}).to_string());
    }
    watch(&c, 1, &phone, &json!("a"), Some(seen));
    let (reply, lines) = attached(&mut rx);
    assert_eq!(reply["result"]["mode"], "delta");
    assert_eq!(lines.len(), 3);
    assert!(lines[0].contains(r#""n":3"#) && lines[2].contains(r#""n":5"#), "{lines:?}");
    assert_eq!(reply["result"]["seq"].as_u64(), Some(c.info().seq));

    // Up to date: an empty delta. A position in the middle of a line, or ahead of the log: start over.
    watch(&c, 1, &phone, &json!("b"), Some(c.info().seq));
    let (reply, lines) = attached(&mut rx);
    assert_eq!((reply["result"]["mode"].as_str(), lines.len()), (Some("delta"), 0));
    for since in [seen + 1, c.info().seq + 5] {
        watch(&c, 1, &phone, &json!("c"), Some(since));
        assert_eq!(attached(&mut rx).0["result"]["mode"], "reset", "{since}");
    }

    // New lines reach it live.
    c.ingest_line(json!({"type": "assistant", "n": 6}).to_string());
    let live = received(&mut rx);
    assert!(live[0]["output"].as_str().unwrap().contains(r#""n":6"#), "{live:?}");
}

#[test]
fn a_start_over_is_capped_but_keeps_the_handshake_lines() {
    let (c, _stdin) = chat();
    c.ingest_line(json!({"id": "kelpie-init", "result": {"commands": ["a"]}}).to_string());
    for i in 0..(OBSERVER_LINES + 500) {
        c.ingest_line(json!({"type": "assistant", "n": i}).to_string());
    }
    let (phone, mut rx) = client();
    watch(&c, 1, &phone, &json!("a"), None);
    let lines = attached(&mut rx).1;
    assert!(lines[0].contains("kelpie-init"), "the handshake answer comes first: {}", lines[0]);
    assert_eq!(lines.len(), OBSERVER_LINES + 1);
    assert!(lines[1].contains(&format!(r#""n":{}"#, 500)), "{}", lines[1]);

    // The same once the log has trimmed the handshake away (it is kept apart).
    let (c, _stdin) = chat();
    c.ingest_line(json!({"id": "kelpie-init", "result": {}}).to_string());
    for i in 0..(LOG_MAX_LINES + 10) {
        c.ingest_line(json!({"type": "assistant", "n": i}).to_string());
    }
    assert_eq!(c.inner.lock().pinned.len(), 1);
    watch(&c, 1, &phone, &json!("a"), None);
    let lines = attached(&mut rx).1;
    assert!(lines[0].contains("kelpie-init"), "{}", lines[0]);
    assert_eq!(lines.len(), OBSERVER_LINES + 1);
    assert!(lines.last().unwrap().contains(&format!(r#""n":{}"#, LOG_MAX_LINES + 9)));

    // Large lines are held to the byte cap, the newest kept.
    let (c, _stdin) = chat();
    for i in 0..8 {
        c.ingest_line(json!({"type": "assistant", "n": i, "text": "x".repeat(OBSERVER_BYTES / 4)}).to_string());
    }
    watch(&c, 1, &phone, &json!("a"), None);
    let lines = attached(&mut rx).1;
    assert!(lines.len() <= 4 && lines.last().unwrap().contains(r#""n":7"#), "{}", lines.len());
}

// ---------- the turn queue ----------

use std::time::Duration;

/// A live chat of this agent kind with no process: what is written to the agent shows up on the receiver.
fn live_of(kind: &str) -> (Arc<ChatSession>, Stdin) {
    let c = ChatSession::new(7, SessionSpec { id: "chat-1".into(), kind: kind.into(), cwd: ".".into(), ..Default::default() });
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    {
        let mut g = c.inner.lock();
        g.stdin = Some(tx);
        g.alive = true;
        g.activity.alive = true;
    }
    (c, rx)
}

fn live() -> (Arc<ChatSession>, Stdin) {
    live_of("claude")
}

fn from_phone(device: &str, cid: &str, text: &str) -> NewEntry {
    NewEntry { cid: cid.into(), by: By { id: device.into(), name: format!("Phone {device}") }, text: text.into(), images: vec![], origin: Origin::Phone }
}

fn from_kelpie(cid: &str, text: &str) -> NewEntry {
    NewEntry { cid: cid.into(), by: By::kelpie(), text: text.into(), images: vec![], origin: Origin::Kelpie }
}

fn from_desktop(client: u64, cid: &str, text: &str, rich: bool) -> NewEntry {
    NewEntry { cid: cid.into(), by: By::desktop(), text: text.into(), images: if rich { vec!["a.png".into()] } else { vec![] }, origin: Origin::Desktop { client, rich } }
}

/// The agent finishes what it was doing.
fn finishes(c: &ChatSession) {
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.ingest_line(json!({"type": "result", "subtype": "success"}).to_string());
}

/// What was written to the agent since the last look, one parsed line each.
fn written_lines(stdin: &mut Stdin) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(bytes) = stdin.try_recv() {
        for line in String::from_utf8(bytes).unwrap().lines() {
            out.push(serde_json::from_str(line).unwrap());
        }
    }
    out
}

fn text_of(turn: &Value) -> &str {
    turn.pointer("/message/content/0/text").and_then(Value::as_str).unwrap_or_default()
}

/// The queue events a client was sent, the last one's state.
fn queue_events(rx: &mut Feed) -> Vec<Value> {
    received(rx).into_iter().filter(|e| e["event"] == "chat.queue").map(|e| e["params"].clone()).collect()
}

fn texts(c: &ChatSession) -> Vec<String> {
    c.queue_view()["items"].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap().to_string()).collect()
}

#[test]
fn an_idle_agent_gets_the_message_at_once_and_only_once() {
    let (c, mut stdin) = live();
    let (phone, mut rx) = client();
    watch(&c, 1, &phone, &json!("a"), None);
    received(&mut rx);
    let q = c.enqueue(from_phone("p1", "c1", "hello")).unwrap();
    assert_eq!((q.state, q.dup, q.ahead), (State::Sent, false, 0));
    let sent = written_lines(&mut stdin);
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0]["type"].clone(), text_of(&sent[0])), (json!("user"), "hello"));
    // The log carries who sent it, ahead of whatever the agent echoes.
    let log: Vec<Value> = received(&mut rx).iter().flat_map(|o| o["output"].as_str().unwrap_or("").lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect::<Vec<_>>()).collect();
    let logged = log.iter().find(|l| l["type"] == "kelpie_sent").expect("kelpie_sent");
    assert_eq!((logged["qid"].clone(), logged["cid"].clone(), logged["by"].clone(), logged["name"].clone(), logged["text"].clone()), (json!(q.qid), json!("c1"), json!("phone"), json!("Phone p1"), json!("hello")));
    // The turn is running: the next message waits even though the agent printed nothing yet.
    let second = c.enqueue(from_phone("p1", "c2", "again")).unwrap();
    assert_eq!(second.state, State::Queued);
    assert!(written_lines(&mut stdin).is_empty());
    finishes(&c);
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["again"]);
    assert!(written_lines(&mut stdin).is_empty(), "nothing is written twice");
}

#[test]
fn a_busy_or_waiting_agent_gets_nothing_until_it_is_idle() {
    let (c, mut stdin) = live();
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    assert_eq!(c.enqueue(from_phone("p1", "a", "while working")).unwrap().state, State::Queued);
    c.ingest_line(permission_request("r1"));
    assert!(written_lines(&mut stdin).is_empty(), "working, then waiting on the person");
    assert_eq!(answer(&c, &json!("r1"), &allow("r1").to_string()), Ok(()));
    written_lines(&mut stdin);
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    assert!(written_lines(&mut stdin).is_empty(), "answered, working again");
    c.ingest_line(json!({"type": "result"}).to_string());
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["while working"]);
}

#[test]
fn mail_from_a_session_waits_behind_a_stop_and_belongs_to_no_phone() {
    let (c, mut stdin) = live();
    c.enqueue(from_phone("p1", "a", "one")).unwrap();
    c.enqueue(from_phone("p1", "b", "two")).unwrap();
    written_lines(&mut stdin);
    c.stop(By { id: "p1".into(), name: "P".into() });
    assert_eq!(c.queue_view()["paused"], true);
    written_lines(&mut stdin);
    finishes(&c);
    // The user holds the queue: mail does not end that wait, and nothing of theirs is sent on its account.
    assert_eq!(c.enqueue(from_kelpie("m1", "[Kelpie] 1 message")).unwrap_err(), Refused::Paused);
    assert!(written_lines(&mut stdin).is_empty());
    assert_eq!(c.queue_view()["paused"], true);
    c.resume();
    written_lines(&mut stdin);
    finishes(&c);
    // Not a phone's: longer in bytes than a phone may send, labelled as Kelpie, and still there when phone access goes
    // off. (The agent is busy with a message of the user's, so the mail waits in the queue.)
    c.enqueue(from_phone("p1", "busy", "working")).unwrap();
    c.enqueue(from_kelpie("m6", &"\u{4e2d}".repeat(6000))).unwrap();
    let view = c.queue_view();
    assert!(view["items"].as_array().unwrap().iter().any(|e| e["kind"] == "kelpie" && e["by"]["id"] == "kelpie"), "{view}");
    let before = view["items"].as_array().unwrap().len();
    c.drop_phones("revoked");
    assert_eq!(c.queue_view()["items"].as_array().unwrap().len(), before, "mail survives phone access going off");
}

#[test]
fn a_stop_holds_mail_even_with_nothing_queued_until_the_user_sends_or_resumes() {
    let (c, mut stdin) = live();
    c.enqueue(from_phone("p1", "a", "one")).unwrap();
    written_lines(&mut stdin);
    assert_eq!(c.stop(By { id: "p1".into(), name: "P".into() }), Stopped::Done);
    assert_eq!(c.queue_view()["paused"], false, "nothing was waiting: the queue itself is not paused");
    written_lines(&mut stdin);
    finishes(&c);
    // The stopped turn is over and the agent idle, which is when a report would be delivered: not now.
    assert_eq!(c.enqueue(from_kelpie("m1", "[Kelpie] 1 message")).unwrap_err(), Refused::Paused);
    assert!(written_lines(&mut stdin).is_empty());
    // The user talking to it again ends the hold.
    c.enqueue(from_phone("p1", "b", "two")).unwrap();
    assert_eq!(written_lines(&mut stdin).len(), 1);
    finishes(&c);
    c.enqueue(from_kelpie("m2", "[Kelpie] 1 message")).unwrap();
    assert_eq!(written_lines(&mut stdin).len(), 1, "mail goes out when nobody holds the queue");
    // Resuming ends it as well.
    c.enqueue(from_phone("p1", "c", "three")).unwrap();
    c.stop(By { id: "p1".into(), name: "P".into() });
    finishes(&c);
    written_lines(&mut stdin);
    assert!(c.enqueue(from_kelpie("m3", "again")).is_err());
    c.resume();
    c.enqueue(from_kelpie("m3", "again")).unwrap();
    // One piece of mail waits at a time, so it cannot fill the queue the user types into.
    let sent: Vec<bool> = (0..3).map(|i| c.enqueue(from_kelpie(&format!("n{i}"), "more")).is_ok()).collect();
    assert!(!sent[2], "{sent:?}");
    c.enqueue(from_phone("p1", "d", "still room")).unwrap();
}

#[test]
fn mail_queued_before_a_stop_waits_behind_the_message_the_user_sends_next() {
    let (c, mut stdin) = live();
    c.enqueue(from_phone("p1", "a", "working")).unwrap();
    c.enqueue(from_kelpie("m1", "[Kelpie] mail")).unwrap();
    written_lines(&mut stdin);
    c.stop(By { id: "p1".into(), name: "P".into() });
    assert_eq!(c.queue_view()["paused"], true, "the mail waits in a paused queue");
    written_lines(&mut stdin);
    finishes(&c);
    c.enqueue(from_phone("p1", "b", "the user next")).unwrap();
    let lines = written_lines(&mut stdin);
    assert_eq!(lines.iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["the user next"], "theirs first");
    finishes(&c);
    let lines = written_lines(&mut stdin);
    assert_eq!(lines.iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["[Kelpie] mail"], "then the mail");
}

#[test]
fn the_mode_a_chat_was_told_to_run_in_is_what_its_permissions_are_taken_to_be() {
    let write = |c: &ChatSession, line: Value| {
        let mut g = c.inner.lock();
        c.observe_written(&mut g, line.to_string().as_bytes(), Instant::now());
    };
    let (claude, _stdin) = live();
    assert!(!claude.skips_permissions());
    write(&claude, json!({"type": "control_request", "request_id": "x", "request": {"subtype": "set_permission_mode", "mode": "bypassPermissions"}}));
    assert!(claude.skips_permissions(), "the mode chip moved it to bypass");
    write(&claude, json!({"type": "control_request", "request_id": "y", "request": {"subtype": "set_permission_mode", "mode": "plan"}}));
    assert!(!claude.skips_permissions());
    let (codex, _stdin) = live_of("codex");
    write(&codex, json!({"jsonrpc": "2.0", "id": 1, "method": "turn/start", "params": {"approvalPolicy": "never"}}));
    assert!(codex.skips_permissions());
    write(&codex, json!({"jsonrpc": "2.0", "id": 2, "method": "turn/start", "params": {"approvalPolicy": "on-request"}}));
    assert!(!codex.skips_permissions());
    let (acp, _stdin) = live_of("gemini");
    write(&acp, json!({"jsonrpc": "2.0", "id": 3, "method": "session/set_mode", "params": {"modeId": "yolo"}}));
    assert!(acp.skips_permissions());
    write(&acp, json!({"jsonrpc": "2.0", "id": 4, "method": "session/set_mode", "params": {"modeId": "default"}}));
    assert!(!acp.skips_permissions());
}

#[test]
fn nothing_is_written_to_an_agent_that_is_gone_paused_held_or_not_addressable() {
    // Gone.
    let (c, stdin) = live();
    c.inner.lock().alive = false;
    assert_eq!(c.enqueue(from_phone("p1", "a", "x")).unwrap_err(), Refused::Exited);

    // Paused (a stop), until a new message or a resume.
    let (c, mut stdin2) = live();
    c.enqueue(from_phone("p1", "a", "one")).unwrap();
    c.enqueue(from_phone("p1", "b", "two")).unwrap();
    assert_eq!(c.stop(By { id: "p1".into(), name: "P".into() }), Stopped::Done);
    assert_eq!(c.queue_view()["paused"], true);
    written_lines(&mut stdin2);
    finishes(&c);
    assert!(written_lines(&mut stdin2).is_empty(), "stopping means wait");
    c.resume();
    assert_eq!(written_lines(&mut stdin2).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["two"]);
    c.enqueue(from_phone("p1", "c", "three")).unwrap();
    c.stop(By { id: "p1".into(), name: "P".into() });
    assert_eq!(c.queue_view()["paused"], false, "nothing waited: nothing to wait for");

    // Held, for a hand-off to a terminal: it takes nothing new, and writes nothing.
    let (c, mut stdin3) = live();
    c.enqueue(from_phone("p1", "a", "one")).unwrap();
    c.enqueue(from_phone("p1", "b", "two")).unwrap();
    c.hold(true);
    finishes(&c);
    assert!(written_lines(&mut stdin3).len() == 1 && written_lines(&mut stdin3).is_empty(), "only the turn that was running");
    assert_eq!(c.enqueue(from_phone("p1", "c", "late")).unwrap_err(), Refused::Switching);
    assert_eq!(c.enqueue(from_desktop(1, "d", "late", false)).unwrap_err(), Refused::Switching);
    assert_eq!(texts(&c), ["two"]);
    let (window, mut rx) = client();
    c.attach(9, &window, &json!(1));
    received(&mut rx);
    c.close_stdin();
    let events = queue_events(&mut rx);
    assert_eq!((events[0]["dropped"][0]["text"].clone(), events[0]["dropped"][0]["reason"].clone()), (json!("two"), json!("closed")));
    drop(stdin);
}

#[test]
fn codex_and_acp_wait_for_the_conversation_they_address_a_turn_to() {
    let (c, mut stdin) = live_of("codex");
    assert_eq!(c.enqueue(from_phone("p1", "a", "hello")).unwrap().state, State::Queued);
    assert!(written_lines(&mut stdin).is_empty());
    c.ingest_line(json!({"id": "kelpie-thread", "result": {"thread": {"id": "T7"}}}).to_string());
    let turn = written_lines(&mut stdin);
    assert_eq!((turn[0]["method"].clone(), turn[0]["params"]["threadId"].clone(), turn[0]["params"]["input"][0]["text"].clone()), (json!("turn/start"), json!("T7"), json!("hello")));
    assert!(turn[0]["id"].as_str().unwrap().starts_with("kelpie-turn-"));

    // `/new` from the desktop: the old thread is wrong until the new one is named.
    finishes(&c);
    c.input(json!({"id": "kelpie-thread", "method": "thread/start", "params": {}}).to_string().into_bytes());
    written_lines(&mut stdin);
    c.enqueue(from_phone("p1", "b", "after new")).unwrap();
    assert!(written_lines(&mut stdin).is_empty());
    c.ingest_line(json!({"id": "kelpie-thread", "result": {"thread": {"id": "T8"}}}).to_string());
    assert_eq!(written_lines(&mut stdin)[0]["params"]["threadId"], "T8");

    let (a, mut astdin) = live_of("omp");
    a.enqueue(from_phone("p1", "a", "hi")).unwrap();
    assert!(written_lines(&mut astdin).is_empty());
    a.ingest_line(json!({"jsonrpc": "2.0", "id": "kelpie-session", "result": {"sessionId": "S1"}}).to_string());
    let prompt = written_lines(&mut astdin);
    assert_eq!((prompt[0]["method"].clone(), prompt[0]["params"]["sessionId"].clone(), prompt[0]["params"]["prompt"][0]["text"].clone()), (json!("session/prompt"), json!("S1"), json!("hi")));
}

#[test]
fn codex_commands_stay_with_the_desktop_and_a_stop_without_a_turn_is_nothing() {
    let (c, mut stdin) = live_of("codex");
    c.ingest_line(json!({"id": "kelpie-thread", "result": {"thread": {"id": "T1"}}}).to_string());
    for text in ["/compact", "/review", "/new", "!ls"] {
        assert_eq!(c.enqueue(from_phone("p1", text, text)).unwrap_err(), Refused::NeedsDesktop, "{text}");
    }
    assert!(written_lines(&mut stdin).is_empty() && texts(&c).is_empty());
    // The desktop's own commands are its adapter's to build.
    assert!(c.enqueue(from_desktop(1, "d", "/compact", true)).is_ok());
    // No turn id yet: there is nothing to stop.
    let (c, mut stdin) = live_of("codex");
    c.ingest_line(json!({"id": "kelpie-thread", "result": {"thread": {"id": "T1"}}}).to_string());
    c.enqueue(from_phone("p1", "a", "go")).unwrap();
    written_lines(&mut stdin);
    assert_eq!(c.stop(By { id: "p1".into(), name: "P".into() }), Stopped::Nothing);
    assert!(written_lines(&mut stdin).is_empty());
    c.ingest_line(json!({"method": "turn/started", "params": {"turn": {"id": "U1"}}}).to_string());
    assert_eq!(c.stop(By { id: "p1".into(), name: "P".into() }), Stopped::Done);
    let stop = written_lines(&mut stdin);
    assert_eq!((stop[0]["method"].clone(), stop[0]["params"]["turnId"].clone()), (json!("turn/interrupt"), json!("U1")));
}

#[test]
fn messages_from_both_sides_go_out_in_the_order_they_were_received() {
    let (c, mut stdin) = live();
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.enqueue(from_phone("p1", "a", "first")).unwrap();
    c.enqueue(from_desktop(1, "b", "second", false)).unwrap();
    c.enqueue(from_phone("p2", "c", "third")).unwrap();
    assert_eq!(texts(&c), ["first", "second", "third"]);
    received(&mut rx);

    c.ingest_line(json!({"type": "result"}).to_string());
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["first"]);
    finishes(&c);
    // The second is the desktop's: offered to the window that queued it, which builds the line.
    let offers: Vec<Value> = received(&mut rx).into_iter().filter(|e| e["event"] == "chat.turn_ready").collect();
    assert_eq!(offers.len(), 1, "{offers:?}");
    let (qid, cid) = (offers[0]["params"]["qid"].as_str().unwrap().to_string(), offers[0]["params"]["cid"].clone());
    assert_eq!((cid, offers[0]["params"]["handle"].clone()), (json!("b"), json!(7)));
    assert!(written_lines(&mut stdin).is_empty(), "the third waits behind the offer");
    let line = json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "second"}]}}).to_string();
    // Only the window the offer went to may answer it.
    assert_eq!(c.write_turn(2, &qid, Some(vec![line.clone()]), true), Err(WriteRefused::TooLate));
    assert_eq!(c.write_turn(1, &qid, Some(vec![line]), true), Ok(()));
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["second"]);
    finishes(&c);
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["third"]);
}

#[test]
fn a_window_that_does_not_answer_is_replaced_by_the_daemon_for_plain_text_only() {
    let (c, mut stdin) = live();
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.enqueue(from_desktop(1, "plain", "just words", false)).unwrap();
    c.enqueue(from_desktop(1, "pictured", "look", true)).unwrap();
    c.enqueue(from_desktop(1, "command", "/compact", false)).unwrap();
    c.ingest_line(json!({"type": "result"}).to_string());
    assert_eq!(received(&mut rx).iter().filter(|e| e["event"] == "chat.turn_ready").count(), 1);
    assert!(written_lines(&mut stdin).is_empty(), "offered, waiting for the lines");
    // 16 s later the window has not answered: plain text is written by the daemon.
    c.tick(Instant::now() + Duration::from_secs(16));
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["just words"]);
    // A picture is offered next. The window is slow: it is not dropped, it is asked again.
    finishes(&c);
    let offered = received(&mut rx).into_iter().find(|e| e["event"] == "chat.turn_ready").expect("offered");
    let qid = offered["params"]["qid"].as_str().unwrap().to_string();
    c.tick(Instant::now() + Duration::from_secs(40));
    assert_eq!(c.queue_view()["items"][0]["needs_window"], true, "no answer: it waits for the window, visibly");
    assert!(queue_events(&mut rx).iter().all(|e| e.get("dropped").is_none()), "and is not dropped");
    assert_eq!(texts(&c), ["look", "/compact"]);
    c.tick(Instant::now() + Duration::from_secs(60));
    assert!(received(&mut rx).iter().any(|e| e["event"] == "chat.turn_ready" && e["params"]["qid"] == qid.as_str()), "asked again");
    assert!(written_lines(&mut stdin).is_empty());
}

#[test]
fn a_window_that_says_not_now_is_asked_again_quietly_and_one_that_does_not_have_it_lets_it_go() {
    let (c, mut stdin) = live();
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.enqueue(from_desktop(1, "pic", "look", true)).unwrap();
    c.enqueue(from_phone("p1", "after", "waits behind")).unwrap();
    c.ingest_line(json!({"type": "result"}).to_string());
    let qid = received(&mut rx).into_iter().find(|e| e["event"] == "chat.turn_ready").expect("offered")["params"]["qid"].as_str().unwrap().to_string();
    let (phone, mut prx) = client();
    watch(&c, 2, &phone, &json!("a"), None);
    received(&mut prx);
    // Replaying or loading: not now. It stays, and is offered again after a moment, with no news for anyone.
    for i in 0..3 {
        assert_eq!(c.decline_turn(1, &qid, true), Ok(()));
        assert!(received(&mut rx).iter().all(|e| e["event"] != "chat.turn_ready"), "not at once");
        c.tick(Instant::now() + Duration::from_secs(2 * (i + 1)));
        assert!(received(&mut rx).iter().any(|e| e["event"] == "chat.turn_ready"), "after a moment");
    }
    assert!(queue_events(&mut prx).is_empty(), "a queue that looks the same is not announced again");
    assert_eq!(texts(&c), ["look", "waits behind"]);
    assert!(written_lines(&mut stdin).is_empty());
    // It does not have the message at all (a reload lost it, building it failed): it is not held, and not offered again.
    assert_eq!(c.decline_turn(1, &qid, false), Ok(()));
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["waits behind"], "the queue goes on");
    let dropped = queue_events(&mut prx).into_iter().find_map(|e| e.get("dropped").cloned()).expect("dropped");
    assert_eq!((dropped[0]["cid"].clone(), dropped[0]["reason"].clone()), (json!("pic"), json!("declined")));
    // The note lasts, for a pane that comes back later.
    let (late, mut lrx) = client();
    watch(&c, 3, &late, &json!("b"), None);
    let (_, lines) = attached(&mut lrx);
    let note = lines.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| v["type"] == "kelpie_unsent").expect("a lasting note");
    assert_eq!((note["text"].clone(), note["reason"].clone(), note["images"].clone()), (json!("look"), json!("declined"), json!(["a.png"])), "its pictures are named too");
    assert_eq!(dropped[0]["images"], json!(["a.png"]));
    // Coming back does not bring it back.
    c.attach(1, &window, &json!(2));
    assert!(received(&mut rx).iter().all(|e| e["event"] != "chat.turn_ready"));
}

/// Offers `pic` to window 1, with a phone's message behind it and the phone watching.
fn offered_with_a_message_behind(c: &ChatSession) -> (String, Feed, Feed, ClientTx, ClientTx) {
    let ((window, mut rx), (phone, mut prx)) = (client(), client());
    c.attach(1, &window, &json!(1));
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.enqueue(from_desktop(1, "pic", "look", true)).unwrap();
    c.enqueue(from_phone("p1", "after", "waits behind")).unwrap();
    c.ingest_line(json!({"type": "result"}).to_string());
    let qid = received(&mut rx).into_iter().find(|e| e["event"] == "chat.turn_ready").expect("offered")["params"]["qid"].as_str().unwrap().to_string();
    watch(c, 2, &phone, &json!("a"), None);
    received(&mut prx);
    (qid, rx, prx, window, phone)
}

/// A message that cannot go, however often it is offered: it leaves, everyone is told, what waits behind it moves on, and the note lasts.
fn too_large_is_told_and_the_queue_moves(c: &ChatSession, stdin: &mut Stdin, prx: &mut Feed) {
    assert_eq!(written_lines(stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["waits behind"], "the queue goes on");
    let dropped = queue_events(prx).into_iter().find_map(|e| e.get("dropped").cloned()).expect("told");
    assert_eq!((dropped[0]["cid"].clone(), dropped[0]["reason"].clone(), dropped[0]["images"].clone()), (json!("pic"), json!("too_large"), json!(["a.png"])));
    let (late, mut lrx) = client();
    watch(c, 3, &late, &json!("b"), None);
    let (_, lines) = attached(&mut lrx);
    let note = lines.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| v["type"] == "kelpie_unsent").expect("a lasting note");
    assert_eq!((note["reason"].clone(), note["images"].clone()), (json!("too_large"), json!(["a.png"])));
}

#[test]
fn lines_over_the_limit_are_refused_and_the_message_leaves_the_queue_once_the_window_says_so() {
    let (c, mut stdin) = live();
    let (qid, mut rx, mut prx, _window, _phone) = offered_with_a_message_behind(&c);
    let over = "x".repeat(TURN_MAX + 1);
    let refused = c.queue_rpc(1, "chat.write_turn", &json!({"qid": qid, "lines": [over], "turn": true})).unwrap_err().to_string();
    assert_eq!(refused, "too_large");
    assert_eq!(texts(&c), ["look", "waits behind"], "nothing moved while the window undoes what it built");
    assert!(written_lines(&mut stdin).is_empty());
    assert_eq!(c.queue_rpc(1, "chat.write_turn", &json!({"qid": qid, "lines": null, "turn": false, "too_large": true})).unwrap(), json!(true));
    too_large_is_told_and_the_queue_moves(&c, &mut stdin, &mut prx);
    assert!(received(&mut rx).iter().any(|e| e["event"] == "chat.queue" && e["params"]["dropped"][0]["reason"] == "too_large"), "the window hears it too");
    // Asked again, there is nothing left of it.
    assert_eq!(c.queue_rpc(1, "chat.write_turn", &json!({"qid": qid, "lines": ["small"], "turn": true})).unwrap_err().to_string(), "too_late");
}

/// The refusal goes ahead of the next offer: a window undoing the big message's state cannot undo the next one's.
#[test]
fn the_next_desktop_message_is_offered_only_after_the_window_said_it_gave_up() {
    let (c, _stdin) = live();
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.enqueue(from_desktop(1, "pic", "look", true)).unwrap();
    c.enqueue(from_desktop(1, "next", "and this", true)).unwrap();
    c.ingest_line(json!({"type": "result"}).to_string());
    let offers = |rx: &mut Feed| received(rx).into_iter().filter(|e| e["event"] == "chat.turn_ready").map(|e| e["params"]["cid"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(offers(&mut rx), ["pic"]);
    let pic = c.queue_view()["items"][0]["qid"].as_str().unwrap().to_string();
    let over = "x".repeat(TURN_MAX + 1);
    assert_eq!(c.queue_rpc(1, "chat.write_turn", &json!({"qid": pic, "lines": [over], "turn": true})).unwrap_err().to_string(), "too_large");
    assert!(offers(&mut rx).is_empty(), "not yet");
    assert_eq!(c.queue_rpc(1, "chat.write_turn", &json!({"qid": pic, "lines": null, "turn": false, "too_large": true})).unwrap(), json!(true));
    assert_eq!(offers(&mut rx), ["next"]);
}

#[test]
fn a_window_whose_connection_refused_the_lines_says_so_and_the_message_leaves_the_queue() {
    let (c, mut stdin) = live();
    let (qid, _rx, mut prx, _window, _phone) = offered_with_a_message_behind(&c);
    assert_eq!(c.queue_rpc(1, "chat.write_turn", &json!({"qid": qid, "lines": null, "turn": false, "too_large": true})).unwrap(), json!(true));
    too_large_is_told_and_the_queue_moves(&c, &mut stdin, &mut prx);
}

#[test]
fn only_what_was_offered_to_this_window_can_be_called_too_large() {
    let (c, _stdin) = live();
    let (qid, _rx, _prx, _window, _phone) = offered_with_a_message_behind(&c);
    assert_eq!(c.turn_too_large(9, &qid), Err(WriteRefused::TooLate));
    assert_eq!(c.turn_too_large(1, "no-such"), Err(WriteRefused::TooLate));
    assert_eq!(texts(&c), ["look", "waits behind"]);
}

#[test]
fn plain_text_the_window_does_not_have_is_written_by_the_daemon() {
    let (c, mut stdin) = live();
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.enqueue(from_desktop(1, "w", "just words", false)).unwrap();
    let qid = received(&mut rx).into_iter().find(|e| e["event"] == "chat.turn_ready").expect("offered")["params"]["qid"].as_str().unwrap().to_string();
    assert_eq!(c.decline_turn(1, &qid, false), Ok(()));
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["just words"]);
}

#[test]
fn a_window_that_comes_back_is_offered_what_waited_for_it() {
    let (c, _stdin) = live();
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.enqueue(from_desktop(1, "pic", "look", true)).unwrap();
    received(&mut rx);
    // The pane is closed (detached) while the connection lives.
    c.detach(1);
    assert!(!c.info().waits_for_window);
    let told = c.tick(Instant::now() + Duration::from_secs(20)).expect("the session is told again");
    assert_eq!(c.queue_view()["items"][0]["needs_window"], true);
    assert!(told.waits_for_window, "the app hears of it with the session, outside the chat pane");
    c.attach(1, &window, &json!(2));
    assert!(received(&mut rx).iter().any(|e| e["event"] == "chat.turn_ready"), "offered again at once");
    assert_eq!(c.queue_view()["items"][0]["needs_window"], false);
    assert!(!c.info().waits_for_window);
}

#[test]
fn once_the_windows_connection_is_gone_plain_text_is_written_and_the_rest_is_dropped_and_noted_in_the_log() {
    let (c, mut stdin) = live();
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.enqueue(from_desktop(3, "pic", "a picture", true)).unwrap();
    c.enqueue(from_desktop(3, "words", "plain words", false)).unwrap();
    c.enqueue(from_phone("p1", "ph", "from the phone")).unwrap();
    c.client_gone(3);
    c.ingest_line(json!({"type": "result"}).to_string());
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["plain words"]);
    let (phone, mut rx) = client();
    watch(&c, 1, &phone, &json!("a"), None);
    let (_, lines) = attached(&mut rx);
    let note = lines.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| v["type"] == "kelpie_unsent").expect("a lasting note");
    assert_eq!((note["text"].clone(), note["reason"].clone(), note["cid"].clone()), (json!("a picture"), json!("needs_window"), json!("pic")));
    assert_eq!(texts(&c), ["from the phone"]);
    finishes(&c);
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["from the phone"], "the phone's message was not held up");
}

#[test]
fn a_cancel_by_the_other_side_is_told_to_the_one_whose_message_it_was() {
    let (c, _stdin) = live();
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    let a = c.enqueue(from_phone("p1", "a", "mine")).unwrap();
    let b = c.enqueue(from_phone("p1", "b", "also mine")).unwrap();
    let d = c.enqueue(from_desktop(1, "d", "desk", false)).unwrap();
    received(&mut rx);
    c.cancel(&a.qid).unwrap();
    let dropped = queue_events(&mut rx).last().unwrap()["dropped"][0].clone();
    assert_eq!((dropped["cid"].clone(), dropped["reason"].clone(), dropped["cancelled_by"]["id"].clone(), dropped["text"].clone()), (json!("a"), json!("cancelled"), json!("desktop"), json!("mine")));
    c.cancel_by(&d.qid, &By { id: "p2".into(), name: "Other phone".into() }).unwrap();
    let dropped = queue_events(&mut rx).last().unwrap()["dropped"][0].clone();
    assert_eq!((dropped["cid"].clone(), dropped["cancelled_by"]["name"].clone()), (json!("d"), json!("Other phone")));
    // One's own cancel is not news.
    c.cancel_by(&b.qid, &By { id: "p1".into(), name: "Phone p1".into() }).unwrap();
    assert!(queue_events(&mut rx).last().unwrap().get("dropped").is_none());
    // Every cancel by the other side is also noted in the log, for a sender that was not there to hear it: a chat pane
    // closed meanwhile, or a phone that was offline (it finds its own `cid` there when it comes back). A self-cancel is not.
    let (late, mut lrx) = client();
    watch(&c, 3, &late, &json!("b"), None);
    let (_, lines) = attached(&mut lrx);
    let notes: Vec<Value> = lines.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["type"] == "kelpie_unsent").collect();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert_eq!((notes[0]["cid"].clone(), notes[0]["reason"].clone(), notes[0]["by"].clone(), notes[0]["cancelled_by"]["id"].clone(), notes[0]["text"].clone()), (json!("a"), json!("cancelled"), json!("phone"), json!("desktop"), json!("mine")));
    assert_eq!((notes[1]["cid"].clone(), notes[1]["reason"].clone(), notes[1]["by"].clone(), notes[1]["cancelled_by"]["name"].clone(), notes[1]["text"].clone()), (json!("d"), json!("cancelled"), json!("desktop"), json!("Other phone"), json!("desk")));
}

#[test]
fn a_phone_that_was_offline_when_its_message_was_cancelled_finds_out_from_the_log() {
    let (c, _stdin) = live();
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    // The phone queued it, then lost its connection.
    let (phone, mut prx) = client();
    watch(&c, 4, &phone, &json!("a"), None);
    let (_, before) = attached(&mut prx);
    let seq_before = c.inner.lock().seq;
    let q = c.enqueue(from_phone("p1", "gone-offline", "keep my words")).unwrap();
    c.detach(4);
    drop(prx);
    c.cancel(&q.qid).unwrap();
    // It comes back, from where it was: the delta has the note, with its own cid, and the queue no longer lists it.
    let (back, mut brx) = client();
    watch(&c, 4, &back, &json!("b"), Some(seq_before));
    let (reply, lines) = attached(&mut brx);
    assert_eq!(reply["result"]["mode"], "delta");
    let note = lines.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| v["type"] == "kelpie_unsent").expect("the note is in the log");
    assert_eq!((note["cid"].clone(), note["reason"].clone(), note["cancelled_by"]["id"].clone(), note["text"].clone()), (json!("gone-offline"), json!("cancelled"), json!("desktop"), json!("keep my words")));
    assert!(before.iter().all(|l| !l.contains("kelpie_unsent")));
    assert_eq!(c.sent_state("p1", "gone-offline").map(|s| s.1), Some(State::Cancelled));
}

#[test]
fn a_message_is_refused_when_the_device_has_lost_its_permission_by_the_time_the_queue_is_locked() {
    let (c, mut stdin) = live();
    assert_eq!(c.enqueue_if(from_phone("p1", "a", "too late"), &|| false).unwrap_err(), Refused::ReadOnly);
    assert!(texts(&c).is_empty() && written_lines(&mut stdin).is_empty());
    assert_eq!(c.sent_state("p1", "a"), None, "and it is remembered as nothing");
    assert!(c.enqueue_if(from_phone("p1", "b", "allowed"), &|| true).is_ok());
}

// Claude Code 2.1.325's lines (C:\Temp\steer-probe): a user line written during a run is echoed (`isReplay`) when the CLI
// reads it; one it has not read when the run ends (by itself or by a stop) gets a run of its own at once, after the `result`.
fn said(text: &str) -> Vec<u8> {
    format!("{}\n", json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})).into_bytes()
}
fn echoed(text: &str) -> String {
    json!({"type": "user", "isReplay": true, "message": {"role": "user", "content": [{"type": "text", "text": text}]}}).to_string()
}
const INIT: &str = r#"{"type":"system","subtype":"init","session_id":"c1"}"#;
const SUCCESS: &str = r#"{"type":"result","subtype":"success","is_error":false}"#;
const STOPPED: &str = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":null,"stop_reason":"tool_use","errors":["[ede_diagnostic] result_type=user last_content_type=n/a stop_reason=tool_use"]}"#;
const INTERRUPT: &str = "{\"type\":\"control_request\",\"request_id\":\"kelpie-interrupt-1\",\"request\":{\"subtype\":\"interrupt\"}}\n";
const TOOL_USE: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{}}]}}"#;

fn status(c: &ChatSession) -> Status {
    c.inner.lock().activity.status(Instant::now())
}

#[test]
fn a_result_claude_follows_with_a_message_it_had_not_read_does_not_end_the_turn() {
    let (c, mut stdin) = live();
    c.input(said("describe a river"));
    c.ingest_line(echoed("describe a river"));
    c.ingest_line(TOOL_USE.into());
    // Said during the run, and the run ends before Claude reads it.
    c.input(said("also say BANANA"));
    c.enqueue(from_phone("p1", "a", "after it")).unwrap();
    written_lines(&mut stdin);
    c.ingest_line(SUCCESS.into());
    c.tick(Instant::now());
    assert_eq!(status(&c), Status::Working, "Claude goes on with it");
    assert_eq!(c.queue_view()["in_flight"], true);
    assert!(written_lines(&mut stdin).is_empty(), "nothing is written into the turn that goes on");
    c.ingest_line(INIT.into());
    c.ingest_line(echoed("also say BANANA"));
    c.ingest_line(SUCCESS.into());
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["after it"], "the turn is over now");
}

#[test]
fn a_message_read_during_the_run_lets_its_result_end_the_turn() {
    let (c, _stdin) = live();
    c.input(said("one"));
    c.ingest_line(echoed("one"));
    c.ingest_line(TOOL_USE.into());
    c.input(said("two"));
    c.ingest_line(echoed("two"));
    c.ingest_line(SUCCESS.into());
    assert_eq!(status(&c), Status::Idle);
}

#[test]
fn a_stop_with_a_message_written_before_it_keeps_the_turn_going_and_is_no_failure() {
    let (c, _stdin) = live();
    c.input(said("sleep three times"));
    c.ingest_line(echoed("sleep three times"));
    c.ingest_line(TOOL_USE.into());
    c.input(said("also say BANANA"));
    c.input(INTERRUPT.as_bytes().to_vec());
    c.ingest_line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"kelpie-interrupt-1"}}"#.into());
    c.ingest_line(r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user for tool use]"}]}}"#.into());
    c.ingest_line(STOPPED.into());
    assert_eq!(status(&c), Status::Working);
    assert!(!c.inner.lock().activity.failed);
    assert!(c.inner.lock().q.stopped_at.is_none(), "the stopped run is over; what runs now is the message");
    c.ingest_line(INIT.into());
    c.ingest_line(echoed("also say BANANA"));
    c.ingest_line(SUCCESS.into());
    assert_eq!(status(&c), Status::Idle);
}

#[test]
fn a_stop_is_no_failure_and_a_run_that_fails_by_itself_is_one() {
    let (c, _stdin) = live();
    c.input(said("go"));
    c.ingest_line(TOOL_USE.into());
    c.input(INTERRUPT.as_bytes().to_vec());
    c.ingest_line(STOPPED.into());
    assert_eq!(status(&c), Status::Idle);
    assert!(!c.inner.lock().activity.failed, "the person stopped it");

    let (f, _fstdin) = live();
    f.input(said("go"));
    f.ingest_line(TOOL_USE.into());
    f.ingest_line(STOPPED.into());
    assert!(f.inner.lock().activity.failed, "nobody stopped it");
}

#[test]
fn a_held_result_claude_printed_nothing_after_ends_the_turn_after_a_grace() {
    let (c, mut stdin) = live();
    c.input(said("one"));
    c.ingest_line(TOOL_USE.into());
    c.input(said("never read"));
    c.enqueue(from_phone("p1", "a", "waiting")).unwrap();
    written_lines(&mut stdin);
    c.ingest_line(SUCCESS.into());
    c.tick(Instant::now() + Duration::from_secs(5));
    assert!(written_lines(&mut stdin).is_empty());
    c.tick(Instant::now() + steers::GRACE + Duration::from_secs(1));
    assert_eq!(status(&c), Status::Idle);
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["waiting"]);
}

#[test]
fn stderr_or_a_stop_answered_after_a_held_result_does_not_hold_the_queue_for_ever() {
    let (c, mut stdin) = live();
    c.input(said("one"));
    c.ingest_line(TOOL_USE.into());
    c.input(said("echo lost"));
    c.enqueue(from_phone("p1", "a", "waiting")).unwrap();
    written_lines(&mut stdin);
    c.ingest_line(SUCCESS.into());
    // Neither is a sign that Claude went on: a line on stderr, and a Stop it acknowledged with nothing running.
    c.ingest_line(json!({"type": "kelpie_stderr", "text": "warning"}).to_string());
    c.ingest_line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"kelpie-interrupt-1"}}"#.into());
    c.tick(Instant::now() + steers::GRACE + Duration::from_secs(1));
    assert_eq!(status(&c), Status::Idle);
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["waiting"]);
}

#[test]
fn a_stop_that_takes_longer_than_the_queue_s_grace_is_still_no_failure() {
    let (c, _stdin) = live();
    c.input(said("go"));
    c.ingest_line(TOOL_USE.into());
    c.input(INTERRUPT.as_bytes().to_vec());
    // The tool keeps printing for a while; the queue's own wait for the stop is over meanwhile.
    c.ingest_line(r#"{"type":"stream_event","event":{"type":"content_block_delta"}}"#.into());
    c.tick(Instant::now() + queue::STOP_GRACE + Duration::from_secs(1));
    c.ingest_line(STOPPED.into());
    assert!(!c.inner.lock().activity.failed);
}

#[test]
fn a_stop_written_before_the_run_s_init_is_still_that_run_s_stop() {
    let (c, _stdin) = live();
    c.input(said("go"));
    c.input(INTERRUPT.as_bytes().to_vec());
    c.ingest_line(INIT.into());
    c.ingest_line(STOPPED.into());
    assert!(!c.inner.lock().activity.failed);
}

#[test]
fn a_held_error_that_claude_does_not_follow_ends_the_turn_failed() {
    let (c, _stdin) = live();
    c.input(said("go"));
    c.ingest_line(TOOL_USE.into());
    c.input(said("never read"));
    c.ingest_line(r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#.into());
    assert!(!c.inner.lock().activity.failed, "held: Claude may go on");
    c.tick(Instant::now() + steers::GRACE + Duration::from_secs(1));
    assert_eq!(status(&c), Status::Idle);
    assert!(c.inner.lock().activity.failed);
}

#[test]
fn a_picture_alone_sent_during_the_turn_is_not_read_by_the_echo_of_the_one_that_started_it() {
    let (c, mut stdin) = live();
    let picture = |text: &str| {
        let mut content = vec![json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}})];
        if !text.is_empty() {
            content.push(json!({"type": "text", "text": text}));
        }
        content
    };
    let line = |content: Vec<Value>| format!("{}\n", json!({"type": "user", "message": {"role": "user", "content": content}})).into_bytes();
    let echo = |content: Vec<Value>| json!({"type": "user", "isReplay": true, "message": {"role": "user", "content": content}}).to_string();
    c.input(line(picture("")));
    c.ingest_line(TOOL_USE.into());
    c.input(line(picture("")));
    c.enqueue(from_phone("p1", "a", "after both")).unwrap();
    written_lines(&mut stdin);
    // The first picture's echo comes late, after the second was written.
    c.ingest_line(echo(picture("")));
    c.ingest_line(SUCCESS.into());
    assert_eq!(status(&c), Status::Working, "the second picture is still unread");
    assert!(written_lines(&mut stdin).is_empty());
    c.ingest_line(INIT.into());
    c.ingest_line(echo(picture("")));
    c.ingest_line(SUCCESS.into());
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["after both"]);
}

#[test]
fn an_agent_left_working_by_a_late_chunk_does_not_hold_the_queue_for_ever() {
    let (c, mut stdin) = live();
    // The turn is over, and a chunk after its result left the last classified line a working one: nothing is in flight.
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    assert_eq!(c.enqueue(from_phone("p1", "a", "stuck behind")).unwrap().state, State::Queued);
    c.tick(Instant::now() + Duration::from_secs(59));
    assert!(written_lines(&mut stdin).is_empty(), "a minute of silence first");
    c.tick(Instant::now() + queue::STALE_WORKING + Duration::from_secs(1));
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["stuck behind"]);
}

#[test]
fn a_turn_in_flight_or_a_question_to_the_person_is_never_taken_for_stuck() {
    let (c, mut stdin) = live();
    c.enqueue(from_phone("p1", "a", "long job")).unwrap();
    c.enqueue(from_phone("p1", "b", "next")).unwrap();
    written_lines(&mut stdin);
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.tick(Instant::now() + Duration::from_secs(600));
    assert!(written_lines(&mut stdin).is_empty(), "a long, silent turn that we started runs on");
    assert_eq!(c.queue_view()["in_flight"], true);

    let (w, mut wstdin) = live();
    w.ingest_line(permission_request("r1"));
    w.enqueue(from_phone("p1", "a", "behind a question")).unwrap();
    w.tick(Instant::now() + Duration::from_secs(600));
    assert!(written_lines(&mut wstdin).is_empty(), "a question for the person is not idle");
}

#[test]
fn a_stop_the_agent_never_answers_lets_the_queue_go_on_and_one_it_answers_is_left_alone() {
    let (c, mut stdin) = live();
    c.enqueue(from_phone("p1", "a", "hung")).unwrap();
    c.enqueue(from_phone("p1", "b", "next")).unwrap();
    written_lines(&mut stdin);
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    let turns_before = c.inner.lock().activity.turn_seq;
    assert_eq!(c.stop(By { id: "p1".into(), name: "P".into() }), Stopped::Done);
    written_lines(&mut stdin);
    c.tick(Instant::now() + Duration::from_secs(10));
    assert_eq!(c.queue_view()["in_flight"], true, "not yet: a stop takes its time");
    c.tick(Instant::now() + queue::STOP_GRACE + Duration::from_secs(1));
    assert_eq!(c.queue_view()["in_flight"], false, "thirty seconds without a word: not running anything");
    // Only the queue let go: the session's status, turns and notifications are the agent's own.
    {
        let g = c.inner.lock();
        assert!(matches!(g.activity.hook, Some((Status::Working, _))), "no Idle was made up");
        assert_eq!(g.activity.turn_seq, turns_before, "no turn was counted");
    }
    c.resume();
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["next"]);

    // A stopped turn that printed anything (an acknowledgement that is not a result) is still running: it is left to end.
    let (s, mut sstdin) = live();
    s.enqueue(from_phone("p1", "a", "slow to stop")).unwrap();
    s.enqueue(from_phone("p1", "b", "after it")).unwrap();
    written_lines(&mut sstdin);
    s.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    s.stop(By { id: "p1".into(), name: "P".into() });
    s.ingest_line(json!({"type": "control_response", "response": {"subtype": "success", "request_id": "x", "response": {}}}).to_string());
    s.resume();
    s.tick(Instant::now() + queue::STOP_GRACE + Duration::from_secs(5));
    assert_eq!(s.queue_view()["in_flight"], true);
    assert!(written_lines(&mut sstdin).iter().all(|l| l["type"] != "user"), "nothing is written into a turn that is still stopping");
    s.ingest_line(json!({"type": "result"}).to_string());
    assert_eq!(written_lines(&mut sstdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["after it"], "once it ended");

    // An agent that does answer its stop ends the turn itself, and nothing is forced.
    let (d, mut dstdin) = live();
    d.enqueue(from_phone("p1", "a", "ok")).unwrap();
    d.enqueue(from_phone("p1", "b", "after")).unwrap();
    written_lines(&mut dstdin);
    d.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    d.stop(By { id: "p1".into(), name: "P".into() });
    d.ingest_line(json!({"type": "result"}).to_string());
    d.tick(Instant::now() + Duration::from_secs(30));
    assert!(written_lines(&mut dstdin).iter().all(|l| l["type"] != "user"), "still paused: it stopped, as asked");
    assert_eq!(d.queue_view()["paused"], true);
}

#[test]
fn nothing_is_taken_for_an_agent_that_cannot_be_written_to_and_a_codex_stop_still_pauses() {
    let (c, _stdin) = live();
    c.close_stdin();
    assert_eq!(c.enqueue(from_phone("p1", "a", "x")).unwrap_err(), Refused::Exited);

    let (x, mut xstdin) = live_of("codex");
    x.ingest_line(json!({"id": "kelpie-thread", "result": {"thread": {"id": "T1"}}}).to_string());
    x.enqueue(from_phone("p1", "a", "go")).unwrap();
    x.enqueue(from_phone("p1", "b", "then")).unwrap();
    written_lines(&mut xstdin);
    assert_eq!(x.stop(By { id: "p1".into(), name: "P".into() }), Stopped::Nothing, "no turn id yet: no line");
    assert_eq!(x.queue_view()["paused"], true, "but stopping means wait");
}

#[test]
fn with_no_window_at_all_a_desktop_message_is_plain_text_or_not_sent() {
    let (c, mut stdin) = live();
    c.enqueue(from_desktop(5, "a", "from a closed window", false)).unwrap();
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["from a closed window"]);
    finishes(&c);
    let (observer, mut rx) = client();
    watch(&c, 2, &observer, &json!("a"), None);
    received(&mut rx);
    // Its connection may still be there (a closed pane): the picture waits, visibly.
    c.enqueue(from_desktop(5, "b", "a picture", true)).unwrap();
    let events = queue_events(&mut rx);
    assert_eq!(events.last().unwrap()["items"][0]["needs_window"], true, "{events:?}");
    assert!(written_lines(&mut stdin).is_empty());
    // The connection goes: dropped.
    c.client_gone(5);
    let events = queue_events(&mut rx);
    assert_eq!(events.last().unwrap()["dropped"][0]["reason"], "needs_window", "{events:?}");
}

#[test]
fn a_retry_gets_the_state_of_the_first_try_and_no_second_message() {
    let (c, mut stdin) = live();
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    let first = c.enqueue(from_phone("p1", "c1", "once")).unwrap();
    let again = c.enqueue(from_phone("p1", "c1", "once")).unwrap();
    assert_eq!((again.qid.clone(), again.state, again.dup), (first.qid.clone(), State::Queued, true));
    assert_eq!(texts(&c), ["once"]);
    c.ingest_line(json!({"type": "result"}).to_string());
    let late = c.enqueue(from_phone("p1", "c1", "once")).unwrap();
    assert_eq!((late.qid, late.state, late.dup), (first.qid, State::Sent, true));
    assert_eq!(written_lines(&mut stdin).len(), 1, "one turn reached the agent");
    // Another device's message with the same cid is another message.
    assert!(!c.enqueue(from_phone("p2", "c1", "other")).unwrap().dup);
    assert_eq!(c.sent_state("p1", "c1").map(|s| s.1), Some(State::Sent));
}

#[test]
fn either_side_may_cancel_a_waiting_message_and_a_written_one_is_too_late() {
    let (c, mut stdin) = live();
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    let a = c.enqueue(from_phone("p1", "a", "from the phone")).unwrap();
    let b = c.enqueue(from_desktop(1, "b", "from the desktop", false)).unwrap();
    let d = c.enqueue(from_phone("p1", "d", "keep")).unwrap();
    received(&mut rx);
    assert_eq!(c.cancel(&a.qid), Ok(()), "the desktop cancels a phone's");
    assert_eq!(c.cancel(&b.qid), Ok(()), "and a phone cancels the desktop's");
    assert_eq!(c.cancel(&b.qid), Err(TooLate), "once");
    assert_eq!(queue_events(&mut rx).last().unwrap()["items"].as_array().unwrap().len(), 1);
    assert_eq!(c.sent_state("p1", "a").map(|s| s.1), Some(State::Cancelled));
    c.ingest_line(json!({"type": "result"}).to_string());
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["keep"]);
    assert_eq!(c.cancel(&d.qid), Err(TooLate), "written");
    assert_eq!(c.cancel("q404"), Err(TooLate));
    // An offered entry is on its way to being written.
    finishes(&c);
    let o = c.enqueue(from_desktop(1, "o", "offered", false)).unwrap();
    assert!(received(&mut rx).iter().any(|e| e["event"] == "chat.turn_ready"));
    assert_eq!(c.cancel(&o.qid), Err(TooLate));
}

#[test]
fn send_now_moves_to_the_front_and_the_desktop_can_take_a_message_to_steer_it() {
    let (c, mut stdin) = live();
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.enqueue(from_phone("p1", "a", "one")).unwrap();
    let b = c.enqueue(from_phone("p1", "b", "two")).unwrap();
    let t = c.enqueue(from_phone("p1", "t", "steer me")).unwrap();
    c.front(&b.qid, false).unwrap();
    assert_eq!(texts(&c), ["two", "one", "steer me"]);
    assert_eq!(c.take(&t.qid), Ok(()));
    assert_eq!(c.sent_state("p1", "t").map(|s| s.1), Some(State::Sent), "taken: the desktop sends it itself");
    assert_eq!(c.take(&t.qid), Err(TooLate));
    c.ingest_line(json!({"type": "result"}).to_string());
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["two"]);

}

#[test]
fn send_now_during_a_turn_interrupts_without_leaving_the_queue_paused() {
    let (c, mut stdin) = live();
    c.enqueue(from_phone("p1", "run", "long job")).unwrap();
    let b = c.enqueue(from_phone("p1", "b", "urgent")).unwrap();
    c.enqueue(from_phone("p1", "c", "later")).unwrap();
    written_lines(&mut stdin);
    c.front(&b.qid, true).unwrap();
    c.input(format!("{}\n", json!({"type": "control_request", "request_id": "kelpie-interrupt-1", "request": {"subtype": "interrupt"}})).into_bytes());
    assert_eq!(c.queue_view()["paused"], false);
    finishes(&c);
    assert_eq!(written_lines(&mut stdin).iter().filter(|l| l["type"] == "user").map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["urgent"]);
}

#[test]
fn a_turn_line_written_by_someone_else_is_a_turn_in_flight_and_an_interrupt_makes_the_queue_wait() {
    let (c, mut stdin) = live();
    // An older app, or an adapter's own queue, writes a turn straight to the agent: observed, not blocked.
    c.input(format!("{}\n", json!({"type": "user", "message": {"role": "user", "content": "raw"}})).into_bytes());
    assert_eq!(written_lines(&mut stdin).len(), 1);
    assert_eq!(c.queue_view()["in_flight"], true);
    assert_eq!(c.enqueue(from_phone("p1", "a", "behind it")).unwrap().state, State::Queued);
    // The interrupt of the desktop's own adapter pauses a queue with something in it.
    c.input(format!("{}\n", json!({"type": "control_request", "request_id": "kelpie-interrupt-1", "request": {"subtype": "interrupt"}})).into_bytes());
    assert_eq!(c.queue_view()["paused"], true);
    finishes(&c);
    assert_eq!(c.queue_view()["in_flight"], false);
    assert!(written_lines(&mut stdin).iter().all(|l| l["type"] != "user"), "paused: nothing is written");
    c.resume();
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["behind it"]);
}

#[test]
fn an_error_answer_to_the_turns_request_or_the_process_ending_ends_the_turn() {
    let (c, mut stdin) = live_of("codex");
    c.ingest_line(json!({"id": "kelpie-thread", "result": {"thread": {"id": "T1"}}}).to_string());
    c.enqueue(from_phone("p1", "a", "one")).unwrap();
    c.enqueue(from_phone("p1", "b", "two")).unwrap();
    let id = written_lines(&mut stdin)[0]["id"].clone();
    assert_eq!(c.queue_view()["in_flight"], true);
    c.ingest_line(json!({"id": "something-else", "error": {"message": "no"}}).to_string());
    assert_eq!(c.queue_view()["in_flight"], true, "another request's error is not this turn's");
    c.ingest_line(json!({"id": id, "error": {"message": "thread gone"}}).to_string());
    assert_eq!(written_lines(&mut stdin)[0]["params"]["input"][0]["text"], "two", "the next goes out");

    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    received(&mut rx);
    c.enqueue(from_phone("p1", "c", "three")).unwrap();
    {
        let mut g = c.inner.lock();
        g.alive = false;
        c.end_queue(&mut g, "exited");
    }
    let events = queue_events(&mut rx);
    let last = events.last().unwrap();
    assert_eq!((last["items"].as_array().unwrap().len(), last["in_flight"].clone(), last["dropped"][0]["text"].clone(), last["dropped"][0]["reason"].clone()), (0, json!(false), json!("three"), json!("exited")));
}

#[test]
fn a_turn_that_draws_no_answer_does_not_hold_the_queue_for_ever() {
    let (c, mut stdin) = live();
    c.enqueue(from_phone("p1", "a", "one")).unwrap();
    c.enqueue(from_phone("p1", "b", "two")).unwrap();
    written_lines(&mut stdin);
    c.tick(Instant::now() + Duration::from_secs(10));
    assert_eq!(c.queue_view()["in_flight"], true);
    c.tick(Instant::now() + queue::FLIGHT_WATCHDOG + Duration::from_secs(1));
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["two"], "cleared, and the next goes out");

    // One that is being answered is not given up on.
    let (c, mut stdin) = live();
    c.enqueue(from_phone("p1", "a", "one")).unwrap();
    c.enqueue(from_phone("p1", "b", "two")).unwrap();
    written_lines(&mut stdin);
    c.ingest_line(json!({"type": "system", "subtype": "init"}).to_string());
    c.tick(Instant::now() + queue::FLIGHT_WATCHDOG + Duration::from_secs(1));
    assert!(written_lines(&mut stdin).is_empty());
}

#[test]
fn a_revoked_device_loses_what_it_had_waiting_but_its_running_turn_goes_on() {
    let (c, mut stdin) = live();
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.enqueue(from_phone("p1", "run", "running")).unwrap();
    c.enqueue(from_phone("p1", "a", "waiting")).unwrap();
    c.enqueue(from_phone("p2", "b", "other phone")).unwrap();
    c.enqueue(from_desktop(1, "d", "desktop", false)).unwrap();
    received(&mut rx);
    c.drop_device("p1", "revoked");
    let events = queue_events(&mut rx);
    assert_eq!((events[0]["dropped"][0]["text"].clone(), events[0]["dropped"][0]["reason"].clone()), (json!("waiting"), json!("revoked")));
    assert_eq!(texts(&c), ["other phone", "desktop"]);
    assert_eq!(c.queue_view()["in_flight"], true, "the turn already written runs on");
    assert_eq!(c.sent_state("p1", "a").map(|s| s.1), Some(State::Dropped));
    assert_eq!(written_lines(&mut stdin).len(), 1);
}

#[test]
fn the_acp_stop_cancels_what_the_agent_asked_and_closes_every_card() {
    let (c, mut stdin) = live_of("omp");
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.ingest_line(json!({"jsonrpc": "2.0", "id": "kelpie-session", "result": {"sessionId": "S1"}}).to_string());
    c.enqueue(from_phone("p1", "a", "work")).unwrap();
    c.enqueue(from_phone("p1", "b", "next")).unwrap();
    written_lines(&mut stdin);
    c.ingest_line(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "S1", "update": {"sessionUpdate": "agent_message_chunk"}}}).to_string());
    asks_rpc(&c, json!(7));
    c.ingest_line(json!({"jsonrpc": "2.0", "id": 8, "method": "elicitation/create", "params": {}}).to_string());
    // A request for a file is the client's, not a question.
    c.ingest_line(json!({"jsonrpc": "2.0", "id": 9, "method": "fs/read_text_file", "params": {}}).to_string());
    received(&mut rx);
    written_lines(&mut stdin);

    assert_eq!(c.stop(By { id: "p1".into(), name: "Pixel".into() }), Stopped::Done);
    let written = written_lines(&mut stdin);
    assert!(written.iter().any(|l| l["method"] == "session/cancel" && l["params"]["sessionId"] == "S1"), "{written:?}");
    let cancelled = |id: i64| written.iter().find(|l| l["id"] == json!(id) && l.get("result").is_some()).cloned();
    assert_eq!(cancelled(7).unwrap()["result"], json!({"outcome": {"outcome": "cancelled"}}));
    assert_eq!(cancelled(8).unwrap()["result"], json!({"action": "cancel"}));
    assert!(cancelled(9).is_none(), "the file request is not answered by a stop");
    // The answer the stop gave counts like any other and is in the log, under who stopped; a permission's
    // `cancelled` is nobody's answer, so it stays out.
    let answers = logged_answers(&c);
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!((answers[0]["request_id"].clone(), answers[0]["by"].clone(), answers[0]["answered_by"].clone()), (json!(8), json!("phone"), json!("Pixel")));
    assert_eq!(answers[0]["answer"], json!({"result": {"action": "cancel"}}));
    let events = received(&mut rx);
    let resolved: Vec<&Value> = events.iter().filter(|e| e["event"] == "chat.resolved").collect();
    assert_eq!(resolved.len(), 2, "{events:?}");
    assert!(resolved.iter().all(|e| e["params"]["by"] == "phone" && e["params"]["answered_by"] == "Pixel" && e["params"]["dropped"] == false));
    assert_eq!(c.queue_view()["paused"], true, "a queue with something in it waits");
    // A second stop within a second is the same stop.
    assert_eq!(c.stop(By { id: "p1".into(), name: "Pixel".into() }), Stopped::Done);
    assert!(written_lines(&mut stdin).is_empty());
    // The desktop's own late answer to a request the stop closed is dropped like any second answer.
    c.input(format!("{}\n", json!({"jsonrpc": "2.0", "id": 7, "result": {"outcome": {"outcome": "cancelled"}}})).into_bytes());
    assert!(written_lines(&mut stdin).is_empty());
}

#[test]
fn a_stop_with_nothing_running_does_nothing_and_a_claude_stop_is_an_interrupt() {
    let (c, mut stdin) = live();
    assert_eq!(c.stop(By { id: "p1".into(), name: "P".into() }), Stopped::Nothing);
    assert!(written_lines(&mut stdin).is_empty());
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    assert_eq!(c.stop(By { id: "p1".into(), name: "P".into() }), Stopped::Done);
    let stop = written_lines(&mut stdin);
    assert_eq!((stop[0]["type"].clone(), stop[0]["request"]["subtype"].clone()), (json!("control_request"), json!("interrupt")));
    assert!(stop[0]["request_id"].as_str().unwrap().starts_with("kelpie-interrupt-"), "the adapter ignores an error answer to these");
}

#[test]
fn the_log_shows_a_sent_message_even_when_the_agent_does_not_echo_it_and_a_phone_starting_over_gets_it() {
    let (c, _stdin) = live_of("omp");
    c.ingest_line(json!({"jsonrpc": "2.0", "id": "kelpie-session", "result": {"sessionId": "S1"}}).to_string());
    c.enqueue(from_phone("p1", "a", "über prompt")).unwrap();
    c.enqueue(from_desktop(3, "d", "from the keyboard", false)).unwrap();
    for i in 0..50 {
        c.ingest_line(json!({"type": "noise", "n": i}).to_string());
    }
    let (phone, mut rx) = client();
    watch(&c, 1, &phone, &json!("a"), None);
    let lines = attached(&mut rx).1;
    let sent: Vec<Value> = lines.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["type"] == "kelpie_sent").collect();
    assert_eq!(sent.len(), 1, "the desktop's message is still waiting");
    assert_eq!((sent[0]["text"].clone(), sent[0]["name"].clone()), (json!("über prompt"), json!("Phone p1")));
    // Long text is cut in the log at 64 KiB.
    let big = "x".repeat(queue::MAX_DESKTOP_TEXT / 8);
    let (c, _stdin) = live();
    c.enqueue(from_desktop(3, "big", &big, false)).unwrap();
    let (phone, mut rx) = client();
    watch(&c, 1, &phone, &json!("a"), None);
    let logged = attached(&mut rx).1.into_iter().find(|l| l.contains("kelpie_sent")).unwrap();
    assert!(serde_json::from_str::<Value>(&logged).unwrap()["text"].as_str().unwrap().len() == SENT_TEXT_MAX);
}

#[test]
fn a_command_the_window_runs_itself_is_written_but_is_not_a_message() {
    let (c, mut stdin) = live_of("omp");
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    c.ingest_line(json!({"jsonrpc": "2.0", "id": "kelpie-session", "result": {"sessionId": "S1"}}).to_string());
    c.enqueue(from_desktop(1, "n", "/new", false)).unwrap();
    let offer = received(&mut rx).into_iter().find(|e| e["event"] == "chat.turn_ready").expect("offered");
    let qid = offer["params"]["qid"].as_str().unwrap().to_string();
    let open = json!({"jsonrpc": "2.0", "id": "kelpie-session-new", "method": "session/new", "params": {"cwd": ".", "mcpServers": []}}).to_string();
    assert_eq!(c.write_turn(1, &qid, Some(vec![open]), false), Ok(()));
    assert_eq!(written_lines(&mut stdin)[0]["method"], "session/new");
    assert_eq!(c.queue_view()["in_flight"], false, "no turn runs");
    let (phone, mut prx) = client();
    watch(&c, 2, &phone, &json!("a"), None);
    assert!(!attached(&mut prx).1.iter().any(|l| l.contains("kelpie_sent")), "not a message: not in the log");
    // The old session is wrong until the new one is named: a message waits for it.
    assert_eq!(c.enqueue(from_phone("p1", "a", "hi")).unwrap().state, State::Queued);
    c.ingest_line(json!({"jsonrpc": "2.0", "id": "kelpie-session-new", "result": {"sessionId": "S2"}}).to_string());
    let prompt = written_lines(&mut stdin);
    assert_eq!(prompt[0]["params"]["sessionId"], "S2");
}

#[test]
fn letting_go_of_a_hold_lets_the_queue_go_on() {
    let (c, mut stdin) = live();
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.enqueue(from_phone("p1", "a", "waiting")).unwrap();
    c.hold(true);
    c.ingest_line(json!({"type": "result"}).to_string());
    assert!(written_lines(&mut stdin).is_empty());
    // The hand-off failed: the chat stays what it was.
    c.hold(false);
    assert_eq!(written_lines(&mut stdin).iter().map(|l| text_of(l).to_string()).collect::<Vec<_>>(), ["waiting"]);
}

#[test]
fn a_new_attach_is_told_what_waits() {
    let (c, _stdin) = live();
    c.ingest_line(json!({"type": "assistant", "message": {}}).to_string());
    c.enqueue(from_phone("p1", "a", "waiting")).unwrap();
    c.stop(By::desktop());
    let (window, mut rx) = client();
    c.attach(1, &window, &json!(1));
    let events = queue_events(&mut rx);
    assert_eq!((events[0]["items"][0]["text"].clone(), events[0]["items"][0]["by"]["name"].clone(), events[0]["paused"].clone()), (json!("waiting"), json!("Phone p1"), json!(true)));
    let (phone, mut rx) = client();
    watch(&c, 2, &phone, &json!("b"), None);
    assert_eq!(queue_events(&mut rx)[0]["items"][0]["kind"], "phone");
}

#[test]
fn with_no_window_attached_an_acp_agents_requests_for_the_client_are_refused() {
    let (c, mut stdin) = live_of("omp");
    let fs = || json!({"jsonrpc": "2.0", "id": 9, "method": "fs/read_text_file", "params": {"path": "x"}}).to_string();
    c.ingest_line(fs());
    let refusal = written_lines(&mut stdin);
    assert_eq!((refusal[0]["id"].clone(), refusal[0]["error"]["code"].clone()), (json!(9), json!(-32601)));
    // A question for the person is left for a phone to answer; notifications and responses are not requests.
    asks_rpc(&c, json!(10));
    c.ingest_line(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"update": {"sessionUpdate": "plan"}}}).to_string());
    c.ingest_line(json!({"jsonrpc": "2.0", "id": "kelpie-config-1", "result": {}}).to_string());
    assert!(written_lines(&mut stdin).is_empty());
    // The window answers its own: the daemon stays out of it. A phone watching is not a window.
    let (phone, _prx) = client();
    watch(&c, 2, &phone, &json!("a"), None);
    c.ingest_line(fs());
    assert_eq!(written_lines(&mut stdin).len(), 1, "an observer does not answer it");
    let (window, _wrx) = client();
    c.attach(1, &window, &json!(1));
    c.ingest_line(fs());
    assert!(written_lines(&mut stdin).is_empty());
    // Claude and Codex ask the client only for approvals.
    let (claude, mut cstdin) = live();
    claude.ingest_line(json!({"type": "control_request", "request_id": "h", "request": {"subtype": "hook_callback"}}).to_string());
    assert!(written_lines(&mut cstdin).is_empty());
}

fn acp_chat() -> (Arc<ChatSession>, Stdin) {
    let c = ChatSession::new(8, SessionSpec { id: "acp-1".into(), kind: "gemini".into(), cwd: ".".into(), ..Default::default() });
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    c.inner.lock().stdin = Some(tx);
    (c, rx)
}

fn kelpie_server() -> Value {
    json!({"name": "kelpie", "command": "kelpied", "args": ["mcp"], "env": [{"name": "KELPIE_SESSION_ID", "value": "acp-1"}]})
}

fn sent(rx: &mut Stdin) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(bytes) = rx.try_recv() {
        for line in String::from_utf8(bytes).unwrap().lines() {
            out.push(serde_json::from_str(line).unwrap());
        }
    }
    out
}

#[test]
fn the_daemon_adds_the_kelpie_server_to_the_calls_that_open_an_acp_conversation() {
    let (c, mut rx) = acp_chat();
    c.set_acp_mcp(Some(kelpie_server()));
    let open = |method: &str, extra: Value| {
        let mut params = json!({"cwd": ".", "mcpServers": []});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        format!("{}\n", json!({"jsonrpc": "2.0", "id": "a", "method": method, "params": params}))
    };
    for (method, extra) in [("session/new", json!({})), ("session/load", json!({"sessionId": "s1"})), ("session/resume", json!({"sessionId": "s1"}))] {
        c.input(open(method, extra).into_bytes());
        let lines = sent(&mut rx);
        assert_eq!(lines.len(), 1, "{method}");
        assert_eq!(lines[0]["method"], method);
        assert_eq!(lines[0]["params"]["mcpServers"], json!([kelpie_server()]), "{method}");
        assert_eq!(lines[0]["params"]["cwd"], ".", "the rest of the call is untouched");
    }
    // The window's own servers stay, and a missing or null list becomes one.
    c.input(format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "method": "session/new", "params": {"cwd": ".", "mcpServers": [{"name": "mine"}]}})).into_bytes());
    c.input(format!("{}\n", json!({"jsonrpc": "2.0", "id": 2, "method": "session/new", "params": {"cwd": "."}})).into_bytes());
    c.input(format!("{}\n", json!({"jsonrpc": "2.0", "id": 3, "method": "session/new", "params": {"cwd": ".", "mcpServers": null}})).into_bytes());
    let lines = sent(&mut rx);
    assert_eq!(lines[0]["params"]["mcpServers"], json!([{"name": "mine"}, kelpie_server()]));
    assert_eq!(lines[1]["params"]["mcpServers"], json!([kelpie_server()]));
    assert_eq!(lines[2]["params"]["mcpServers"], json!([kelpie_server()]));
    // Two lines in one write: only the opener changes; every other line is written as it came.
    let prompt = r#"{"jsonrpc":"2.0",  "id":"p","method":"session/prompt","params":{"sessionId":"s1","prompt":[]}}"#;
    c.input(format!("{prompt}\n{}", open("session/new", json!({}))).into_bytes());
    let raw = String::from_utf8(rx.try_recv().unwrap()).unwrap();
    assert!(raw.starts_with(&format!("{prompt}\n")), "{raw}");
    assert!(raw.contains("\"name\":\"kelpie\""));
}

#[test]
fn nothing_is_added_when_off_when_the_app_has_its_own_or_for_other_dialects() {
    // No server set (policy off at creation): written as it came, byte for byte.
    let (c, mut rx) = acp_chat();
    let line = r#"{"jsonrpc":"2.0","id":"a","method":"session/new","params":{"cwd":".","mcpServers":[]}}"#.to_string() + "\n";
    c.input(line.clone().into_bytes());
    assert_eq!(rx.try_recv().unwrap(), line.clone().into_bytes());
    // A server of that name already there: the app's wins, nothing is added twice.
    c.set_acp_mcp(Some(kelpie_server()));
    let own = r#"{"jsonrpc":"2.0","id":"a","method":"session/new","params":{"cwd":".","mcpServers":[{"name":"kelpie","command":"mine"}]}}"#.to_string() + "\n";
    c.input(own.clone().into_bytes());
    assert_eq!(rx.try_recv().unwrap(), own.into_bytes());
    // Not a list: left alone.
    let odd = r#"{"jsonrpc":"2.0","id":"a","method":"session/new","params":{"cwd":".","mcpServers":"x"}}"#.to_string() + "\n";
    c.input(odd.clone().into_bytes());
    assert_eq!(rx.try_recv().unwrap(), odd.into_bytes());
    // Claude and Codex have their own way in: the setter ignores them.
    let (claude, mut crx) = chat();
    claude.set_acp_mcp(Some(kelpie_server()));
    claude.input(line.clone().into_bytes());
    assert_eq!(crx.try_recv().unwrap(), line.into_bytes());
    // A method that merely mentions an opener is not one.
    assert!(with_mcp_server(br#"{"method":"session/prompt","params":{"prompt":[{"type":"text","text":"session/new"}]}}"#, &kelpie_server()).is_none());
}

#[test]
fn new_and_clear_inside_a_queued_turn_open_the_conversation_with_kelpie_too() {
    let (c, mut rx) = acp_chat();
    c.set_acp_mcp(Some(kelpie_server()));
    let entry = queue::Entry {
        qid: "q1".into(), cid: "c1".into(), by: By::desktop(), text: "/new".into(), images: vec![], origin: Origin::Desktop { client: 1, rich: false },
        at: 1, offered: None, declined: false, retry_at: None, first_offer: None, waiting_window: false, orphaned: false,
    };
    let line = json!({"jsonrpc": "2.0", "id": "kelpie-new", "method": "session/new", "params": {"cwd": ".", "mcpServers": []}}).to_string();
    {
        let mut g = c.inner.lock();
        c.commit_turn(&mut g, entry, vec![line], false, Instant::now());
    }
    let lines = sent(&mut rx);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["params"]["mcpServers"], json!([kelpie_server()]));
}

#[test]
fn the_usage_limit_is_read_from_claude_s_own_lines() {
    // Two hours from now on this computer's clock: a fixed time is refused for the hour after it passes (a reset read late).
    let reset = (chrono::Local::now() + chrono::Duration::hours(2)).format("%-I:%M%P");
    let stopped = json!({"type": "assistant", "error": "rate_limit", "session_id": "conv", "message": {"model": "<synthetic>", "content": [{"type": "text", "text": format!("You've hit your 5-hour limit · resets {reset} (Asia/Ho_Chi_Minh)")}]}});
    assert!(matches!(limit_line(&stopped.to_string()), Some(LimitLine::Stopped { session: Some(s), reset_at: Some(_) }) if s == "conv"));
    let no_time = json!({"type": "assistant", "error": "rate_limit", "message": {"content": [{"type": "text", "text": "You've hit your limit"}]}});
    assert_eq!(limit_line(&no_time.to_string()), Some(LimitLine::Stopped { session: None, reset_at: None }));
    let event = |status: &str| json!({"type": "rate_limit_event", "rate_limit_info": {"status": status, "resetsAt": 1_795_669_200u64}}).to_string();
    assert_eq!(limit_line(&event("rejected")), Some(LimitLine::Event(Some(1_795_669_200_000))));
    assert_eq!(limit_line(&event("allowed")), Some(LimitLine::Event(None)), "a limit that lets requests through lifts nothing");
    // Other errors, and text that only talks about limits, are not the usage limit.
    assert_eq!(limit_line(&json!({"type": "assistant", "error": "server_error", "message": {"content": "rate_limit"}}).to_string()), None);
    assert_eq!(limit_line(&json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "about rate_limit"}]}}).to_string()), None);
    assert_eq!(init_session(&json!({"type": "system", "subtype": "init", "session_id": "conv"}).to_string()).as_deref(), Some("conv"));
}

#[test]
fn only_a_turn_that_fails_on_the_limit_stops_the_chat_and_the_next_message_ends_that() {
    let stopped = json!({"type": "assistant", "error": "rate_limit", "message": {"content": [{"type": "text", "text": "You've hit your limit"}]}}).to_string();
    // A failure that is not the limit.
    let (c, _stdin) = live();
    c.ingest_for_test(json!({"type": "assistant", "message": {"content": []}}).to_string());
    c.ingest_for_test(json!({"type": "result", "is_error": true}).to_string());
    assert!(c.info().failed && !c.info().limited && c.take_limit().is_none());
    // The limit message in a turn that did not fail (Claude went on) is no stop.
    let (c, _stdin) = live();
    c.ingest_for_test(stopped.clone());
    c.ingest_for_test(json!({"type": "result", "is_error": false}).to_string());
    assert!(!c.info().limited && c.take_limit().is_none());
    // The limit: the chat is stopped by it, the daemon hears of it once, and a message from the person ends it.
    let (c, _stdin) = live();
    c.ingest_for_test(stopped);
    c.ingest_for_test(json!({"type": "result", "is_error": true}).to_string());
    assert!(c.info().limited && c.info().failed);
    assert_eq!(c.take_limit(), Some(ChatLimit { run: 0, conversation: None, turn: 0, reset_at: None }));
    assert!(c.take_limit().is_none(), "once");
    c.enqueue(from_desktop(1, "m1", "go on", false)).unwrap();
    assert!(!c.info().limited, "the person sent something");
}

#[test]
fn the_reset_is_the_refusing_event_s_while_it_is_ahead_whatever_order_the_lines_come_in() {
    let stopped = json!({"type": "assistant", "error": "rate_limit", "message": {"content": [{"type": "text", "text": "You've hit your limit"}]}}).to_string();
    let event = |at_ms: u64| json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": at_ms / 1000}}).to_string();
    let ahead = (crate::session::now_millis() + 3_600_000) / 1000 * 1000;
    // The event after the words.
    let (c, _stdin) = live();
    c.ingest_for_test(stopped.clone());
    c.ingest_for_test(event(ahead));
    c.ingest_for_test(json!({"type": "result", "is_error": true}).to_string());
    assert_eq!(c.take_limit().and_then(|l| l.reset_at), Some(ahead));
    // An event from long ago that nothing cleared is not this stop's time.
    let (c, _stdin) = live();
    c.ingest_for_test(event(crate::session::now_millis() - 3_600_000));
    c.ingest_for_test(stopped);
    c.ingest_for_test(json!({"type": "result", "is_error": true}).to_string());
    assert_eq!(c.take_limit().map(|l| l.reset_at), Some(None));
}
