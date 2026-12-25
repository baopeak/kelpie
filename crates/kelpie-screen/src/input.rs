//! The input a phone may send to a screen: a closed set of operations with numbers in range, checked by the daemon before anything goes on
//! (`checked_ops`) and turned by the helper into what `SendInput` takes (`key_events`, `text_events`). Coordinates are the source picture's
//! pixels. None of it is logged anywhere.
//!
//! Keys are a fixed table (what an IDE, a dialog or a sign-in needs, with Ctrl, Shift, Alt and the Windows key, alone for Start or held as
//! `meta` for Win+E, Win+L and the like: owner decision 2026-11-06). Ctrl+Alt+Del cannot be sent by any program. On a Mac the same names
//! are the Mac's keys (`mac_key_events`, `mac_text`): `meta` is Command and `alt` is Option.

use serde_json::{json, Value};

/// Operations in one message, and text in one.
pub const MAX_OPS: usize = 32;
pub const MAX_TEXT: usize = 4096;
/// The largest coordinate taken (an 8K picture fits).
pub const MAX_COORD: f64 = 16_384.0;
/// The helper's queue of input not yet done, at most.
pub const QUEUE: usize = 256;
/// Input the daemon stamped longer ago than this is dropped by the helper too (a queue that stalled).
pub const TTL_MS: u64 = 1000;

pub const BUTTONS: &[&str] = &["left", "right", "middle"];
pub const MODS: &[&str] = &["ctrl", "shift", "alt", "meta"];

/// `(name, virtual key, extended)`.
const KEYS: &[(&str, u16, bool)] = &[
    ("Enter", 0x0D, false),
    ("Tab", 0x09, false),
    ("Backspace", 0x08, false),
    ("Delete", 0x2E, true),
    ("Insert", 0x2D, true),
    ("Escape", 0x1B, false),
    ("Space", 0x20, false),
    ("ArrowUp", 0x26, true),
    ("ArrowDown", 0x28, true),
    ("ArrowLeft", 0x25, true),
    ("ArrowRight", 0x27, true),
    ("Home", 0x24, true),
    ("End", 0x23, true),
    ("PageUp", 0x21, true),
    ("PageDown", 0x22, true),
    ("ContextMenu", 0x5D, true),
    // Punctuation, for shortcuts (Ctrl+/, Ctrl+`): the key of the US layout, by the name a browser gives it (`KeyboardEvent.code`; API 65).
    ("Semicolon", 0xBA, false),
    ("Equal", 0xBB, false),
    ("Comma", 0xBC, false),
    ("Minus", 0xBD, false),
    ("Period", 0xBE, false),
    ("Slash", 0xBF, false),
    ("Backquote", 0xC0, false),
    ("BracketLeft", 0xDB, false),
    ("Backslash", 0xDC, false),
    ("BracketRight", 0xDD, false),
    ("Quote", 0xDE, false),
    // The Windows key on its own: Start.
    ("Meta", 0x5B, true),
];

/// A named key: its virtual key and whether it is an extended one. Letters and digits (for shortcuts such as Ctrl+S) and F1–F12 too.
pub fn key_code(name: &str) -> Option<(u16, bool)> {
    if let Some((_, vk, ext)) = KEYS.iter().find(|(n, ..)| *n == name) {
        return Some((*vk, *ext));
    }
    match name.as_bytes() {
        [c] if c.is_ascii_uppercase() || c.is_ascii_digit() => Some((u16::from(*c), false)),
        [b'F', rest @ ..] if !rest.is_empty() && rest.len() <= 2 => {
            let n: u16 = std::str::from_utf8(rest).ok()?.parse().ok()?;
            (1..=12).contains(&n).then_some((0x6F + n, false))
        }
        _ => None,
    }
}

/// A modifier's virtual key and whether it is an extended one (the Windows key is).
fn mod_code(m: &str) -> Option<(u16, bool)> {
    Some(match m {
        "ctrl" => (0x11, false),
        "shift" => (0x10, false),
        "alt" => (0x12, false),
        "meta" => (0x5B, true),
        _ => return None,
    })
}

fn number(v: &Value, key: &str, lo: f64, hi: f64) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= lo && *n <= hi)
}

