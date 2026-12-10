//! Prompts an agent shows on screen and waits on: numbered menus, yes/no questions. Agents
//! without hooks (Codex approvals, Gemini, Aider, OpenCode…) only say they need the user this way.
//!
//! Only the lines at the cursor count — the last non-empty lines of the screen — so a shell that
//! printed a file mentioning "(y/n)" and went back to its prompt is not waiting.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Prompt {
    /// Keys that answer it, in screen order: digits for a menu, letters for yes/no.
    pub keys: Vec<String>,
    /// The question line above the choices, when there is one.
    pub question: Option<String>,
    /// Answered by typing a line (`Read-Host`, `[Y/n]`): the key needs Enter after it. Menus and
    /// single-key approvals act on the key alone.
    pub line: bool,
    /// Keys whose choice outlasts this prompt ("don't ask again", "always", "for this session"): for the computer only, a
    /// phone's approvals are one-shot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lasting: Vec<String>,
    /// The key the menu's marker is on: what Enter would choose. The computer's business, not sent to phones.
    #[serde(skip)]
    pub selected: Option<String>,
}

impl Prompt {
    /// Whether an answer from a phone (a named key, or typed text) can only be one of this prompt's plain choices. While something on
    /// it lasts, that means `esc`, exactly a listed key that does not last, or Enter on a marker known to be on one: typed text
    /// goes in as it is, so `2x`, `yes` or a `2` with an invisible character after it would choose what the button is hidden for.
    pub fn plain_answer(&self, key: Option<&str>, text: Option<&str>) -> bool {
        if self.lasting.is_empty() || key == Some("esc") {
            return true;
        }
        let chosen = key.or(text).unwrap_or_default();
        if chosen.is_empty() || key == Some("enter") {
            return self.selected.as_ref().is_some_and(|s| !self.lasting.contains(s));
        }
        self.keys.iter().any(|k| k == chosen) && !self.lasting.iter().any(|k| k == chosen)
    }
}

/// How far up a menu may start, in non-empty lines from the bottom.
const MENU_LINES: usize = 12;
/// A yes/no prompt must sit on one of the last lines.
const YES_NO_LINES: usize = 3;

/// `❯ 1. Yes`, `● 2) No`, `  3. No, and tell Claude what to do differently (esc)`.
static MENU_ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:[│|]\s*)?(?:[❯>›»▶●○◉◯*]\s*)?(\d)[.)]\s+(\S.*)$").unwrap());
/// `(y/n)`, `[Y/n]`, `(yes/no)`.
static YES_NO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[(\[]\s*(?:y|yes)\s*/\s*(?:n|no)\s*[)\]]").unwrap());
/// Aider: `(Y)es/(N)o/(D)on't ask again`.
static PAREN_INITIALS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([A-Za-z])\)[a-z']+").unwrap());
/// Codex: `Yes (y)`, `No, provide feedback (n)`, `Always (a)`.
static TRAILING_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(yes|no|always|allow|deny|approve|reject|cancel)\b[^()\n]{0,40}\(([a-z])\)").unwrap());
/// PowerShell's confirmation: `[Y] Yes  [A] Yes to All  [N] No  [L] No to All  [?] Help`.
static BRACKET_KEYS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([A-Za-z?])\]\s+[A-Z]").unwrap());
/// `git add -p`: `(1/2) Stage this hunk [y,n,q,a,d,e,?]? `.
static KEY_LIST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[((?:[a-z?],)+[a-z?])\]\?\s*$").unwrap());
/// A line where the user types: a shell prompt (PowerShell, cmd, sh), or an agent's input box.
static INPUT_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:PS [^>]*>.*|[A-Za-z]:\\[^>]*>.*|[\w@.~:/\\\-\[\]() ]*[$#%]\s.*|[\w@.~:/\\\-\[\]() ]*[$#%]|\s*[>❯›▌❭]\s*(?:[^0-9\s].*)?)$").unwrap()
});
/// An agent's input box under its reply (`❭ Ask Devin…`, `❯ `, `› `, Aider's `> `).
static AGENT_BOX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[>❯›▌❭](?:\s.*)?$").unwrap());
/// What a person typed before the reply: an agent's own echo of the prompt (not `>`, which in a reply is a quote).
static AGENT_TYPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[❯›▌❭]").unwrap());
/// A shell prompt, told apart from a reply's prose: PowerShell, cmd with a path without spaces (`D:\a.md -> b` is prose), and a
/// `user@host` prompt, with a virtualenv before it or zsh's directory (a line that starts `100% ` or `C# ` is prose).
static SHELL_PROMPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:PS [^>]*>.*|[A-Za-z]:\\[^>\s]*>.*|(?:\(\S+\) )?[\w.\-]+@[\w.\-]+(?::\S*| \S+)?\s?[$#%](?:\s.*)?)$").unwrap()
});
/// How far above the input box a reply is read for a question, in non-empty lines.
const REPLY_LINES: usize = 20;
/// Without an input box on screen, the reply is this many non-empty lines at the bottom.
const REPLY_FALLBACK_LINES: usize = 12;

