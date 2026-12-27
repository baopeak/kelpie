//! What a session is called while its agent gives it no title of its own: words from the person's first prompt.
//!
//! Claude Code writes no title for a conversation that starts with some commands (`/goal`), and its terminal title then stays
//! "Claude Code" for good, so a list of such sessions tells nothing apart. The conversation file has the prompt, also for a session
//! that was already running before this daemon.

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

/// The first prompt lies within the first 30 KB of a conversation file; the last one is written again and again near its end.
const HEAD: u64 = 512 << 10;
const TAIL: u64 = 64 << 10;
const MAX_LABEL: usize = 60;
const MAX_PROMPT: usize = 4000;
/// Prompts that start with this many of the same words are one brief sent to several sessions.
const SAME_START: usize = 5;

/// The person's words in `raw`; `None` for a command without any, a notice, or mail from another session.
pub fn words_of(raw: &str) -> Option<String> {
    let mut text = raw.trim();
    if text.starts_with("<command-") {
        let from = text.find("<command-args>")? + "<command-args>".len();
        text = &text[from..];
        text = text.split("</command-args>").next().unwrap_or(text).trim();
    } else if let Some((command, rest)) = text.strip_prefix('/').and_then(|t| t.split_once(char::is_whitespace)) {
        if command.chars().all(|c| c.is_ascii_alphanumeric() || "-_:".contains(c)) {
            text = rest.trim();
        }
    } else if text.starts_with('/') {
        return None;
    }
    const NOT_THE_PERSON: [&str; 5] = ["<", "[Kelpie]", "Caveat:", "[Request interrupted", "This session is being continued"];
    if text.is_empty() || NOT_THE_PERSON.iter().any(|p| text.starts_with(p)) {
        return None;
    }
    Some(text.chars().take(MAX_PROMPT).collect())
}

/// One line of a prompt, cut at a word.
pub fn short(prompt: &str) -> String {
    let line = prompt.lines().map(|l| l.trim_start_matches(['#', '>', '*', '-', ' ', '\t'])).find(|l| !l.trim().is_empty()).unwrap_or("");
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_LABEL {
        return line;
    }
    let cut: String = line.chars().take(MAX_LABEL - 1).collect();
    let end = cut.rfind(' ').filter(|i| *i > cut.len() / 2).unwrap_or(cut.len());
    format!("{}…", cut[..end].trim_end_matches([',', '.', ':', ';', ' ']))
}

/// The label of a session with this first `prompt` beside `others`, the first prompts of its project's other sessions. Where some of
/// them start the same way, the start says nothing: the label is the folder only this prompt names (agents call each other's work by
/// it too), else what follows the shared words.
pub fn label(prompt: &str, others: &[&str]) -> String {
    let mine: Vec<&str> = prompt.split_whitespace().collect();
    let shared = |other: &str| mine.iter().zip(other.split_whitespace()).take_while(|(a, b)| **a == *b).count();
    let alike: Vec<(&str, usize)> = others.iter().map(|o| (*o, shared(o))).filter(|(_, n)| *n >= SAME_START).collect();
    let Some(start) = alike.iter().map(|(_, n)| *n).max() else { return short(prompt) };
    if let Some(name) = folder_names(prompt).find(|n| !alike.iter().any(|(o, _)| o.contains(n))) {
        return short(without_date(name));
    }
    let rest = short(&mine[start.min(mine.len())..].join(" "));
    if rest.chars().any(char::is_alphanumeric) { rest } else { short(prompt) }
}

/// The last parts of the paths in `text` that read as a name (`content/items/red-ring`), not files.
fn folder_names(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || "`\"'()[]<>,;".contains(c))
        .filter(|t| !t.contains("://"))
        .filter_map(|t| t.trim_end_matches(['.', ':', '/', '\\']).rsplit_once(['/', '\\']))
        .map(|(_, last)| last)
        .filter(|n| n.contains(['-', '_']) && !n.contains('.') && n.chars().any(char::is_alphabetic))
}

/// `261224-red-ring` → `red-ring`.
fn without_date(name: &str) -> &str {
    match name.split_once('-') {
        Some((date, rest)) if matches!(date.len(), 6 | 8) && date.bytes().all(|b| b.is_ascii_digit()) && rest.chars().any(char::is_alphabetic) => rest,
        _ => name,
    }
}

/// The conversation file a hook named, when it is this conversation's: an agent's word is not a reason to read any other file.
pub fn conversation_file<'a>(path: Option<&'a str>, conversation: Option<&str>) -> Option<&'a Path> {
    let path = Path::new(path?);
    (path.is_absolute() && path.extension()? == "jsonl" && path.file_stem()?.to_str()? == conversation?).then_some(path)
}