/// The phone's input as the helper takes it, or None: a closed set of operations with numbers in range, refused whole if one is not.
/// `move {x,y}`, `down`/`up {x,y,b}`, `click {x,y,b,n}`, `wheel {x,y,dx,dy}` (dx/dy in notches of 120), `key {key, mods}`, and `release`, which lets go
/// of a button held by a `down` where the pointer is, without moving it (what the daemon sends for an `up` it drops as late).
pub fn checked_ops(ops: &Value) -> Option<Vec<Value>> {
    let ops = ops.as_array().filter(|o| !o.is_empty() && o.len() <= MAX_OPS)?;
    ops.iter()
        .map(|op| {
            let kind = op.get("k").and_then(Value::as_str)?;
            let at = || Some((number(op, "x", 0.0, MAX_COORD)?, number(op, "y", 0.0, MAX_COORD)?));
            let button = || op.get("b").and_then(Value::as_str).filter(|b| BUTTONS.contains(b)).or(op.get("b").is_none().then_some("left"));
            Some(match kind {
                "move" => {
                    let (x, y) = at()?;
                    json!({"k": "move", "x": x, "y": y})
                }
                "down" | "up" => {
                    let (x, y) = at()?;
                    json!({"k": kind, "x": x, "y": y, "b": button()?})
                }
                "click" => {
                    let (x, y) = at()?;
                    let n = op.get("n").map_or(Some(1), |n| n.as_u64().filter(|n| (1..=2).contains(n)))?;
                    json!({"k": "click", "x": x, "y": y, "b": button()?, "n": n})
                }
                "wheel" => {
                    let (x, y) = at()?;
                    json!({"k": "wheel", "x": x, "y": y, "dx": number(op, "dx", -12_000.0, 12_000.0)?.round(), "dy": number(op, "dy", -12_000.0, 12_000.0)?.round()})
                }
                "key" => {
                    let key = op.get("key").and_then(Value::as_str).filter(|k| key_code(k).is_some())?;
                    let mods: Vec<&str> = match op.get("mods") {
                        None => vec![],
                        Some(m) => m.as_array().filter(|a| a.len() <= MODS.len())?.iter().map(|m| m.as_str().filter(|m| MODS.contains(m))).collect::<Option<Vec<_>>>()?,
                    };
                    let mut mods: Vec<&str> = MODS.iter().copied().filter(|m| mods.contains(m)).collect();
                    mods.dedup();
                    json!({"k": "key", "key": key, "mods": mods})
                }
                "release" => json!({"k": "release"}),
                _ => return None,
            })
        })
        .collect()
}

/// What a window is to a shared window target, from what Windows says about it (`win::input_win` reads it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowFacts {
    /// Its top-level window is the target.
    pub is_target: bool,
    /// Its owner chain ends at the target (a dialog, an owned popup), and it is not the target itself.
    pub owned_by_target: bool,
    /// Same process as the target.
    pub same_process: bool,
    /// Same thread as the target.
    pub same_thread: bool,
    /// A menu or a dropdown list (class `#32768` or `ComboLBox`): the only top-level windows of the target's thread that take a press without
    /// being the target or its own dialog. A frameless window (any `WS_POPUP`, as Qt and WPF make them) is not one: it may be another window
    /// the phone does not see.
    pub menu: bool,
}

/// Whether input may go to a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Yes,
    /// A dialog another process made and gave the target as owner: not the shared window's, and the phone does not see it (owner decision
    /// 2026-11-07: typing goes only into the shared window and dialogs of its own process).
    ForeignDialog,
    /// Another window: not in front (keys), or over the target (a press).
    Other,
}

/// Where keys may go: the target, or a dialog of its own process that it owns. Another top-level window of the same program (a second
/// document window) is `Other`, and so is anything else; a dialog of another process that the target owns is `ForeignDialog`.
pub fn keys_reach(f: WindowFacts) -> Reach {
    if f.is_target || (f.owned_by_target && f.same_process) {
        Reach::Yes
    } else if f.owned_by_target {
        Reach::ForeignDialog
    } else {
        Reach::Other
    }
}

/// Where a press may land: where keys may go, and a menu or dropdown list of the target's own thread (separate top-level windows). A second
/// window of the same program over the shared one, which the phone cannot see (the capture shows the target alone), is `Other`: the press is
/// dropped as covered.
pub fn press_reach(f: WindowFacts) -> Reach {
    match keys_reach(f) {
        Reach::Other if f.same_thread && f.menu => Reach::Yes,
        r => r,
    }
}

/// What a move or an `up` does while a button is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragStep {
    /// Goes where it says.
    Go,
    /// A move onto what the phone does not see: the pointer stays at the last point that was on the shared window.
    Hold,
    /// An `up` onto what the phone does not see: the button is let go at the last point that was on the shared window, so a drag never drops
    /// text or a file into a window the phone cannot see.
    ReleaseAtLastSafe,
}