/// The prompt at the bottom of `screen` (plain text, as `text_tail` returns it), if any.
#[cfg(test)]
pub fn detect(screen: &str) -> Option<Prompt> {
    detect_with_screen(screen).map(|(p, _)| p)
}

/// The prompt and the screen up to its last line: what identifies this prompt among others
/// alike (the command a permission menu is about sits above it). Lines below it — output that
/// followed an answer — are not part of it.
pub fn detect_with_screen(screen: &str) -> Option<(Prompt, String)> {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    let (mut prompt, end) = menu(&lines).or_else(|| yes_no(&lines).map(|p| (p, lines.len() - 1)))?;
    prompt.lasting = lasting_keys(&lines, end, &prompt.keys);
    Some((prompt, lines[..=end].join("\n")))
}

// What follows recognises real labels so a phone offers no button for a choice that lasts. It is a convenience on what a person sees, not
// a boundary: a phone allowed to type can reach any choice with the arrow keys, which is accepted and documented. Recognition is best
// effort. The table of real labels in the tests (`real_labels`) is what to hold a change of these rules against.

/// Words that say a choice outlasts the prompt, wherever they are.
static STRONG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:don['’]?t|do not) (?:ask|prompt)\b|(?:don['’]?t|do not) (?:show|remind)(?: me)?(?: .*)? again|\balways\b|\bin the future\b|\bremember\b|\bfrom now on\b|\bauto[- ]?(?:accept|approve|allow)|\b(?:use|set) auto mode\b|\bbypass|\byolo\b|\bforever\b|\bpermanently\b|\bwithout (?:asking|prompting|confirm)").unwrap()
});
/// Words that say so only on a choice that starts by agreeing or refusing, or on a question of permission: `Yes, for this session` and
/// `Yes, for this project` last, and `Block` answering `Which style?`, or `for this project` in a question or a description, do not.
static WEAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bfuture\b|\bfor (?:this|the) (?:project|repo|repository|folder|directory|workspace)\b|\bsessions?\b|\bblock\b|\bnever\b|\brest of (?:the|this)\b").unwrap());
/// A word that starts a choice by refusing.
static REFUSAL_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:no|n|deny|reject|decline|cancel|abort|exit|stop|skip|quit|disable|don['’]?t|do not)\b").unwrap());
/// A choice that says yes to this one prompt: a word of consent and nothing more, or `once` / `this time`.
static ONCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:yes|y|ok|okay|allow|approve|accept|proceed|continue|confirm|enable|grant|use|turn on|run(?: it)?)(?:[,:]?\s*(?:yes|proceed|continue|run it|but ask again next time|(?:allow |approve |accept |run )?(?:just )?(?:once|this time|this once)))?[.!]?(?:\s*\((?:[a-z]|esc|enter|tab|shift\+tab)\))?$").unwrap()
});
/// A choice that says no, or that only says something back. What follows the word and a comma or a dash (`No, and tell Claude what to
/// do differently`) grants nothing, and `STRONG` is asked first; `No more prompts` is another matter.
static REFUSES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:no|n|deny|reject|decline|cancel|abort|exit|stop|skip|quit|don['’]?t|do not)(?:\s*$|\s*[,.(—–-])|type (?:something|here)\b|other\b)").unwrap()
});
/// A word of consent starting a choice. On its own it says nothing: `Yes` answers any question.
static CONSENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:yes|allow|approve|accept|always|trust|proceed|run|continue|confirm|enable|grant|use|turn on)\b").unwrap());
/// A question that names permission: that is enough, whatever its choices are called.
static NAMES_PERMISSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:allow|allowed|permission|permissions|permit|grant|trust)\b").unwrap());
/// Going on with what is under way: with a word of consent among the choices, a question of permission.
static GOES_ON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:proceed|continue|execute|approve)\b").unwrap());
/// What an agent may do or may be about to: with a word of consent, a question of permission, unless the choices come with
/// descriptions, which is the form of an agent asking the person what they would like (`Should I create a PR?`).
static ACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:run|edit|write|delete|remove|create|overwrite|install)\b").unwrap());
/// What makes the yes of a question last, besides the words in `STRONG`: trust is kept.
static TRUST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\btrust\b").unwrap());
/// A letter at the end of a numbered choice, which types the same choice (`2. Yes, and don't ask again (a)`).
static ITEM_LETTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([A-Za-z])\)[^()]*$").unwrap());
/// A tool's line above the choices (`● Bash(npm test)`, `Bash command`, `$ cargo build`).
static TOOL_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\W*(?:(?:Bash|Edit|MultiEdit|Write|NotebookEdit|Read|Update|Create|WebFetch|WebSearch|Task)(?:\(| command\b| file\b)|\$ )").unwrap());
/// A choice that speaks of permission.
static PERMISSION_CHOICE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:allow|approve|grant|permission|permissions|trust)\b").unwrap());
/// A choice that starts by going on or running something.
static GOES_ON_CHOICE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:proceed|run|continue|confirm|accept)\b").unwrap());