/// The person's first prompt in a Claude Code conversation file.
pub fn first_prompt(path: &Path) -> Option<String> {
    let mut lines = BufReader::new(std::fs::File::open(path).ok()?.take(HEAD));
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line).ok()? > 0 {
        if let Some(found) = prompt_in(&String::from_utf8_lossy(&line)) {
            return Some(found);
        }
        line.clear();
    }
    None
}

fn prompt_in(line: &str) -> Option<String> {
    const NOT_A_PROMPT: [&str; 4] = ["\"tool_result\"", "\"isMeta\":true", "\"isCompactSummary\":true", "\"isSidechain\":true"];
    if !line.contains("\"type\":\"user\"") || NOT_A_PROMPT.iter().any(|m| line.contains(m)) {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    match &v["message"]["content"] {
        Value::String(s) => words_of(s),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).find_map(words_of),
        _ => None,
    }
}

/// The latest prompt in a Claude Code conversation file, when the person wrote it.
pub fn last_prompt(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut tail = Vec::new();
    file.take(TAIL).read_to_end(&mut tail).ok()?;
    let tail = String::from_utf8_lossy(&tail);
    let last = tail.lines().rev().filter(|l| l.contains("\"type\":\"last-prompt\"")).find_map(|l| serde_json::from_str::<Value>(l).ok())?;
    words_of(last["lastPrompt"].as_str()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commands_words_are_the_persons_and_notices_are_not() {
        assert_eq!(words_of("<command-name>/goal</command-name>\n<command-args>Fix the parser</command-args>").as_deref(), Some("Fix the parser"));
        assert_eq!(words_of("/goal Fix the parser").as_deref(), Some("Fix the parser"));
        assert_eq!(words_of("/usr/lib is full").as_deref(), Some("/usr/lib is full"));
        for none in ["", "/clear", "<command-name>/clear</command-name><command-args></command-args>", "<task-notification>x", "[Kelpie] 1 message from another session"] {
            assert_eq!(words_of(none), None, "{none}");
        }
    }

    #[test]
    fn a_label_is_one_short_line() {
        assert_eq!(short("\n## Sửa lỗi  giao diện\nchi tiết"), "Sửa lỗi giao diện");
        let long = short(&"chữ dài ".repeat(30));
        assert!(long.chars().count() <= MAX_LABEL && long.ends_with('…'), "{long}");
        assert!(short(&"ă".repeat(300)).chars().count() <= MAX_LABEL);
    }

    #[test]
    fn sessions_sent_the_same_brief_are_told_apart() {
        let brief = |channel: &str, dir: &str| format!("Make one long film for the channel {channel}, in English. Folder: `content/items/{dir}`.\nRead `plans/261223-1830-rest/plan.md`.");
        let (a, b) = (brief("Look Again", "261224-us-steel-tube"), brief("Look Again", "261224-us-red-ring"));
        assert_eq!(label(&a, &[&b]), "us-steel-tube");
        assert_eq!(label(&b, &[&a, "Something else"]), "us-red-ring");
        // Alone, or beside other work, it is the prompt.
        assert!(label(&a, &["Fix the parser"]).starts_with("Make one long film"));
        // No folder of its own: what comes after the shared words. Nothing after them: the prompt.
        assert_eq!(label("Write the tests for module alpha now", &["Write the tests for module beta now"]), "alpha now");
        assert_eq!(label("Write the tests for module alpha", &["Write the tests for module alpha"]), "Write the tests for module alpha");
    }

    #[test]
    fn prompts_are_read_from_the_conversation_only() {
        let dir = std::env::temp_dir().join(format!("kelpie-task-label-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("conv-1.jsonl");
        let lines = [
            r#"{"type":"user","isMeta":true,"message":{"content":"Caveat: x"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/goal</command-name><command-args>Ship the film</command-args>"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"later"}]}}"#,
            r#"{"type":"last-prompt","lastPrompt":"old"}"#,
            r#"{"type":"last-prompt","lastPrompt":"now the cover"}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        assert_eq!(first_prompt(&path).as_deref(), Some("Ship the film"));
        assert_eq!(last_prompt(&path).as_deref(), Some("now the cover"));
        let named = path.to_str();
        assert!(conversation_file(named, Some("conv-1")).is_some());
        assert!(conversation_file(named, Some("conv-2")).is_none() && conversation_file(named, None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