/// A move or an `up` (`kind`) with a button `held`, at a point `reach` says where it would land.
pub fn drag_step(kind: &str, held: bool, reach: Reach) -> DragStep {
    if !held || reach == Reach::Yes {
        return DragStep::Go;
    }
    match kind {
        "move" => DragStep::Hold,
        "up" => DragStep::ReleaseAtLastSafe,
        _ => DragStep::Go,
    }
}
/// Whether a button is held after `ops`, given whether one was before: a `down` holds one, an `up`, a `click` or a `release` lets it go.
pub fn held_after(held: bool, ops: &[Value]) -> bool {
    ops.iter().fold(held, |held, op| match op["k"].as_str() {
        Some("down") => true,
        Some("up" | "click" | "release") => false,
        _ => held,
    })
}

/// Text to type, if it may be typed: not empty, not too long, no control characters but new lines and tabs.
pub fn checked_text(text: &str) -> Option<&str> {
    (!text.is_empty() && text.chars().count() <= MAX_TEXT && text.chars().all(|c| !c.is_control() || c == '\n' || c == '\t' || c == '\r')).then_some(text)
}

/// One key going down or up, as `SendInput` takes it: a virtual key, or a UTF-16 unit typed as Unicode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEvent {
    Vk { vk: u16, extended: bool, up: bool },
    Unicode { unit: u16, up: bool },
}

/// A key with modifiers: the modifiers down, the key down and up, the modifiers up in reverse.
pub fn key_events(key: &str, mods: &[&str]) -> Vec<KeyEvent> {
    let Some((vk, extended)) = key_code(key) else { return vec![] };
    let mods: Vec<(u16, bool)> = mods.iter().filter_map(|m| mod_code(m)).collect();
    let mut out: Vec<KeyEvent> = mods.iter().map(|&(m, ext)| KeyEvent::Vk { vk: m, extended: ext, up: false }).collect();
    out.push(KeyEvent::Vk { vk, extended, up: false });
    out.push(KeyEvent::Vk { vk, extended, up: true });
    out.extend(mods.iter().rev().map(|&(m, ext)| KeyEvent::Vk { vk: m, extended: ext, up: true }));
    out
}

/// How a text is typed (`sc_text {nl, enter}`, daemon API 62): a new line as Shift+Enter, so that a chat box takes it as a new line instead of
/// sending what came before it, and Enter after the text, which sends it. A request that says neither types a new line as Enter, as before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextOpts {
    pub shift_newline: bool,
    pub submit: bool,
}

impl TextOpts {
    /// What a `text` request (the phone's, the daemon's or the app's) says: `nl: "shift_enter"` and `enter: true`; anything else is the default.
    pub fn from_request(req: &Value) -> TextOpts {
        TextOpts { shift_newline: req["nl"].as_str() == Some("shift_enter"), submit: req["enter"].as_bool() == Some(true) }
    }

    /// Puts these options in a request: nothing for the default, so that an older reader sees what it always saw.
    pub fn to_request(self, req: &mut Value) {
        if self.shift_newline {
            req["nl"] = json!("shift_enter");
        }
        if self.submit {
            req["enter"] = json!(true);
        }
    }
}

const VK_SHIFT: u16 = 0x10;

/// Text as the units it is typed in, one `SendInput` call each: a character as its UTF-16 units as Unicode (a character outside the BMP is its
/// two surrogates), a new line as Enter (programs do not take a Unicode carriage return as one) or as Shift+Enter, a tab as Tab, and Enter
/// after the text when it is to be sent. Shift+Enter is one unit, so typing that stops between units never leaves Shift down.
pub fn text_units(text: &str, opts: TextOpts) -> Vec<Vec<KeyEvent>> {
    let tap = |vk: u16| vec![KeyEvent::Vk { vk, extended: false, up: false }, KeyEvent::Vk { vk, extended: false, up: true }];
    let mut out = Vec::with_capacity(text.len() + 1);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let vk = match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                Some(0x0D)
            }
            '\n' => Some(0x0D),
            '\t' => Some(0x09),
            _ => None,
        };
        match vk {
            Some(0x0D) if opts.shift_newline => out.push(vec![
                KeyEvent::Vk { vk: VK_SHIFT, extended: false, up: false },
                KeyEvent::Vk { vk: 0x0D, extended: false, up: false },
                KeyEvent::Vk { vk: 0x0D, extended: false, up: true },
                KeyEvent::Vk { vk: VK_SHIFT, extended: false, up: true },
            ]),
            Some(vk) => out.push(tap(vk)),
            None => {
                let mut buf = [0u16; 2];
                for &unit in c.encode_utf16(&mut buf).iter() {
                    out.push(vec![KeyEvent::Unicode { unit, up: false }, KeyEvent::Unicode { unit, up: true }]);
                }
            }
        }
    }
    if opts.submit {
        out.push(tap(0x0D));
    }
    out
}