/// Whether a menu asks for permission. A question that names it does on its own. Otherwise it takes a word of consent among the
/// choices and something that says so: a tool's line above, or a choice that speaks of it. `Yes` alone does not (`Ship it?`), and an
/// action or going on does not when the choices carry descriptions, the form of an agent asking what the person would like
/// (`Should I create a PR?`, `How should I proceed?`).
fn asks_permission(above: &[&str], menu: &[MenuItem]) -> bool {
    let question = || above.iter().rev().take(3);
    if question().any(|l| NAMES_PERMISSION.is_match(l)) {
        return true;
    }
    if !menu.iter().any(|item| CONSENT.is_match(&item.label)) {
        return false;
    }
    let described = menu.iter().any(|item| item.first_line != item.label);
    above.iter().rev().take(6).any(|l| TOOL_LINE.is_match(l))
        || menu.iter().any(|item| PERMISSION_CHOICE.is_match(&item.label))
        || (!described && (question().any(|l| GOES_ON.is_match(l) || ACTION.is_match(l)) || menu.iter().any(|item| GOES_ON_CHOICE.is_match(&item.label))))
}

/// Whether the lines above a prompt make its yes last: a question of trust anywhere above, or a strong word in the question or the line
/// right over it (`Always allow this tool?`, `Remember this for all projects.`). Plain output above a question says nothing else about it.
fn question_lasts(above: &[&str]) -> bool {
    if above.iter().any(|l| TRUST.is_match(l)) {
        return true;
    }
    let question = above.iter().enumerate().rev().take(3).find(|(_, l)| l.trim_end().ends_with('?')).map(|(i, _)| i).or(above.len().checked_sub(1));
    question.is_some_and(|q| above[q.saturating_sub(1)..=q].iter().any(|l| STRONG.is_match(l)))
}

