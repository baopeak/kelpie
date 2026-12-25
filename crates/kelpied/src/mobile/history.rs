//! Text from before the screen a phone follows (`history`): the lines the terminal still keeps above what the phone has, or, when it keeps none
//! (an agent drawn full screen has only its screen), the conversation from the agent's own file, a page at a time from the newest back.
//!
//! The file is the one of the session's own conversation, found the way the token ledger finds it (`usage_ledger::find_transcript`); a phone names
//! a session and a place in the file, never a path. What is told is what a chat shows: what the person and the agent said, and what each tool
//! call was about. Thinking and tool output stay out.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use kelpie_proto::usage::UsageAgent;
use serde_json::{json, Value};

use super::sync::{cost, cut, cut_styled};
use crate::vt::{Run, Tail};

/// A page: at most this many lines or messages, and this many bytes of them, so that it stays under a frame's 64 KiB.
const PAGE_ROWS: usize = 200;
const PAGE_ENTRIES: usize = 60;
const PAGE_BYTES: usize = 44 * 1024;
/// A line and a message longer than this are cut.
const ROW_CHARS: usize = 1000;
const ENTRY_CHARS: usize = 12_000;
const HINT_CHARS: usize = 160;
/// How much of the file is read at once, and for one request. A line longer than a window (a picture in a tool's answer) is passed over.
const WINDOW: u64 = 1 << 20;
const WINDOWS: usize = 8;

/// The lines above those a phone holds, which begin with `above` and are `skip` lines from there to the end as it knows them (more may have come
/// since). `None`: there are none, or the place is not there any more.
pub fn rows_above(tail: &Tail, above: &[&str], skip: usize) -> Option<Value> {
    // The phone's copy of a long line is cut.
    let same = |line: &str, held: &str| line == held || (held.len() >= 16 && line.starts_with(held));
    let expected = tail.lines.len().saturating_sub(skip);
    let top = (0..tail.lines.len())
        .filter(|&i| i + above.len() <= tail.lines.len() && above.iter().enumerate().all(|(k, held)| same(&tail.lines[i + k], held)))
        .min_by_key(|i| i.abs_diff(expected))?;
    let (mut rows, mut bytes): (Vec<(String, Vec<Run>)>, usize) = (Vec::new(), 0);
    for i in (0..top).rev().take(PAGE_ROWS) {
        let (text, runs) = cut_styled(&tail.lines[i], &tail.styles[i], ROW_CHARS);
        bytes += cost(&text, &runs);
        if bytes > PAGE_BYTES && !rows.is_empty() {
            break;
        }
        rows.push((text, runs));
    }
    rows.reverse();
    (!rows.is_empty()).then(|| json!({"source": "rows", "more": rows.len() < top, "rows": rows}))
}

/// What was said in the conversation in `file` before byte `before` (none: its end), and where to go on from (`before` null: that was the beginning).
pub fn conversation(agent: UsageAgent, file: &Path, before: Option<u64>) -> std::io::Result<Value> {
    let mut f = std::fs::File::open(file)?;
    let len = f.metadata()?.len();
    let mut end = before.map_or(len, |b| b.min(len));
    // Newest first until the end.
    let (mut entries, mut bytes): (Vec<Value>, usize) = (Vec::new(), 0);
    'read: for _ in 0..WINDOWS {
        if end == 0 {
            break;
        }
        let start = end.saturating_sub(WINDOW);
        let mut buf = vec![0; (end - start) as usize];
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut buf)?;
        // The first line of a window that is not the file's first may have begun before it.
        let whole = if start == 0 { 0 } else { buf.iter().position(|b| *b == b'\n').map_or(buf.len(), |at| at + 1) };
        let mut line_end = buf.len();
        while line_end > whole {
            let line_start = buf[whole..line_end - 1].iter().rposition(|b| *b == b'\n').map_or(whole, |at| whole + at + 1);
            let said = serde_json::from_slice::<Value>(&buf[line_start..line_end]).map(|v| said(agent, &v)).unwrap_or_default();
            let size: usize = said.iter().map(|e| e.to_string().len() + 1).sum();
            if !entries.is_empty() && (bytes + size > PAGE_BYTES || entries.len() + said.len() > PAGE_ENTRIES) {
                end = start + line_end as u64;
                break 'read;
            }
            bytes += size;
            entries.extend(said.into_iter().rev());
            line_end = line_start;
        }
        // No line begins in this window: its piece is passed over, and what is left of the line before it is no JSON.
        end = if whole == buf.len() { start } else { start + whole as u64 };
        if !entries.is_empty() && bytes > PAGE_BYTES / 2 {
            break;
        }
    }
    entries.reverse();
    Ok(json!({"source": "conversation", "entries": entries, "before": (end > 0).then_some(end)}))
}