/// Text as key events, typed as a request with no options asks (a new line as Enter, nothing after the text).
pub fn text_events(text: &str) -> Vec<KeyEvent> {
    text_units(text, TextOpts::default()).concat()
}

/// A key of the table on a Mac, by its Windows virtual key: the Mac's virtual key code (`kVK_*`, the ANSI layout, as `CGEventCreateKeyboardEvent`
/// takes it). Insert is the Help key; the context-menu key has none. The Windows key alone is Command.
pub fn mac_key_code(vk: u16) -> Option<u16> {
    Some(match vk {
        0x0D => 0x24,
        0x09 => 0x30,
        0x08 => 0x33,
        0x2E => 0x75,
        0x2D => 0x72,
        0x1B => 0x35,
        0x20 => 0x31,
        0x26 => 0x7E,
        0x28 => 0x7D,
        0x25 => 0x7B,
        0x27 => 0x7C,
        0x24 => 0x73,
        0x23 => 0x77,
        0x21 => 0x74,
        0x22 => 0x79,
        0x5B => 0x37,
        0xBA => 0x29,
        0xBB => 0x18,
        0xBC => 0x2B,
        0xBD => 0x1B,
        0xBE => 0x2F,
        0xBF => 0x2C,
        0xC0 => 0x32,
        0xDB => 0x21,
        0xDC => 0x2A,
        0xDD => 0x1E,
        0xDE => 0x27,
        // Letters, in the ANSI layout's own order.
        0x41..=0x5A => [0x00, 0x0B, 0x08, 0x02, 0x0E, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2E, 0x2D, 0x1F, 0x23, 0x0C, 0x0F, 0x01, 0x11, 0x20, 0x09, 0x0D, 0x07, 0x10, 0x06][usize::from(vk - 0x41)],
        0x30..=0x39 => [0x1D, 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19][usize::from(vk - 0x30)],
        0x70..=0x7B => [0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F][usize::from(vk - 0x70)],
        _ => return None,
    })
}

/// `CGEventFlags` of the modifiers.
pub const MAC_FLAG_SHIFT: u64 = 0x0002_0000;
pub const MAC_FLAG_CONTROL: u64 = 0x0004_0000;
pub const MAC_FLAG_OPTION: u64 = 0x0008_0000;
pub const MAC_FLAG_COMMAND: u64 = 0x0010_0000;

/// A modifier on a Mac: its key code and its `CGEventFlags` bit. `meta` is Command and `alt` is Option, as on a Mac keyboard, where they sit.
pub fn mac_mod(m: &str) -> Option<(u16, u64)> {
    Some(match m {
        "ctrl" => (0x3B, MAC_FLAG_CONTROL),
        "shift" => (0x38, MAC_FLAG_SHIFT),
        "alt" => (0x3A, MAC_FLAG_OPTION),
        "meta" => (0x37, MAC_FLAG_COMMAND),
        _ => return None,
    })
}

/// One key going down or up on a Mac, with the modifier flags it carries (a posted event says its own modifiers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacKey {
    pub code: u16,
    pub down: bool,
    pub flags: u64,
}

/// A key with modifiers on a Mac: the modifiers down (each with the flags so far), the key down and up with all of them, the modifiers up in
/// reverse. Nothing for a key the Mac has not.
pub fn mac_key_events(key: &str, mods: &[&str]) -> Vec<MacKey> {
    let Some(code) = key_code(key).and_then(|(vk, _)| mac_key_code(vk)) else { return vec![] };
    let mods: Vec<(u16, u64)> = mods.iter().filter_map(|m| mac_mod(m)).collect();
    let mut out = Vec::with_capacity(mods.len() * 2 + 2);
    let mut flags = 0;
    for &(m, bit) in &mods {
        flags |= bit;
        out.push(MacKey { code: m, down: true, flags });
    }
    out.push(MacKey { code, down: true, flags });
    out.push(MacKey { code, down: false, flags });
    for &(m, bit) in mods.iter().rev() {
        flags &= !bit;
        out.push(MacKey { code: m, down: false, flags });
    }
    out
}

/// What typing a text is on a Mac: a key (a line end is Return, a tab is Tab), or one character as the UTF-16 units it is (one posted event
/// each, so that a character outside the BMP is never split).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacTyped {
    Key(u16),
    /// A key with Shift held (a new line as Shift+Return): its down and up both carry the Shift flag.
    ShiftKey(u16),
    Char([u16; 2], usize),
}

pub fn mac_text(text: &str) -> Vec<MacTyped> {
    mac_text_with(text, TextOpts::default())
}