/// What a choice's label says about how long it holds. Beyond plain once and plain no it cannot be told, and on a question of
/// permission what cannot be told counts as lasting: a phone's approvals are one-shot, and an agent's wording changes.
fn outlasts(label: &str, permission: bool) -> bool {
    let label = label.trim();
    STRONG.is_match(label) || (WEAK.is_match(label) && (permission || opens(label))) || (permission && !ONCE.is_match(label) && !REFUSES.is_match(label))
}

/// Whether a choice starts by agreeing or refusing.
fn opens(label: &str) -> bool {
    CONSENT.is_match(label) || ONCE.is_match(label) || REFUSAL_WORD.is_match(label)
}

/// `outlasts` for a numbered choice. What is under its first line may be a description: only a strong word counts there, unless the
/// question is one of permission, and its first line alone can be the plain answer.
fn item_outlasts(item: &MenuItem, permission: bool) -> bool {
    let first = item.first_line.trim();
    STRONG.is_match(&item.label) || (permission && WEAK.is_match(&item.label)) || (WEAK.is_match(first) && opens(first)) || (permission && !ONCE.is_match(first) && !REFUSES.is_match(first))
}

/// One choice of a numbered menu.
struct MenuItem {
    key: String,
    /// All its text: the lines it wrapped onto, and the description under it.
    label: String,
    /// Its text without a description. A line starting in lowercase goes on the sentence above it, so it is a wrap, not a description.
    first_line: String,
}

/// Adds a line under a menu item being read: (key, label, first line, column).
fn add_line(item: &mut (String, String, String, usize), line: &str) {
    let text = line.trim().trim_matches(['│', '|', ' ']);
    let wraps = item.1 == item.2 && text.chars().next().is_some_and(char::is_lowercase);
    item.1.push(' ');
    item.1.push_str(text);
    if wraps {
        item.2 = item.1.clone();
    }
}

/// The numbered menu that ends the prompt as `(key, label)`, an item's label with the lines it wrapped onto, and where it starts
/// in `lines`. Between two items everything is the upper one's; below the last only what is indented like its text (a hint line
/// such as `Esc to cancel` is not).
fn menu_labels(lines: &[&str], end: usize) -> (Vec<MenuItem>, usize) {
    let start = lines.len().saturating_sub(MENU_LINES).min(end);
    let mut items: Vec<(String, String, String, usize)> = Vec::new();
    let mut first = start;
    for (i, line) in lines.iter().enumerate().take(end + 1).skip(start) {
        match MENU_ITEM.captures(line) {
            Some(c) => {
                if &c[1] == "1" {
                    items.clear();
                    first = i;
                }
                let column = line[..c.get(2).expect("the label").start()].chars().count();
                items.push((c[1].to_string(), c[2].to_string(), c[2].to_string(), column));
            }
            None => {
                if let Some(item) = items.last_mut() {
                    add_line(item, line);
                }
            }
        }
    }
    if let Some(last) = items.last_mut() {
        for line in &lines[end + 1..] {
            let indent = line.chars().take_while(|c| c.is_whitespace() || matches!(c, '│' | '|')).count();
            if indent < last.3 {
                break;
            }
            add_line(last, line);
        }
    }
    let clean = |text: &str| text.trim_end_matches(['│', '|', ' ']).to_string();
    (items.into_iter().map(|(key, label, first_line, _)| MenuItem { key, label: clean(&label), first_line: clean(&first_line) }).collect(), first)
}