/// What one line of an agent's file says, in order.
fn said(agent: UsageAgent, v: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    match agent {
        UsageAgent::Claude => claude(v, &mut out),
        UsageAgent::Codex => codex(v, &mut out),
        UsageAgent::Omp => omp(v, &mut out),
        UsageAgent::Agy => agy(v, &mut out),
    }
    out
}

fn say(out: &mut Vec<Value>, kind: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let kept = cut(text, ENTRY_CHARS);
    out.push(json!({"kind": kind, "text": if kept.len() < text.len() { format!("{kept}…") } else { kept.to_string() }}));
}

/// A tool call as one line: its name and what it is about.
fn call(out: &mut Vec<Value>, name: &str, input: &Value) {
    let about = ["command", "cmd", "file_path", "path", "pattern", "url", "query", "description", "prompt"].iter().find_map(|k| match &input[*k] {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => Some(a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        _ => None,
    });
    let line = about.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    let kept = cut(&line, HINT_CHARS);
    say(out, "tool", &format!("{name} {kept}{}", if kept.len() < line.len() { "…" } else { "" }));
}

/// Text Claude Code records as the person's that they did not type: markup, slash commands' output, interruption marks.
fn claude_injected(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with('<') || t.starts_with("Caveat:") || t.starts_with("[Request interrupted")
}

fn claude(v: &Value, out: &mut Vec<Value>) {
    let kind = match v["type"].as_str() {
        Some(k @ ("user" | "assistant")) => k,
        _ => return,
    };
    // Meta lines, compaction summaries and a sub-agent's lines are not the conversation, nor are Claude Code's own notices (`<synthetic>`).
    if v["isMeta"] == true || v["isCompactSummary"] == true || v["isSidechain"] == true || v["message"]["model"].as_str().is_some_and(|m| m.starts_with('<')) {
        return;
    }
    let text = |t: &str, out: &mut Vec<Value>| {
        if kind != "user" || !claude_injected(t) {
            say(out, kind, t);
        }
    };
    match &v["message"]["content"] {
        Value::String(s) => text(s, out),
        Value::Array(blocks) => {
            for b in blocks {
                match b["type"].as_str() {
                    Some("text") => text(b["text"].as_str().unwrap_or_default(), out),
                    Some("image") if kind == "user" => say(out, kind, "[image]"),
                    Some("tool_use") => call(out, b["name"].as_str().unwrap_or_default(), &b["input"]),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// What Codex or an IDE put in as the person's words: AGENTS.md and tagged context (`agent_history::codex_injected` in the app).
fn codex_injected(text: &str) -> bool {
    const TAGS: [&str; 11] = ["environment_context", "recommended_plugins", "ide_opened_file", "ide_selection", "task-notification", "local-command-stdout", "user_instructions", "permissions", "turn_aborted", "user_shell_command", "skill>"];
    text.starts_with("# AGENTS.md") || text.strip_prefix('<').is_some_and(|t| TAGS.iter().any(|tag| t.starts_with(tag)))
}

fn codex(v: &Value, out: &mut Vec<Value>) {
    // `event_msg` lines say these again for Codex's own window.
    if v["type"] != "response_item" {
        return;
    }
    let p = &v["payload"];
    match p["type"].as_str() {
        Some("message") => {
            for b in p["content"].as_array().into_iter().flatten() {
                let text = b["text"].as_str().unwrap_or_default();
                match (p["role"].as_str(), b["type"].as_str()) {
                    (Some("user"), Some("input_text")) if !codex_injected(text) => say(out, "user", text),
                    (Some("user"), Some("input_image")) => say(out, "user", "[image]"),
                    (Some("assistant"), Some("output_text")) => say(out, "assistant", text),
                    _ => {}
                }
            }
        }
        Some("function_call") => {
            let args = p["arguments"].as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null);
            call(out, p["name"].as_str().unwrap_or_default(), &args);
        }
        Some("custom_tool_call") => call(out, p["name"].as_str().unwrap_or_default(), &Value::Null),
        Some("local_shell_call") => call(out, "shell", &p["action"]),
        Some("web_search_call") => call(out, "web_search", &p["action"]),
        _ => {}
    }
}

fn omp(v: &Value, out: &mut Vec<Value>) {
    let m = &v["message"];
    let kind = match m["role"].as_str() {
        Some(k @ ("user" | "assistant")) if v["type"] == "message" && m["synthetic"] != true => k,
        _ => return,
    };
    match &m["content"] {
        Value::String(s) => say(out, kind, s),
        Value::Array(blocks) => {
            for b in blocks {
                match b["type"].as_str() {
                    Some("text") => say(out, kind, b["text"].as_str().unwrap_or_default()),
                    Some("thinking") if b["narration"] == true => say(out, kind, b["thinking"].as_str().unwrap_or_default()),
                    Some("image") => say(out, kind, "[image]"),
                    Some("toolCall") => call(out, b["name"].as_str().unwrap_or_default(), &b["arguments"]),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn agy(v: &Value, out: &mut Vec<Value>) {
    match v["type"].as_str() {
        Some("USER_INPUT") => {
            let text = v["content"].as_str().unwrap_or_default();
            // What was typed, out of the context put around it.
            let typed = text.split_once("<USER_REQUEST>").and_then(|(_, t)| t.split_once("</USER_REQUEST>")).map_or(text, |(t, _)| t);
            say(out, "user", typed);
        }
        Some("PLANNER_RESPONSE") => {
            say(out, "assistant", v["content"].as_str().unwrap_or_default());
            for c in v["tool_calls"].as_array().into_iter().flatten() {
                call(out, c["name"].as_str().unwrap_or_default(), &c["args"]);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tail(lines: Vec<String>) -> Tail {
        Tail { styles: vec![Vec::new(); lines.len()], lines, cursor: None, open_end: false }
    }

    fn file(lines: &[Value]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("kelpie-history-{}.jsonl", uuid::Uuid::new_v4()));
        std::fs::write(&p, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        p
    }

    /// Every page from the end back, the oldest message first.
    fn all(agent: UsageAgent, path: &Path) -> (Vec<(String, String)>, usize) {
        let (mut out, mut before, mut pages) = (Vec::new(), None, 0);
        loop {
            let page = conversation(agent, path, before).unwrap();
            assert!(page.to_string().len() < 60 * 1024, "a page fits a frame");
            let said: Vec<_> = page["entries"].as_array().unwrap().iter().map(|e| (e["kind"].as_str().unwrap().to_string(), e["text"].as_str().unwrap().to_string())).collect();
            out.splice(0..0, said);
            pages += 1;
            match page["before"].as_u64() {
                Some(b) => {
                    assert!(before.is_none_or(|was| b < was), "each page goes back");
                    before = Some(b);
                }
                None => return (out, pages),
            }
        }
    }

    fn pair(kind: &str, text: &str) -> (String, String) {
        (kind.into(), text.into())
    }

    #[test]
    fn lines_above_come_a_page_at_a_time_also_after_more_was_printed() {
        let lines: Vec<String> = (0..450).map(|i| format!("line {i}")).collect();
        let t = tail(lines.clone());
        // The phone followed the last 200 when there were 440.
        let held: Vec<&str> = lines[240..248].iter().map(String::as_str).collect();
        let page = rows_above(&t, &held, 200).unwrap();
        assert_eq!((page["rows"].as_array().unwrap().len(), &page["rows"][0][0], &page["rows"][199][0], &page["more"]), (200, &json!("line 40"), &json!("line 239"), &json!(true)));
        let held: Vec<&str> = lines[40..48].iter().map(String::as_str).collect();
        let page = rows_above(&t, &held, 400).unwrap();
        assert_eq!((page["rows"].as_array().unwrap().len(), &page["rows"][0][0], &page["more"]), (40, &json!("line 0"), &json!(false)));
        assert!(rows_above(&t, &["line 0", "line 1"], 450).is_none(), "nothing above the first");
        assert!(rows_above(&t, &["gone", "too"], 200).is_none(), "not there any more");
    }

    #[test]
    fn the_same_line_over_and_over_and_a_line_cut_on_its_way_are_found_where_they_are() {
        let page = rows_above(&tail(vec!["y".into(); 500]), &["y"; 8], 200).unwrap();
        assert_eq!((page["rows"].as_array().unwrap().len(), &page["more"]), (200, &json!(true)));
        let page = rows_above(&tail(vec!["y".into(); 500]), &["y"; 8], 400).unwrap();
        assert_eq!((page["rows"].as_array().unwrap().len(), &page["more"]), (100, &json!(false)));
        let long = "x".repeat(5000);
        let page = rows_above(&tail(vec!["first".into(), long.clone()]), &[&long[..300]], 1).unwrap();
        assert_eq!(page["rows"][0][0], "first");
        let wide = rows_above(&tail((0..200).map(|i| format!("{i} {long}")).chain(["end".into()]).collect()), &["end"], 1).unwrap();
        assert!(wide.to_string().len() < 60 * 1024 && wide["more"] == true);
    }

    #[test]
    fn a_claude_conversation_is_read_back_whole_without_what_is_not_said() {
        let mut lines = Vec::new();
        let mut expected = Vec::new();
        for i in 0..150 {
            lines.push(json!({"type": "user", "message": {"content": format!("question {i}")}}));
            lines.push(json!({"type": "assistant", "message": {"content": [{"type": "thinking", "thinking": "hidden"}, {"type": "text", "text": format!("answer {i} {}", "é".repeat(300))}, {"type": "tool_use", "name": "Bash", "input": {"command": "ls\n -la"}}]}}));
            lines.push(json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "output"}]}}));
            expected.extend([pair("user", &format!("question {i}")), pair("assistant", &format!("answer {i} {}", "é".repeat(300))), pair("tool", "Bash ls -la")]);
        }
        // A tool's answer longer than what is read at once, in the middle.
        lines.insert(200, json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "A".repeat(3 << 20)}]}}));
        for hidden in [json!({"type": "user", "isMeta": true, "message": {"content": "meta"}}), json!({"type": "user", "isSidechain": true, "message": {"content": "side"}}), json!({"type": "user", "message": {"content": "<command-name>/clear</command-name>"}}), json!({"type": "assistant", "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "No response requested."}]}}), json!({"type": "summary"})] {
            lines.push(hidden);
        }
        let path = file(&lines);
        // A line still being written.
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&path).unwrap(), b"{\"type\":\"assis").unwrap();
        let (said, pages) = all(UsageAgent::Claude, &path);
        assert!(said == expected, "{} of {}", said.len(), expected.len());
        assert!(pages > 3, "{pages}");
        assert_eq!(conversation(UsageAgent::Claude, &path, Some(u64::MAX)).unwrap()["entries"], conversation(UsageAgent::Claude, &path, None).unwrap()["entries"], "a place past the end is the end");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn the_other_agents_files_are_read_too() {
        let path = file(&[
            json!({"type": "session_meta", "payload": {}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context>x"}]}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}}),
            json!({"type": "event_msg", "payload": {"type": "user_message", "message": "hi"}}),
            json!({"type": "response_item", "payload": {"type": "function_call", "name": "shell", "arguments": "{\"command\":[\"git\",\"status\"]}"}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "done"}]}}),
        ]);
        assert_eq!(all(UsageAgent::Codex, &path).0, [pair("user", "hi"), pair("tool", "shell git status"), pair("assistant", "done")]);
        std::fs::remove_file(path).unwrap();
        let path = file(&[
            json!({"type": "message", "message": {"role": "user", "content": "hi"}}),
            json!({"type": "message", "message": {"role": "user", "synthetic": true, "content": "go on"}}),
            json!({"type": "message", "message": {"role": "assistant", "content": [{"type": "thinking", "thinking": "no"}, {"type": "text", "text": "done"}, {"type": "toolCall", "name": "read", "arguments": {"path": "a.rs"}}]}}),
        ]);
        assert_eq!(all(UsageAgent::Omp, &path).0, [pair("user", "hi"), pair("assistant", "done"), pair("tool", "read a.rs")]);
        std::fs::remove_file(path).unwrap();
        let path = file(&[
            json!({"type": "USER_INPUT", "content": "<USER_REQUEST>\nhi\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x</ADDITIONAL_METADATA>"}),
            json!({"type": "PLANNER_RESPONSE", "thinking": "no", "content": "done", "tool_calls": []}),
            json!({"type": "GENERIC", "content": "tool output"}),
        ]);
        assert_eq!(all(UsageAgent::Agy, &path).0, [pair("user", "hi"), pair("assistant", "done")]);
        std::fs::remove_file(path).unwrap();
    }
}