/// `mac_text` as the request's options ask: a new line as Shift+Return, and Return after the text.
pub fn mac_text_with(text: &str, opts: TextOpts) -> Vec<MacTyped> {
    let line = if opts.shift_newline { MacTyped::ShiftKey(0x24) } else { MacTyped::Key(0x24) };
    let mut out = Vec::with_capacity(text.len() + 1);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                line
            }
            '\n' => line,
            '\t' => MacTyped::Key(0x30),
            _ => {
                let mut buf = [0u16; 2];
                let n = c.encode_utf16(&mut buf).len();
                MacTyped::Char(buf, n)
            }
        });
    }
    if opts.submit {
        out.push(MacTyped::Key(0x24));
    }
    out
}

/// Carbon's modifier bits (`RegisterEventHotKey`).
pub const CARBON_CMD: u32 = 0x0100;
pub const CARBON_SHIFT: u32 = 0x0200;
pub const CARBON_OPTION: u32 = 0x0800;
pub const CARBON_CONTROL: u32 = 0x1000;

/// The stop hotkey on a Mac: its key code and Carbon's modifiers (Alt is Option, Win is Command).
pub fn mac_hotkey(h: Hotkey) -> Option<(u32, u32)> {
    let code = mac_key_code(h.vk)?;
    let mut mods = 0;
    for (bit, carbon) in [(MOD_CONTROL, CARBON_CONTROL), (MOD_ALT, CARBON_OPTION), (MOD_SHIFT, CARBON_SHIFT), (MOD_WIN, CARBON_CMD)] {
        if h.mods & bit != 0 {
            mods |= carbon;
        }
    }
    Some((u32::from(code), mods))
}

/// Whether input the daemon stamped at `t` (its clock, which is this machine's) is still worth doing at `now`.
pub fn fresh(t: Option<u64>, now: u64) -> bool {
    t.is_some_and(|t| t <= now + TTL_MS && now.saturating_sub(t) <= TTL_MS)
}

/// The stop hotkey: `RegisterHotKey`'s modifiers and virtual key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u16,
}

pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;
pub const DEFAULT_HOTKEY: &str = "Ctrl+Alt+Shift+K";