/// Which of `keys` choose something that lasts, from the lines of the prompt (`end` is its last line): a numbered item, `Always (a)`,
/// `(D)on't ask again`, `[A] Yes to All`, or a key with no label beyond yes and no.
fn lasting_keys(lines: &[&str], end: usize, keys: &[String]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let (menu, first) = menu_labels(lines, end);
    if !menu.is_empty() && keys.iter().all(|k| menu.iter().any(|item| &item.key == k)) {
        let above = &lines[lines.len().saturating_sub(MENU_LINES).min(first)..first];
        let permission = asks_permission(above, &menu);
        let yes_lasts = question_lasts(above);
        for item in &menu {
            if item_outlasts(item, permission) || (yes_lasts && (CONSENT.is_match(&item.label) || ONCE.is_match(item.first_line.trim()))) {
                found.push(item.key.clone());
                // The same choice by its letter, where the menu gives one.
                if let Some(letter) = ITEM_LETTER.captures(&item.label) {
                    found.push(letter[1].to_string());
                }
            }
        }
        return dedup(found);
    }
    let tail = &lines[lines.len().saturating_sub(MENU_LINES)..];
    for line in tail {
        if MENU_ITEM.is_match(line) {
            continue;
        }
        for c in TRAILING_KEY.captures_iter(line) {
            if outlasts(&c[0], true) {
                // As the prompt lists it: where it tells `a` from `A`, they are two choices.
                found.push(if keys.iter().any(|k| k == &c[2]) { c[2].to_string() } else { c[2].to_lowercase() });
            }
        }
        // `(Y)es/(N)o/(D)on't ask again`, and `[Y] Yes  [A] Yes to All  [N] No`: from one key to the next is its label.
        let initials: Vec<_> = PAREN_INITIALS.captures_iter(line).collect();
        for (i, c) in initials.iter().enumerate() {
            let m = c.get(0).expect("the whole match");
            let end = initials.get(i + 1).map_or(line.len(), |n| n.get(0).expect("the whole match").start());
            let label = line[m.start()..end].replace(['(', ')'], "");
            if outlasts(label.split(['/', '[']).next().unwrap_or_default(), true) {
                found.push(c[1].to_lowercase());
            }
        }
        let bracketed: Vec<_> = BRACKET_KEYS.captures_iter(line).collect();
        for (i, c) in bracketed.iter().enumerate() {
            let m = c.get(0).expect("the whole match");
            let start = m.start() + 3;
            let end = bracketed.get(i + 1).map_or(line.len(), |n| n.get(0).expect("the whole match").start());
            if outlasts(&line[start..end], true) {
                found.push(c[1].to_lowercase());
            }
        }
        // `[y,n,q,a,d,e,?]`: nothing says what they do, and only yes and no are known.
        if let Some(c) = KEY_LIST.captures(line) {
            found.extend(c[1].split(',').filter(|k| !matches!(*k, "y" | "n")).map(str::to_string));
        }
    }
    // `Always allow this command? (y/n)`, or a line above saying what the yes keeps: the yes says what the question says.
    if let Some(m) = tail.last().and_then(|line| YES_NO.find(line)) {
        let on_its_line = tail[tail.len() - 1][..m.start()].trim();
        let mut above = tail[..tail.len() - 1].to_vec();
        if !on_its_line.is_empty() {
            above.push(on_its_line);
        }
        if question_lasts(&above) {
            found.push("y".to_string());
        }
    }
    dedup(found.into_iter().filter(|k| keys.contains(k)).collect())
}