/// `Ctrl+Alt+Shift+K` and the like. At least two modifiers, one of them Ctrl or Alt, and a letter, a digit or F1–F12: a hotkey that a
/// person types by accident, or that takes a key from every program, is refused.
pub fn parse_hotkey(s: &str) -> Option<Hotkey> {
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let (key, mods) = parts.split_last()?;
    let mut bits = 0;
    for m in mods {
        let bit = match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => MOD_CONTROL,
            "alt" => MOD_ALT,
            "shift" => MOD_SHIFT,
            "win" | "meta" => MOD_WIN,
            _ => return None,
        };
        if bits & bit != 0 {
            return None;
        }
        bits |= bit;
    }
    if bits.count_ones() < 2 || bits & (MOD_CONTROL | MOD_ALT) == 0 {
        return None;
    }
    let key = key.to_ascii_uppercase();
    let (vk, _) = key_code(&key).filter(|(vk, _)| (0x30..=0x39).contains(vk) || (0x41..=0x5A).contains(vk) || (0x70..=0x7B).contains(vk))?;
    Some(Hotkey { mods: bits, vk })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_only_to_the_target_and_its_own_dialogs_and_presses_also_to_its_own_menus() {
        let target = WindowFacts { is_target: true, same_process: true, same_thread: true, ..Default::default() };
        let own_dialog = WindowFacts { owned_by_target: true, same_process: true, ..Default::default() };
        let foreign_dialog = WindowFacts { owned_by_target: true, same_process: false, ..Default::default() };
        let second_window = WindowFacts { same_process: true, same_thread: true, ..Default::default() };
        let own_menu = WindowFacts { same_process: true, same_thread: true, menu: true, ..Default::default() };
        let other_program = WindowFacts::default();
        assert_eq!(keys_reach(target), Reach::Yes);
        assert_eq!(keys_reach(own_dialog), Reach::Yes, "a Save As of the shared program");
        assert_eq!(keys_reach(foreign_dialog), Reach::ForeignDialog, "another process's window the target owns: a credential prompt, or anything that named it as owner");
        assert_eq!(keys_reach(second_window), Reach::Other, "another top-level window of the same program");
        assert_eq!(keys_reach(own_menu), Reach::Other, "keys go to the window that has the focus, never to a menu as such");
        assert_eq!(keys_reach(other_program), Reach::Other);
        assert_eq!(press_reach(own_menu), Reach::Yes, "its own menus and dropdowns take clicks");
        assert_eq!(press_reach(second_window), Reach::Other, "a window the phone does not see takes no click");
        assert_eq!(press_reach(foreign_dialog), Reach::ForeignDialog);
        assert_eq!(press_reach(WindowFacts { menu: true, ..Default::default() }), Reach::Other, "another program's menu");
        let frameless = WindowFacts { same_process: true, same_thread: true, menu: false, ..Default::default() };
        assert_eq!(press_reach(frameless), Reach::Other, "a frameless window of the same program (WPF, Qt) is not a menu: the phone may not see it");
    }

    #[test]
    fn a_drag_never_drops_where_the_phone_does_not_see() {
        assert_eq!(drag_step("move", true, Reach::Yes), DragStep::Go);
        assert_eq!(drag_step("move", true, Reach::Other), DragStep::Hold, "the pointer stays on the shared window");
        assert_eq!(drag_step("up", true, Reach::Other), DragStep::ReleaseAtLastSafe, "let go at the last safe point, not over the covering window");
        assert_eq!(drag_step("up", true, Reach::ForeignDialog), DragStep::ReleaseAtLastSafe);
        assert_eq!(drag_step("move", false, Reach::Other), DragStep::Go, "no button held: a move is only a move");
        assert_eq!(drag_step("up", true, Reach::Yes), DragStep::Go);
    }
    #[test]
    fn a_release_has_no_place_and_a_held_button_is_followed_through_the_ops() {
        assert_eq!(checked_ops(&json!([{"k": "release", "x": 5, "y": 6}])).unwrap(), [json!({"k": "release"})], "no coordinates go with it");
        let ops = |v: Value| checked_ops(&v).unwrap();
        assert!(held_after(false, &ops(json!([{"k": "down", "x": 1, "y": 1}, {"k": "move", "x": 2, "y": 2}]))));
        assert!(!held_after(true, &ops(json!([{"k": "up", "x": 2, "y": 2}]))));
        assert!(!held_after(false, &ops(json!([{"k": "click", "x": 1, "y": 1}]))), "a click lets go of what it pressed");
        assert!(!held_after(true, &ops(json!([{"k": "release"}]))));
        assert!(held_after(true, &ops(json!([{"k": "move", "x": 3, "y": 3}]))));
    }
    #[test]
    fn only_input_a_screen_takes_goes_and_a_bad_op_refuses_the_message() {
        let ok = json!([
            {"k": "move", "x": 10.5, "y": 20},
            {"k": "down", "x": 1, "y": 2},
            {"k": "up", "x": 1, "y": 2, "b": "left"},
            {"k": "click", "x": 3, "y": 4, "b": "right"},
            {"k": "click", "x": 3, "y": 4, "n": 2},
            {"k": "wheel", "x": 5, "y": 6, "dx": 0, "dy": -240.4},
            {"k": "key", "key": "S", "mods": ["shift", "ctrl", "ctrl"]},
            {"k": "key", "key": "F5"},
        ]);
        let got = checked_ops(&ok).unwrap();
        assert_eq!(got[1]["b"], "left", "a button defaults to left");
        assert_eq!(got[4]["n"], 2);
        assert_eq!(got[5]["dy"], -240.0);
        assert_eq!(got[6]["mods"], json!(["ctrl", "shift"]), "in a fixed order, once each");
        assert_eq!(got[7]["mods"], json!([]));
        for bad in [
            json!([]),
            json!({"k": "move", "x": 1, "y": 1}),
            json!([{"k": "eval", "x": 1, "y": 1}]),
            json!([{"k": "move", "x": -1, "y": 1}]),
            json!([{"k": "move", "x": 1e9, "y": 1}]),
            json!([{"k": "move", "x": "1", "y": 1}]),
            json!([{"k": "click", "x": 1, "y": 1, "b": "x1"}]),
            json!([{"k": "click", "x": 1, "y": 1, "n": 3}]),
            json!([{"k": "key", "key": "LWin"}]),
            json!([{"k": "key", "key": "a"}]),
            json!([{"k": "key", "key": "F13"}]),
            json!([{"k": "key", "key": "Delete", "mods": ["win"]}]),
            json!([{"k": "key", "key": "Delete", "mods": ["ctrl", "shift", "alt", "meta", "ctrl"]}]),
            json!([{"k": "key", "key": "Delete", "mods": "ctrl"}]),
            json!([{"k": "wheel", "x": 1, "y": 1, "dx": 0}]),
            json!(vec![json!({"k": "move", "x": 1, "y": 1}); MAX_OPS + 1]),
        ] {
            assert_eq!(checked_ops(&bad), None, "{bad}");
        }
    }

    #[test]
    fn a_key_with_modifiers_presses_them_around_it() {
        let ev = key_events("S", &["ctrl", "shift"]);
        let vk = |v: u16, up: bool| KeyEvent::Vk { vk: v, extended: false, up };
        assert_eq!(ev, [vk(0x11, false), vk(0x10, false), vk(0x53, false), vk(0x53, true), vk(0x10, true), vk(0x11, true)]);
        assert_eq!(key_events("ArrowLeft", &[]), [KeyEvent::Vk { vk: 0x25, extended: true, up: false }, KeyEvent::Vk { vk: 0x25, extended: true, up: true }]);
        assert_eq!(key_events("F12", &[]).len(), 2);
        assert!(key_events("Nope", &["ctrl"]).is_empty());
        // The Windows key: alone it opens Start, held it is an extended modifier (Win+E).
        let win = |up: bool| KeyEvent::Vk { vk: 0x5B, extended: true, up };
        assert_eq!(key_events("Meta", &[]), [win(false), win(true)]);
        assert_eq!(key_events("E", &["meta"]), [win(false), vk(0x45, false), vk(0x45, true), win(true)]);
        assert_eq!(checked_ops(&json!([{"k": "key", "key": "L", "mods": ["meta"]}])).unwrap()[0]["mods"], json!(["meta"]));
        assert_eq!(key_code("0"), Some((0x30, false)));
        assert_eq!(key_code("F1"), Some((0x70, false)));
        assert_eq!(key_code("F0"), None);
    }

    #[test]
    fn text_is_typed_as_unicode_and_line_ends_as_enter() {
        let ev = text_events("é\r\n😀\tx");
        let units: Vec<String> = ev
            .iter()
            .filter(|e| !matches!(e, KeyEvent::Vk { up: true, .. } | KeyEvent::Unicode { up: true, .. }))
            .map(|e| match e {
                KeyEvent::Vk { vk, .. } => format!("vk{vk:x}"),
                KeyEvent::Unicode { unit, .. } => format!("u{unit:x}"),
            })
            .collect();
        assert_eq!(units, ["ue9", "vkd", "ud83d", "ude00", "vk9", "u78"], "one Enter for CR LF; the emoji as its two surrogates");
        assert_eq!(ev.len(), units.len() * 2, "every key goes up again");
        assert_eq!(checked_text("Mật khẩu 123"), Some("Mật khẩu 123"));
        assert_eq!(checked_text("line\nline"), Some("line\nline"));
        for bad in ["", "\u{7}bell", "\u{1b}[2J"] {
            assert_eq!(checked_text(bad), None, "{bad:?}");
        }
        assert_eq!(checked_text(&"x".repeat(MAX_TEXT + 1)), None);
    }

    #[test]
    fn on_a_mac_meta_is_command_and_alt_is_option_and_keys_carry_their_modifiers() {
        let k = |code: u16, down: bool, flags: u64| MacKey { code, down, flags };
        // Cmd+S: Command down, S with Command, Command up.
        assert_eq!(mac_key_events("S", &["meta"]), [k(0x37, true, MAC_FLAG_COMMAND), k(0x01, true, MAC_FLAG_COMMAND), k(0x01, false, MAC_FLAG_COMMAND), k(0x37, false, 0)]);
        let both = MAC_FLAG_CONTROL | MAC_FLAG_OPTION;
        assert_eq!(mac_key_events("ArrowLeft", &["ctrl", "alt"]), [k(0x3B, true, MAC_FLAG_CONTROL), k(0x3A, true, both), k(0x7B, true, both), k(0x7B, false, both), k(0x3A, false, MAC_FLAG_CONTROL), k(0x3B, false, 0)]);
        assert_eq!(mac_key_events("Meta", &[]), [k(0x37, true, 0), k(0x37, false, 0)], "the Windows key alone is Command");
        assert!(mac_key_events("ContextMenu", &[]).is_empty(), "a Mac has no context-menu key");
        // Every key of the table but that one has a Mac key, and no two share one.
        let mut codes: Vec<u16> = KEYS.iter().filter(|(n, ..)| *n != "ContextMenu").map(|(_, vk, _)| mac_key_code(*vk).unwrap()).collect();
        codes.extend((b'A'..=b'Z').chain(b'0'..=b'9').map(|c| mac_key_code(u16::from(c)).unwrap()));
        codes.extend((1..=12).map(|n| mac_key_code(0x6F + n).unwrap()));
        let n = codes.len();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), n);
        assert_eq!((mac_key_code(u16::from(b'A')), mac_key_code(u16::from(b'K')), mac_key_code(u16::from(b'0')), mac_key_code(0x70)), (Some(0x00), Some(0x28), Some(0x1D), Some(0x7A)));
        // The default stop hotkey: Ctrl+Option+Shift+K.
        assert_eq!(mac_hotkey(parse_hotkey(DEFAULT_HOTKEY).unwrap()), Some((0x28, CARBON_CONTROL | CARBON_OPTION | CARBON_SHIFT)));
        assert_eq!(mac_hotkey(parse_hotkey("Win+Alt+3").unwrap()), Some((0x14, CARBON_CMD | CARBON_OPTION)));
    }

    #[test]
    fn text_on_a_mac_is_one_event_a_character_and_line_ends_as_return() {
        let units = |s: &str| {
            let mut b = [0u16; 2];
            let n = s.chars().next().unwrap().encode_utf16(&mut b).len();
            MacTyped::Char(b, n)
        };
        assert_eq!(mac_text("é\r\n😀\tx\n"), [units("é"), MacTyped::Key(0x24), units("😀"), MacTyped::Key(0x30), units("x"), MacTyped::Key(0x24)]);
        assert_eq!(units("😀"), MacTyped::Char([0xD83D, 0xDE00], 2), "both surrogates in one event");
        let opts = TextOpts { shift_newline: true, submit: true };
        assert_eq!(mac_text_with("a\r\nb\n", opts), [units("a"), MacTyped::ShiftKey(0x24), units("b"), MacTyped::ShiftKey(0x24), MacTyped::Key(0x24)], "new lines with Shift, then Return sends");
    }

    #[test]
    fn a_text_s_new_lines_may_be_shift_enter_and_enter_may_follow_it() {
        use serde_json::json;
        let shift = KeyEvent::Vk { vk: 0x10, extended: false, up: false };
        let units = text_units("a\nb", TextOpts { shift_newline: true, submit: false });
        assert_eq!(units.len(), 3);
        assert_eq!(units[1], [shift, vk_ev(0x0D, false), vk_ev(0x0D, true), KeyEvent::Vk { vk: 0x10, extended: false, up: true }], "Shift+Enter in one call: Shift is never left down");
        let sent = text_units("a\r\n", TextOpts { shift_newline: false, submit: true });
        assert_eq!(sent, [vec![KeyEvent::Unicode { unit: 0x61, up: false }, KeyEvent::Unicode { unit: 0x61, up: true }], vec![vk_ev(0x0D, false), vk_ev(0x0D, true)], vec![vk_ev(0x0D, false), vk_ev(0x0D, true)]]);
        assert_eq!(text_events("x\ny"), text_units("x\ny", TextOpts::default()).concat(), "no options: as before");
        // The request's words, both ways; anything else is the default.
        assert_eq!(TextOpts::from_request(&json!({"nl": "shift_enter", "enter": true})), TextOpts { shift_newline: true, submit: true });
        assert_eq!(TextOpts::from_request(&json!({"nl": "enter", "enter": "yes"})), TextOpts::default());
        let mut req = json!({"text": "x"});
        TextOpts::default().to_request(&mut req);
        assert_eq!(req, json!({"text": "x"}), "an older reader sees nothing new");
        TextOpts { shift_newline: true, submit: true }.to_request(&mut req);
        assert_eq!(TextOpts::from_request(&req), TextOpts { shift_newline: true, submit: true });
    }

    fn vk_ev(vk: u16, up: bool) -> KeyEvent {
        KeyEvent::Vk { vk, extended: false, up }
    }

    #[test]
    fn late_input_is_not_done() {
        assert!(fresh(Some(1000), 1500));
        assert!(fresh(Some(1000), 2000));
        assert!(!fresh(Some(1000), 2001));
        assert!(!fresh(Some(5000), 1000), "from the future");
        assert!(!fresh(None, 1000));
    }

    #[test]
    fn the_stop_hotkey_needs_two_modifiers_one_of_them_ctrl_or_alt() {
        assert_eq!(parse_hotkey(DEFAULT_HOTKEY), Some(Hotkey { mods: MOD_CONTROL | MOD_ALT | MOD_SHIFT, vk: 0x4B }));
        assert_eq!(parse_hotkey("ctrl + shift + f9"), Some(Hotkey { mods: MOD_CONTROL | MOD_SHIFT, vk: 0x78 }));
        assert_eq!(parse_hotkey("Win+Alt+3"), Some(Hotkey { mods: MOD_WIN | MOD_ALT, vk: 0x33 }));
        for bad in ["K", "Ctrl+K", "Shift+Win+K", "Ctrl+Ctrl+K", "Ctrl+Alt+Enter", "Ctrl+Alt+", "Ctrl+Hyper+K", ""] {
            assert_eq!(parse_hotkey(bad), None, "{bad:?}");
        }
    }
}