/// On a numbered menu that asks for permission, the key that says yes to this one prompt and the key that says no. Each must be the only choice
/// of its kind and last no longer than the prompt; anything else is None. A button that answers from afar (`notify::telegram_poll`) has to be
/// unmistakable, where a person looking at the menu can tell for themselves.
pub fn one_time_answers(screen: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    let (prompt, end) = menu(&lines)?;
    let (items, first) = menu_labels(&lines, end);
    if items.is_empty() || !prompt.keys.iter().all(|k| items.iter().any(|item| &item.key == k)) {
        return None;
    }
    let above = &lines[lines.len().saturating_sub(MENU_LINES).min(first)..first];
    if !asks_permission(above, &items) || question_lasts(above) {
        return None;
    }
    let lasting = lasting_keys(&lines, end, &prompt.keys);
    // A yes with a description under it may say more than its first line: it is not offered.
    let only = |re: &Regex, whole: bool| -> Option<String> {
        let found: Vec<&MenuItem> = items.iter().filter(|item| re.is_match(item.first_line.trim())).collect();
        match found.as_slice() {
            [one] if (!whole || one.label == one.first_line) && !lasting.contains(&one.key) => Some(one.key.clone()),
            _ => None,
        }
    };
    let (yes, no) = (only(&ONCE, true)?, only(&REFUSES, false)?);
    (yes != no).then_some((yes, no))
}

/// Whether the permission menu on screen is for `command`, the request a hook reported, as its dialog shows it: between the dialog's header
/// (`Bash command`) and its question right above the menu there is that whole command on one line and nothing else, or that line and then,
/// from the next line, `description`, the hook's own words for it (Claude Code shows them under the command). Whitespace counts as one
/// space on both sides, and the dialog's box borders are left out. A command the screen cut short, or shows with anything else, does not
/// match: its request gets no button. What is above the dialog (the `● Bash(…)` line of the transcript) does not count.
///
/// Where the screen could be read more than one way, nothing matches:
/// - a command of more than one line, in the request or on screen: a line the screen wrapped looks just like a line break, which the
///   shell reads as a second command;
/// - a window with no header or more than one, or a header not left of every line under it (a line of a command can read `Run command`);
/// - a description that could be the command's next line (`could_be_command`).
pub fn menu_shows_command(screen: &str, command: &str, description: &str) -> bool {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    let Some((_, end)) = menu(&lines) else { return false };
    let (_, first) = menu_labels(&lines, end);
    let Some((question, above)) = lines[lines.len().saturating_sub(MENU_LINES).min(first)..first].split_last() else { return false };
    if !unboxed(question).ends_with('?') {
        return false;
    }
    let headers: Vec<usize> = above.iter().enumerate().filter(|(_, l)| COMMAND_HEADER.is_match(unboxed(l))).map(|(i, _)| i).collect();
    let [header] = headers[..] else { return false };
    let block: Vec<&str> = above[header + 1..].iter().copied().filter(|l| !unboxed(l).is_empty()).collect();
    if block.iter().any(|l| indent(l) <= indent(above[header])) {
        return false;
    }
    let block: Vec<&str> = block.into_iter().map(unboxed).collect();
    let Some((line, rest)) = block.split_first() else { return false };
    if command.trim().lines().count() != 1 || collapsed(line) != collapsed(command) {
        return false;
    }
    // The command is the first line alone; whatever is under it can only be the description, which may wrap.
    let described = collapsed(description);
    rest.is_empty() || (!described.is_empty() && !could_be_command(description) && collapsed(&rest.join("\n")) == described)
}

/// Whether a hook's description, on lines of its own under the command, could be more of the command rather than words about it: a
/// character a shell acts on, a line break or a hidden mark, or a first word that is not plain letters or that names a program
/// (`mobile::risk::names_a_program`). The screen cannot tell such a description from the command's next line, so it matches nothing.
fn could_be_command(description: &str) -> bool {
    let first = description.split_whitespace().next().unwrap_or_default();
    description.chars().any(|c| c.is_control() || crate::mobile::risk::hidden_mark(c) || ";&|<>()$`\\{}".contains(c))
        || !first.chars().all(char::is_alphabetic)
        || crate::mobile::risk::names_a_program(first)
}

/// How far in a dialog's line starts, inside its box's border when it has one.
fn indent(line: &str) -> usize {
    let inside = line.trim_start().strip_prefix('│').unwrap_or(line);
    inside.chars().take_while(|c| c.is_whitespace()).count()
}

/// A permission dialog's title over what it asks about: `Bash command`.
static COMMAND_HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Za-z]* command$").unwrap());

/// A line of a dialog without its box's borders and the space inside them.
fn unboxed(line: &str) -> &str {
    let l = line.trim();
    let l = l.strip_prefix('│').unwrap_or(l);
    l.strip_suffix('│').unwrap_or(l).trim()
}

/// Text with each run of whitespace, line breaks included, as one space.
fn collapsed(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The menu and the index of its last item in `lines`.
fn menu(lines: &[&str]) -> Option<(Prompt, usize)> {
    let start = lines.len().saturating_sub(MENU_LINES);
    let window = &lines[start..];
    // The menu's items, bottom-most run of consecutive numbers from 1.
    let numbered: Vec<(usize, u32)> = window.iter().enumerate().filter_map(|(i, l)| MENU_ITEM.captures(l).map(|c| (i, c[1].parse().unwrap_or(0)))).collect();
    let first = numbered.iter().rposition(|&(_, n)| n == 1)?;
    let items: Vec<(usize, u32)> = numbered[first..].iter().copied().enumerate().take_while(|&(k, (_, n))| n == k as u32 + 1).map(|(_, x)| x).collect();
    if items.len() < 2 {
        return None;
    }
    // Waiting on it: the menu ends near the bottom (a hint line such as "Esc to cancel" may follow)
    // and something marks it as a choice — a selection marker or a question just above it.
    let last_item = items.last()?.0;
    if window.len() - 1 - last_item > 3 {
        return None;
    }
    // Something typed below it (a shell prompt, an agent's input box): output, not a prompt.
    if window[last_item + 1..].iter().any(|l| INPUT_LINE.is_match(l)) {
        return None;
    }
    let marked = items.iter().any(|&(i, _)| window[i].trim_start().trim_start_matches(['│', '|']).trim_start().starts_with(['❯', '>', '›', '»', '▶', '●', '◉']));
    let question = window[..items[0].0].iter().rev().take(3).find(|l| l.trim_end().ends_with('?')).map(|l| clean(l));
    // Without a selection marker, only a list that ends the screen asks something.
    if !marked && (question.is_none() || last_item + 1 < window.len()) {
        return None;
    }
    let selected = items.iter().find(|&&(i, _)| window[i].trim_start().trim_start_matches(['│', '|']).trim_start().starts_with(['❯', '>', '›', '»', '▶', '●', '◉'])).map(|(_, n)| n.to_string());
    Some((Prompt { keys: items.iter().map(|(_, n)| n.to_string()).collect(), question, line: false, lasting: Vec::new(), selected }, start + last_item))
}

fn yes_no(lines: &[&str]) -> Option<Prompt> {
    let tail = &lines[lines.len().saturating_sub(YES_NO_LINES)..];
    let last = *tail.last()?;
    if YES_NO.is_match(last) {
        return Some(Prompt { keys: vec!["y".into(), "n".into()], question: Some(clean(last)), line: true, lasting: Vec::new(), selected: None });
    }
    let bracket: Vec<String> = BRACKET_KEYS.captures_iter(last).map(|c| c[1].to_lowercase()).collect();
    if bracket.len() >= 2 && bracket.contains(&"y".to_string()) && bracket.contains(&"n".to_string()) {
        return Some(Prompt { keys: dedup(bracket), question: Some(clean(last)), line: true, lasting: Vec::new(), selected: None });
    }
    if let Some(c) = KEY_LIST.captures(last) {
        let keys: Vec<String> = c[1].split(',').map(str::to_string).collect();
        if keys.contains(&"y".to_string()) && keys.contains(&"n".to_string()) {
            return Some(Prompt { keys, question: Some(clean(last)), line: true, lasting: Vec::new(), selected: None });
        }
    }
    let initials: Vec<String> = PAREN_INITIALS.captures_iter(last).map(|c| c[1].to_lowercase()).collect();
    if initials.len() >= 2 && initials.contains(&"y".to_string()) && initials.contains(&"n".to_string()) {
        return Some(Prompt { keys: dedup(initials), question: Some(clean(last)), line: true, lasting: Vec::new(), selected: None });
    }
    let found: Vec<(String, String)> = tail.iter().flat_map(|l| TRAILING_KEY.captures_iter(l).map(|c| (c[1].to_lowercase(), c[2].to_string())).collect::<Vec<_>>()).collect();
    // Lowercase, unless the prompt tells `a` from `A`: then they are two choices.
    let keys: Vec<String> = found.iter().map(|(_, k)| if found.iter().any(|(_, o)| o != k && o.eq_ignore_ascii_case(k)) { k.clone() } else { k.to_lowercase() }).collect();
    let consents = found.iter().any(|(w, _)| matches!(w.as_str(), "yes" | "allow" | "approve" | "always"));
    if keys.len() >= 2 && consents {
        let question = lines.iter().rev().take(6).find(|l| l.trim_end().ends_with('?')).map(|l| clean(l));
        return Some(Prompt { keys: dedup(keys), question, line: false, lasting: Vec::new(), selected: None });
    }
    None
}

/// Whether the agent's last reply on `screen` (plain text, as `text_tail` returns it) asks the person something: one of its lines
/// ends with a question mark. Agents without hooks ring the bell when a turn ends as well as when they ask (Devin's `notify`),
/// and only what they wrote tells the two apart. The reply is what sits above the input box, up to a line typed before or a
/// rule that starts the screen's chrome; the box, its placeholder and the status bar below it are not part of it. Without an
/// input box, the last lines of the screen are read.
pub fn reply_asks(screen: &str) -> bool {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    let typed = |l: &str| AGENT_TYPED.is_match(l) || SHELL_PROMPT.is_match(l);
    let reply: Vec<&str> = match lines.iter().rposition(|l| AGENT_BOX.is_match(l) || SHELL_PROMPT.is_match(l)) {
        Some(input) => lines[..input].iter().rev().skip_while(|l| is_rule(l)).take_while(|l| !is_rule(l) && !typed(l)).take(REPLY_LINES).copied().collect(),
        None => lines[lines.len().saturating_sub(REPLY_FALLBACK_LINES)..].to_vec(),
    };
    reply.iter().any(|l| asks(l))
}

/// A line that ends with a question mark, past trailing quotes, closing brackets and `*`/`_` emphasis.
fn asks(line: &str) -> bool {
    line.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’' | ')' | ']' | '}' | '»' | '*' | '_')).ends_with(['?', '？'])
}

/// A rule of box-drawing characters (`────`, `╭── Title ──╮`), possibly with a title in it: the edge of an input box or of the
/// screen's chrome. A file tree (`├── src`, `│   └── main.rs`) and a table's borders and rows (`┌──┬──┐`, `│ a │ b │`) are a
/// reply's own lines: they have a junction or a vertical line in them.
fn is_rule(line: &str) -> bool {
    let line = line.trim();
    let starts_boxy = line.chars().next().is_some_and(|c| ('\u{2500}'..='\u{257F}').contains(&c));
    let joins = line.contains(['│', '┃', '║', '├', '┤', '┬', '┴', '┼', '┣', '┫', '┳', '┻', '╋', '╠', '╣', '╦', '╩', '╬']);
    starts_boxy && !joins && ["───", "━━━", "═══"].iter().any(|run| line.contains(run))
}

fn clean(line: &str) -> String {
    line.trim().trim_start_matches(['│', '|', '▌', '>', ' ']).trim().chars().take(160).collect()
}

fn dedup(keys: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in keys {
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

#[cfg(test)]
mod tests;
