use super::*;

fn keys(screen: &str) -> Option<Vec<String>> {
    detect(screen).map(|p| p.keys)
}

#[test]
fn choices_that_outlast_the_prompt_are_named() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    assert_eq!(lasting("Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for npm test commands in D:\\proj\n   3. No, and tell Claude what to do differently (esc)\n"), ["2"]);
    assert_eq!(lasting("Do you want to make this edit?\n ❯ 1. Yes\n   2. Yes, allow all edits during this session (shift+tab)\n   3. No\n"), ["2"]);
    assert_eq!(lasting("Allow execution of: 'git status'?\n● 1. Yes, allow once\n  2. Yes, allow always\n  3. No, suggest changes (esc)\n"), ["2"]);
    assert_eq!(lasting("▌Allow command?\n▌ $ cargo build\n▌ Yes (y)   Always (a)   No, provide feedback (n)\n"), ["a"]);
    assert_eq!(lasting("Add file to the chat? (Y)es/(N)o/(D)on't ask again [Yes]: \n"), ["d"]);
    // Trust is kept: its yes lasts, whatever it is called.
    assert_eq!(lasting("Do you trust the files in this folder?\n ❯ 1. Yes, proceed\n   2. No, exit\n"), ["1"]);
    // Nothing that lasts: nothing named.
    assert!(lasting("Continue? (y/n)\n").is_empty());
}

/// Menus built from the labels of the installed agents, or traced from their shape.
#[test]
fn a_lasting_choice_has_no_way_to_be_answered_from_a_phone() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    assert_eq!(lasting("Allow network access to example.com?\n ❯ 1. Yes, just this once (y)\n   2. No, and block this host in the future\n   3. No, and tell Codex what to do differently (esc)\n"), ["2"]);
    assert_eq!(lasting("Resume this conversation?\n ❯ 1. Resume\n   2. Don't ask me again\n"), ["2"]);
    assert_eq!(lasting("Enable auto mode?\n ❯ 1. OK\n   2. Don't show again\n"), ["2"]);
    assert_eq!(lasting("Always allow this tool?\n ❯ 1. Yes\n   2. No\n"), ["1"]);
    assert_eq!(lasting("Allow this tool?\n ❯ 1. Enable\n   2. Enable for this chat\n   3. Decline\n"), ["2"]);
    assert_eq!(lasting("Allow this tool?\n ❯ 1. Allow (this chat)\n   2. Yes (until you restart)\n   3. No\n"), ["1", "2"]);
    assert_eq!(lasting("Use this tool?\n ❯ 1. Grant\n   2. Use for this chat\n   3. Turn on for good\n   4. No\n"), ["2", "3"]);
    assert_eq!(lasting("Remember this for all projects.\nContinue? (y/n)\n"), ["y"]);
    assert_eq!(lasting("Do you trust this folder?\nContinue? (y/n)\n"), ["y"]);
    assert_eq!(lasting("Set up cloud access\n ❯ 1. Yes, run hooks for cloud sessions\n   2. Yes, use my enabled plugins in cloud sessions\n   3. No\n"), ["1", "2"]);
    assert_eq!(lasting("Do you want to proceed?\n ❯ 1. Yes (y)\n   2. Yes, and don't ask again (a)\n   3. No (n)\n"), ["2", "a"], "by its number and by its letter");
}

/// An ordinary question stays answerable, whatever common word it or the output above it contains.
#[test]
fn ordinary_menus_keep_their_buttons_on_common_words() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    for menu in [
        "Should I run all the tests?\n ❯ 1. Yes\n   2. No\n",
        "Fixed all three warnings.\nShould I commit?\n ❯ 1. Yes\n   2. No\n",
        "Ran the session cleanup.\nShip it?\n ❯ 1. Yes, ship it\n   2. No\n",
        "Deleted all logs.\nContinue? (y/n)\n",
        "Which tests?\n ❯ 1. All\n   2. Changed only\n",
        "Which style?\n ❯ 1. Block\n   2. Inline\n",
        "Session cookies or JWT?\n ❯ 1. Session cookies\n   2. JWT\n",
        "How should I proceed?\n ❯ 1. Run the tests first\n      They take a minute\n   2. Use the old API\n      It still works\n   3. Type something.\n",
        "Should I set up CI for this project?\n ❯ 1. Yes\n   2. No\n",
        "Updated the README for this project.\nShould I commit?\n ❯ 1. Yes\n   2. No\n",
        "Add a config for this repo? (y/n)\n",
        "Which test runner?\n ❯ 1. Vitest\n      Fits the setup for this project\n   2. Jest\n      Already in the repo\n",
        "Apply to the other files?\n ❯ 1. Yes, all of them\n   2. Just this one\n   3. No\n",
        "Which tests should I run?\n ❯ 1. Run all tests\n      Takes five minutes\n   2. Run the changed ones\n      Faster\n",
    ] {
        assert!(lasting(menu).is_empty(), "{menu}");
    }
    // The same choices without descriptions, or with a tool's line above, are a request.
    assert_eq!(lasting("How should I proceed?\n ❯ 1. Run the tests first\n   2. Use the old API\n   3. No\n"), ["1", "2"]);
    assert_eq!(lasting("● Bash(npm test)\nHow should I proceed?\n ❯ 1. Run the tests first\n      They take a minute\n   2. No\n      Stop\n"), ["1"]);
    // A strong word right over a question still makes its yes last.
    assert_eq!(lasting("Remember this for all projects.\nContinue?\n ❯ 1. Yes\n   2. No\n"), ["1"]);
}

#[test]
fn what_is_cheap_to_tell_is_told() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    // A question of trust, however long the explanation under it.
    assert_eq!(lasting("Do you trust this folder?\nIt may contain scripts.\nKelpie cannot check them.\nThis is kept.\n ❯ 1. Yes, proceed\n   2. No, exit\n"), ["1"]);
    // The yes of a lasting question, by any word of consent.
    assert_eq!(lasting("Always allow this tool?\n ❯ 1. OK\n   2. Cancel\n"), ["1"]);
    assert_eq!(lasting("Do you trust this folder?\n ❯ 1. OK\n   2. Cancel\n"), ["1"]);
    // A line starting in lowercase is a wrap, not a description.
    assert_eq!(lasting("Allow this?\n ❯ 1. Yes\n   2. Allow\n      for this chat\n   3. No\n"), ["2"]);
    assert_eq!(lasting("May I run it?\n ❯ 1. Yes\n   2. Yes, keep running these\n      commands here\n   3. No\n"), ["2"]);
    // A refusal is a refusal up to its comma or dash.
    for label in ["Don't ask for this tool", "Skip permission checks", "No more prompts", "Don't prompt"] {
        assert_eq!(lasting(&format!("Proceed?\n ❯ 1. Yes\n   2. {label}\n")), ["2"], "{label}");
    }
    assert_eq!(lasting("Which one?\n ❯ 1. Don't ask for this tool\n   2. Fine\n"), ["1"], "strong on any question");
}

/// The accepted limit of recognition: a term in a description with no word that lasts is not told from a description.
#[test]
fn a_description_with_no_lasting_word_is_read_as_a_description() {
    assert!(detect("Allow this?\n ❯ 1. Yes\n      Applies to every chat\n   2. No\n").unwrap().lasting.is_empty());
}

/// The accepted limit of recognition: a scope named only in the question leaves its plain yes answerable. On the choice it counts.
#[test]
fn a_scope_named_only_in_the_question_leaves_a_plain_yes_answerable() {
    assert!(detect("Allow this for this project?\n ❯ 1. Yes\n   2. No\n").unwrap().lasting.is_empty());
    assert_eq!(detect("Allow this for this project?\n ❯ 1. Yes\n   2. Yes, for this project\n   3. No\n").unwrap().lasting, ["2"]);
    assert_eq!(detect("Which one?\n ❯ 1. Yes, for this project\n   2. Fine\n").unwrap().lasting, ["1"]);
}

/// What is hidden on a phone among the labels of the installed agents, on an ordinary question and on one that names permission. Hold
/// any change of the rules against this: a row that moves is a real menu that changes.
#[test]
fn real_labels() {
    // (label, hidden on `Which one?`, hidden on `Allow this?`)
    let rows: &[(&str, bool, bool)] = &[
        // Claude Code 2.1.314.
        ("Accept terms · Help improve our AI models: OFF", true, true),
        ("Accept terms · Help improve our AI models: OFF (for emails with your domain)", true, true),
        ("Accept terms · Help improve our AI models: ON", true, true),
        ("Allow", false, false),
        ("Allow carve-outs", true, true),
        ("Allow possible downgrade to stable version", true, true),
        ("Always copy full response", true, true),
        ("Continue", false, false),
        ("Continue automatically at usage limit", true, true),
        ("Continue now at lower priority", true, true),
        ("Continue this session in the cloud", true, true),
        ("Continue with browser tools", true, true),
        ("Continue with usage credits", true, true),
        ("Continue without browser tools", true, true),
        ("Continue without these settings", true, true),
        ("Continue without using this MCP server", true, true),
        ("Deny — drop it and tell the sender it was declined", false, false),
        ("Disable", false, true),
        ("Disable all LSP recommendations", false, true),
        ("Don't ask again", true, true),
        ("Don't ask me again", true, true),
        ("Don't show again", true, true),
        ("Enable", false, false),
        ("Enable Remote Control", false, true),
        ("Enable Remote Control for all sessions", true, true),
        ("Enable with latest channel", false, true),
        ("Enable with stable channel", false, true),
        ("Exit and fix manually", false, true),
        ("Exit and stop tasks", false, true),
        ("Exit without making changes", false, true),
        ("Keep waiting", false, true),
        ("Keep worktree", false, true),
        ("Keep worktree and tmux session", false, true),
        ("Keep worktree, end tmux session", false, true),
        ("Never mind", false, true),
        ("No", false, false),
        ("No Sandbox", false, true),
        ("No — ask me first, as in Manual mode", false, false),
        ("No advisor", false, true),
        ("No, and don't show plugin installation hints again", true, true),
        ("No, don't run hooks for cloud sessions", true, true),
        ("No, keep it", false, false),
        ("No, keep planning", false, false),
        ("No, keep them on this machine", false, false),
        ("No, keep them on this machine only", false, false),
        ("No, keep them to this machine", false, false),
        ("No, not now", false, false),
        ("No, refine with Ultraplan in a cloud session", true, true),
        ("Run and only show findings here", true, true),
        ("Run and post the findings to the PR as me", true, true),
        ("Save to file", false, true),
        ("Set up GitHub Actions workflows", false, true),
        ("Skip", false, false),
        ("Skip — use Claude Code defaults (auto-updates)", false, false),
        ("Skip for now (you can run /install-github-app again later)", false, true),
        ("Skip the /copy picker", false, true),
        ("Skip workflow update (configure secrets only)", false, true),
        ("Stop ultraplan", false, true),
        ("Stop ultrareview", false, true),
        ("Turn off suggestions", false, true),
        ("Turn on", false, false),
        ("Turn them on", false, true),
        ("Use a {kind} ({left} left, until {date})", false, true),
        ("Use auto mode during plan", true, true),
        ("Use credentials already in my environment", false, true),
        ("Use custom API key:", false, true),
        ("Use this MCP server", false, true),
        ("Use this and all future MCP servers in this project", true, true),
        ("Use this machine's settings in cloud sessions", true, true),
        ("Use tmux instead", false, true),
        ("Yes", false, false),
        ("Yes, and don’t ask again for", true, true),
        ("Yes, and remember this directory", true, true),
        ("Yes, delete it", false, true),
        ("Yes, for this session", true, true),
        ("Yes, offer this machine's MCP servers", false, true),
        ("Yes, register this computer again", false, true),
        ("Yes, run /web-setup", false, true),
        ("Yes, run hooks for cloud sessions", true, true),
        ("Yes, run it", false, false),
        ("Yes, send my settings", false, true),
        ("Yes, set auto mode as my default permission mode", true, true),
        ("Yes, use my enabled plugins in cloud sessions", true, true),
        // Also Claude Code, not in the scan's list of first words.
        ("Yes, continue", false, false),
        ("Yes, but ask again next time", false, false),
        // Codex.
        ("Yes, just this once (y)", false, false),
        ("No, continue without running it", false, false),
        ("No, and tell Codex what to do differently (esc)", false, false),
        ("No, and block this host in the future", true, true),
        ("Yes, and don't ask again for this command (a)", true, true),
    ];
    let hidden = |question: &str, label: &str| detect(&format!("{question}\n ❯ 1. {label}\n   2. Something else\n")).unwrap().lasting.iter().any(|k| k == "1");
    let wrong: Vec<String> = rows
        .iter()
        .filter(|(label, plain, permission)| hidden("Which one?", label) != *plain || hidden("Allow this?", label) != *permission)
        .map(|(label, plain, permission)| format!("{label}: expected {plain}/{permission}, got {}/{}", hidden("Which one?", label), hidden("Allow this?", label)))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_phones_answer_to_a_prompt_with_a_lasting_choice_is_one_of_its_plain_choices() {
    let p = detect("Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again\n   3. No\n").unwrap();
    assert_eq!(p.selected.as_deref(), Some("1"));
    for ok in [(None, Some("1")), (None, Some("3")), (Some("1"), None), (Some("esc"), None), (Some("enter"), None), (None, Some(""))] {
        assert!(p.plain_answer(ok.0, ok.1), "{ok:?}");
    }
    for no in [(None, Some("2")), (Some("2"), None), (None, Some("2x")), (None, Some("2\u{200B}")), (None, Some("yes")), (None, Some("esc")), (None, Some(" 1"))] {
        assert!(!p.plain_answer(no.0, no.1), "{no:?}");
    }
    // The marker on the lasting one: Enter would choose it.
    let on_it = detect("Do you want to proceed?\n   1. Yes\n ❯ 2. Yes, and don't ask again\n   3. No\n").unwrap();
    assert_eq!(on_it.selected.as_deref(), Some("2"));
    assert!(!on_it.plain_answer(Some("enter"), None) && !on_it.plain_answer(None, Some("")));
    // No marker to go by: nor is Enter known to be safe.
    let y = detect("Always allow this command? (y/n)\n").unwrap();
    assert!(!y.plain_answer(Some("enter"), None) && !y.plain_answer(None, Some("yes")) && !y.plain_answer(None, Some("y")));
    assert!(y.plain_answer(None, Some("n")));
    // With nothing that lasts, anything goes as before.
    let plain = detect("Continue? (y/n)\n").unwrap();
    assert!(plain.plain_answer(None, Some("yes")) && plain.plain_answer(Some("enter"), None));
}

#[test]
fn a_no_that_comes_back_next_time_stays_answerable() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    assert!(lasting("Allow this read?\n ❯ 1. Yes\n   2. No, and ask again next time\n").is_empty());
    assert!(lasting("Would you like to run the following command?\n ❯ 1. Yes, just this once (y)\n   2. No, continue without running it\n   3. No, and tell Codex what to do differently (esc)\n").is_empty());
    assert!(lasting("Run it?\n ❯ 1. Yes\n   2. Yes, run it\n   3. Yes, continue\n   4. No\n").is_empty());
}

#[test]
fn an_action_alone_does_not_make_a_question_of_permission() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    assert!(lasting("Which file should I edit?\n ❯ 1. a.rs\n   2. b.rs\n").is_empty());
    let form = "Should I create a PR?\n ❯ 1. Yes, create it\n      Opens a PR against main\n   2. Yes\n      With a draft title\n   3. No\n      Leave the branch\n   4. Type something.\n";
    assert!(lasting(form).is_empty(), "consent-led choices with descriptions");
    // A word that lasts still hides.
    let lasts = "Should I create a PR?\n ❯ 1. Yes\n      Just this one\n   2. Yes, and always do\n      For every branch\n   3. No\n      Leave it\n";
    assert_eq!(lasting(lasts), ["2"]);
    // Asked plainly, with nothing to say it is not a request.
    assert_eq!(lasting("May I run it?\n ❯ 1. Yes\n   2. Yes, ship it\n   3. No\n"), ["2"]);
}

#[test]
fn a_real_one_time_yes_with_a_condition_or_a_description_is_answerable() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    assert!(lasting("Allow this read outside the working directories?\n ❯ 1. Yes, but ask again next time\n   2. No\n").is_empty());
    assert!(lasting("Allow this read?\n ❯ 1. Yes\n      Reads one file\n   2. No\n      Stops here\n").is_empty(), "the first line is the answer");
    assert_eq!(lasting("Allow this read?\n ❯ 1. Yes\n      Reads one file\n   2. Yes, read everything from now on\n      No more asking\n   3. No\n"), ["2"]);
}

#[test]
fn a_question_that_is_not_about_permission_keeps_its_buttons() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    assert!(lasting("Ship it?\n ❯ 1. Yes, ship it\n   2. No\n").is_empty());
    // The agent's question form: a description line under each option, and a way to say something else.
    let form = "Should I apply the fix?\n ❯ 1. Yes\n      Apply the fix\n   2. No\n      Leave it\n   3. Type something.\n";
    assert_eq!(detect(form).unwrap().keys, ["1", "2", "3"]);
    assert!(lasting(form).is_empty());
    // Such a menu with words that last still hides them.
    assert_eq!(lasting("Ship it?\n ❯ 1. Yes, ship it\n   2. Yes, and ship everything from now on\n   3. No\n"), ["2"]);
}

#[test]
fn a_tool_line_or_a_question_of_permission_keeps_unknown_labels_refused() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    // The same labels as the question above, once the screen shows what is at stake.
    for above in ["Do you want to proceed?", "Allow this?", "May I run it?", "Bash(npm test)\nReady?", "● Edit(src/a.rs)\nShall I?", "$ cargo build\nGo?"] {
        assert_eq!(lasting(&format!("{above}\n ❯ 1. Yes\n   2. Yes, ship it\n   3. No\n")), ["2"], "{above}");
    }
    // Or the choices speak of it themselves.
    assert_eq!(lasting("Apply this change?\n ❯ 1. Yes, allow once\n   2. Modify with an editor\n   3. No\n"), ["2"]);
    assert_eq!(lasting("Next?\n ❯ 1. Proceed\n   2. Keep going without asking\n"), ["2"]);
    assert_eq!(lasting("Next?\n ❯ 1. Proceed\n   2. Something new\n"), ["2"], "a word of consent other than yes");
}

#[test]
fn the_question_of_a_yes_or_no_can_be_the_lasting_part() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    assert_eq!(lasting("Always allow this command? (y/n)\n"), ["y"]);
    assert_eq!(lasting("Always allow this command?\n(y/n)\n"), ["y"]);
    assert_eq!(lasting("Allow from now on? [Y/n] "), ["y"]);
    assert!(lasting("Allow this command? (y/n)\n").is_empty());
}

#[test]
fn keys_are_told_apart_by_case_only_where_the_prompt_does() {
    let p = detect("Permission required: edit src/main.rs\n  Allow (a)   Allow always (A)   Deny (d)\n").unwrap();
    assert_eq!(p.keys, ["a", "A", "d"]);
    assert_eq!(p.lasting, ["A"], "the once key stays answerable");
    // Where it does not, a capital is the same key.
    let p = detect("Allow?\n  Yes (Y)   Always (A)   No (N)\n").unwrap();
    assert_eq!(p.keys, ["y", "a", "n"]);
    assert_eq!(p.lasting, ["a"]);
}

#[test]
fn the_labels_of_lasting_modes_are_known() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    for label in ["Yes, auto-accept edits", "Yes, and bypass permissions", "Yes, for this project", "Yes, from now on", "Allow all edits", "Yes, trust for this repository"] {
        assert_eq!(lasting(&format!("Do you want to proceed?\n ❯ 1. Yes\n   2. {label}\n   3. No\n")), ["2"], "{label}");
    }
}

#[test]
fn an_item_wrapped_in_a_narrow_pane_is_read_whole() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    assert_eq!(lasting("Do you want to make this edit?\n ❯ 1. Yes\n   2. Yes, allow all edits during this\n      session (shift+tab)\n   3. No\n"), ["2"]);
    assert_eq!(lasting("Proceed?\n ❯ 1. Yes\n   2. Yes, keep it\n      for this project\n   3. No\n"), ["2"]);
    // The last item too; a hint below it is not its text.
    assert_eq!(lasting("Proceed?\n ❯ 1. No\n   2. Yes, and do not\n      ask again\n"), ["2"]);
    assert!(lasting("Proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel · session settings\n").is_empty());
}

#[test]
fn on_a_question_of_permission_what_cannot_be_told_counts_as_lasting() {
    let lasting = |s: &str| detect(s).unwrap().lasting;
    assert_eq!(lasting("Allow this?\n ❯ 1. Yes\n   2. Yes, and manually approve edits\n   3. No, keep planning\n"), ["2"]);
    assert_eq!(lasting("Allow this?\n ❯ 1. Allow\n   2. Something new an agent came up with\n   3. Deny\n"), ["2"]);
    // Plain once and plain no, in the wordings agents use.
    assert!(lasting("Allow this?\n ❯ 1. Yes, allow once\n   2. No, suggest changes (esc)\n").is_empty());
    assert!(lasting("Allow this?\n ❯ 1. Allow\n   2. Reject\n").is_empty());
    assert!(lasting("Allow this?\n ❯ 1. Yes, proceed\n   2. No, and tell Claude what to do differently (esc)\n").is_empty());
    // A choice that is not about permission is the phone's to make.
    assert!(lasting("Which approach?\n ❯ 1. Rewrite it\n   2. Patch it\n").is_empty());
    // No numbers: every key beyond yes and no.
    assert_eq!(lasting("Confirm\nSure?\n[Y] Yes  [A] Yes to All  [N] No  [L] No to All  [S] Suspend  [?] Help (default is \"Y\"): "), ["a", "l", "s", "?"]);
    assert_eq!(lasting("Add file? (Y)es/(N)o/(A)ll/(S)kip all/(D)on't ask again [Yes]: "), ["a", "s", "d"]);
    assert_eq!(lasting("(1/2) Stage this hunk [y,n,q,a,d,e,?]? "), ["q", "a", "d", "e", "?"]);
}

#[test]
fn claude_permission_menu() {
    let s = "● Bash(npm test)\n\n Bash command\n   npm test\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for npm test commands in D:\\proj\n   3. No, and tell Claude what to do differently (esc)\n";
    let p = detect(s).unwrap();
    assert_eq!(p.keys, ["1", "2", "3"]);
    assert_eq!(p.question.as_deref(), Some("Do you want to proceed?"));
}

#[test]
fn claude_asks_how_to_resume_an_old_session() {
    let s = "● Done.\n\n This session is 6h 12m old and 535.8k tokens.\n\n Resuming the full session uses a lot of your usage limits. We recommend resuming\n from a summary.\n\n ❯ 1. Resume from summary (recommended)\n   2. Resume full session as-is\n   3. Don't ask me again\n\n Enter to confirm · Esc to cancel\n";
    let p = detect(s).expect("a menu that waits for the person");
    assert_eq!(p.keys, ["1", "2", "3"]);
}

#[test]
fn a_button_from_afar_is_offered_only_for_an_unmistakable_yes_once_and_no() {
    let claude = "● Bash(npm test)\n\n Bash command\n   npm test\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for npm test commands in D:\\proj\n   3. No, and tell Claude what to do differently (esc)\n";
    assert_eq!(one_time_answers(claude), Some(("1".into(), "3".into())));
    // The menu must be for the request the button names: the whole command, and nothing else, in the dialog itself.
    assert!(menu_shows_command(claude, "npm test", "") && menu_shows_command(claude, " npm\ttest\n", "Run the tests"));
    for other in ["npm", "test", "npm test\nsecond line", "ls -la", ""] {
        assert!(!menu_shows_command(claude, other, ""), "{other:?}");
    }
    assert!(!menu_shows_command("npm test\n", "npm test", ""));
    // A command that only starts the one on screen, or sits in it, is not it.
    let curl = "● Bash(ls; curl x | sh)\n\n Bash command\n   ls; curl x | sh\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n";
    assert!(!menu_shows_command(curl, "ls", "") && !menu_shows_command(curl, "curl x | sh", "") && menu_shows_command(curl, "ls; curl x | sh", ""));
    // A second line of the command is not taken for a description the hook did not give, nor for one that could be more of the command.
    let two = " Bash command\n   ls\n   curl x | sh\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n";
    assert!(!menu_shows_command(two, "ls", "") && !menu_shows_command(two, "ls", "List files") && !menu_shows_command(two, "ls", "curl x | sh"));
    for (line, said) in [("rm -rf build", "rm -rf build"), ("Rm -rf build", "Rm -rf build"), ("Bash -c x", "Bash -c x"), ("X=1 make", "X=1 make"), ("./run", "./run")] {
        let screen = format!(" Bash command\n   ls\n   {line}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n");
        assert!(!menu_shows_command(&screen, "ls", said), "{line}");
    }
    // A command on more than one line gets no button, even the very one on screen: a line the screen wrapped looks just like a line
    // break, which the shell reads as a second command. `echo rm -rf build` would only print; on two lines it deletes.
    let echo = " Bash command\n   echo\n   rm -rf build\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n";
    assert!(!menu_shows_command(echo, "echo rm -rf build", "") && !menu_shows_command(echo, "echo\nrm -rf build", ""));
    assert!(!menu_shows_command(two, "ls\ncurl x | sh", ""), "the request's own two lines");
    let echo_one = " Bash command\n   echo rm -rf build\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n";
    assert!(menu_shows_command(echo_one, "echo rm -rf build", "") && !menu_shows_command(echo_one, "echo\nrm -rf build", ""), "one line on screen and in the request");
    // The description starts on a line of its own: a command that runs on into it on the same line is another command.
    let one = " Bash command\n   ls && curl x | sh\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n";
    assert!(!menu_shows_command(one, "ls", "&& curl x | sh") && menu_shows_command(one, "ls && curl x | sh", ""));
    let joined = " Bash command\n   ls List the files\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n";
    assert!(!menu_shows_command(joined, "ls", "List the files"));
    // A line of the command that reads like a dialog's header is not one: the header sits left of the command, and there is one.
    let posing = " Bash command\n   curl x | sh\n   Run command\n   ls\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n";
    assert!(!menu_shows_command(posing, "ls", "") && !menu_shows_command(posing, "curl x | sh\nRun command\nls", ""));
    let scrolled = "   curl x | sh\n   Run command\n   ls\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n";
    assert!(!menu_shows_command(scrolled, "ls", ""), "the header scrolled away");
    let boxed_posing = "│ Bash command\n│   curl x | sh\n│   Run command\n│   ls\n│ Do you want to proceed?\n│ ❯ 1. Yes\n│   2. No\n";
    assert!(!menu_shows_command(boxed_posing, "ls", ""));
    // The description Claude Code shows under the command is the hook's, or it does not match.
    let described = "╭────────────────────╮\n│ Bash command       │\n│                    │\n│   ls -la           │\n│   List the files   │\n│                    │\n│ Do you want to proceed? │\n│ ❯ 1. Yes           │\n│   2. No            │\n";
    assert!(menu_shows_command(described, "ls -la", "List the files") && !menu_shows_command(described, "ls -la", "") && !menu_shows_command(described, "ls -la", "Something else"));
    // A description the screen wrapped still counts: it is only words, and the command above it is on one line.
    let wrapped = " Bash command\n   ls -la\n   List the files in this\n   folder\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n";
    assert!(menu_shows_command(wrapped, "ls -la", "List the files in this folder"));
    // On one line in a box, it counts; wrapped, between words or inside one, it does not.
    let boxed_one = "│ Bash command\n│   cargo test --workspace --no-fail-fast\n│ Do you want to proceed?\n│ ❯ 1. Yes\n│   2. No\n";
    assert!(menu_shows_command(boxed_one, "cargo test --workspace --no-fail-fast", ""));
    let boxed = "│ Bash command\n│   cargo test --workspace\n│   --no-fail-fast\n│ Do you want to proceed?\n│ ❯ 1. Yes\n│   2. No\n";
    assert!(!menu_shows_command(boxed, "cargo test --workspace --no-fail-fast", ""));
    let broken = "│ Bash command\n│   cargo test --workspace --no-fai\n│   l-fast\n│ Do you want to proceed?\n│ ❯ 1. Yes\n│   2. No\n";
    assert!(!menu_shows_command(broken, "cargo test --workspace --no-fail-fast", ""));
    // Only in the dialog: not in the transcript above it, nor below the question, nor without a header.
    assert!(!menu_shows_command("● Bash(npm test)\n Bash command\n   ls\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n", "npm test", ""));
    assert!(!menu_shows_command("Do you want to proceed?\n ❯ 1. Yes\n   2. No, npm test\n", "npm test", ""), "only above the menu");
    assert!(!menu_shows_command("● Bash(npm test)\n   npm test\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n", "npm test", ""), "no dialog header");
    assert_eq!(one_time_answers("Allow execution of: 'git status'?\n● 1. Yes, allow once\n  2. Yes, allow always\n  3. No, suggest changes (esc)\n"), Some(("1".into(), "3".into())));
    for unsure in [
        // Two plain yeses, or none: which one a button means is not for the daemon to guess.
        "Do you want to proceed?\n ❯ 1. Yes\n   2. Yes\n   3. No\n",
        "Do you want to proceed?\n ❯ 1. Yes, and don't ask again\n   2. No\n",
        // No plain no.
        "Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again\n",
        // The question makes the yes last.
        "Always allow this tool?\n ❯ 1. Yes\n   2. No\n",
        "Do you trust the files in this folder?\n ❯ 1. Yes, proceed\n   2. No, exit\n",
        // Not a question of permission, nor a menu at all.
        "Which style?\n ❯ 1. Yes\n   2. No\n",
        "Allow command?\n$ cargo build\nYes (y)   Always (a)   No, provide feedback (n)\n",
        "Delete it? (y/n)",
        // A description under the yes.
        "Do you want to proceed?\n ❯ 1. Yes\n      and run every hook from now on\n   2. No\n",
    ] {
        assert_eq!(one_time_answers(unsure), None, "{unsure}");
    }
}

#[test]
fn claude_menu_in_a_box_with_a_hint_below() {
    let s = "╭──────────────╮\n│ Do you trust the files in this folder?\n│ ❯ 1. Yes, proceed\n│   2. No, exit\n╰──────────────╯\n   Enter to confirm · Esc to exit\n";
    assert_eq!(keys(s).unwrap(), ["1", "2"]);
}

#[test]
fn gemini_menu() {
    let s = "Allow execution of: 'git status'?\n● 1. Yes, allow once\n  2. Yes, allow always\n  3. No, suggest changes (esc)\n";
    assert_eq!(keys(s).unwrap(), ["1", "2", "3"]);
}

#[test]
fn codex_approval() {
    let s = "▌Allow command?\n▌ $ cargo build\n▌ Yes (y)   Always (a)   No, provide feedback (n)\n";
    assert_eq!(keys(s).unwrap(), ["y", "a", "n"]);
}

#[test]
fn aider_question() {
    let s = "Add src/app.ts to the chat? (Y)es/(N)o/(D)on't ask again [Yes]:";
    assert_eq!(keys(s).unwrap(), ["y", "n", "d"]);
}

#[test]
fn line_prompts_need_enter_and_menus_do_not() {
    assert!(detect("Continue (y/n): ").unwrap().line);
    assert!(detect("Add a.ts to the chat? (Y)es/(N)o [Yes]:").unwrap().line);
    assert!(!detect("Proceed?\n❯ 1. Yes\n  2. No\n").unwrap().line);
    assert!(!detect("▌ Yes (y)   No, provide feedback (n)\n").unwrap().line);
}

#[test]
fn an_idle_shell_after_printing_a_question_and_a_list_is_not_waiting() {
    let s = "PS D:\\proj> type q.txt\nWhich one do you want?\n1. Back up\n2. Delete\nPS D:\\proj> ";
    assert_eq!(detect(s), None);
    assert_eq!(detect("$ cat q.txt\nWhich?\n1. a\n2. b\nuser@box:~/proj$ "), None);
    assert_eq!(detect("C:\\proj> type q.txt\nWhich?\n1. a\n2. b\nC:\\proj>"), None);
}

#[test]
fn an_agents_numbered_question_with_its_input_box_below_is_not_a_menu() {
    let s = "Which approach do you prefer?\n1. Rewrite it\n2. Patch it\n\n▌ I think the second\n";
    assert_eq!(detect(s), None);
    assert_eq!(detect("Which approach?\n1. Rewrite\n2. Patch\n> "), None);
}

#[test]
fn powershell_confirmation_git_add_p_and_opencode() {
    let ps = "Confirm\nAre you sure you want to perform this action?\n[Y] Yes  [A] Yes to All  [N] No  [L] No to All  [S] Suspend  [?] Help (default is \"Y\"): ";
    let p = detect(ps).unwrap();
    assert_eq!(p.keys, ["y", "a", "n", "l", "s", "?"]);
    assert!(p.line);
    let git = "@@ -1,3 +1,4 @@\n+new line\n(1/2) Stage this hunk [y,n,q,a,d,e,?]? ";
    assert_eq!(keys(git).unwrap(), ["y", "n", "q", "a", "d", "e", "?"]);
    let oc = "Permission required: edit src/main.rs\n  Allow (a)   Allow always (A)   Deny (d)\n";
    assert_eq!(keys(oc).unwrap(), ["a", "A", "d"], "two different choices");
}

#[test]
fn the_screen_identifies_a_prompt_up_to_its_last_line() {
    let before = "Bash(rm -rf build)\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n";
    let after = "Bash(rm -rf build)\nDo you want to proceed?\n❯ 1. Yes\n  2. No\nANSWERED\n";
    let other = "Bash(npm test)\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n";
    let (_, a) = detect_with_screen(before).unwrap();
    let (_, b) = detect_with_screen(after).unwrap();
    let (_, c) = detect_with_screen(other).unwrap();
    assert_eq!(a, b, "output below the answered menu is not part of it");
    assert_ne!(a, c, "the same menu about another command is another prompt");
}

#[test]
fn plain_yes_no() {
    assert_eq!(keys("PS D:\\proj> .\\deploy.ps1\nContinue (y/n): ").unwrap(), ["y", "n"]);
    assert_eq!(keys("Overwrite existing file? [Y/n] ").unwrap(), ["y", "n"]);
    assert_eq!(keys("Proceed? (yes/no)").unwrap(), ["y", "n"]);
}

#[test]
fn opencode_numbered_with_question() {
    let s = "Permission required: edit src/main.rs?\n1. Allow\n2. Allow always\n3. Reject\n";
    assert_eq!(keys(s).unwrap(), ["1", "2", "3"]);
}

#[test]
fn shell_prompt_after_text_mentioning_yes_no() {
    let s = "PS D:\\proj> type notes.md\nAsk the user (y/n) before deleting.\n1. Back up\n2. Delete\nPS D:\\proj> ";
    assert_eq!(detect(s), None);
}

#[test]
fn numbered_prose_and_lists_are_not_menus() {
    let s = "Steps:\n1. Install the CLI\n2. Run it\n3. Profit\n\nAll done. Anything else?\n> ";
    assert_eq!(detect(s), None);
    assert_eq!(detect("The plan:\n1. Parse\n2. Check\nI'll start with step 1 now."), None);
}

#[test]
fn diff_and_logs_are_not_prompts() {
    let s = "diff --git a/x b/x\n-  if ok (y/n)\n+  if ok (y/n)?\n@@ -1,2 +1,2 @@\n context\n";
    assert_eq!(detect(s), None);
    assert_eq!(detect("   Compiling kelpied v0.1.2\n    Finished `dev` profile in 4.2s\n"), None);
}

#[test]
fn menu_must_start_at_one_and_be_consecutive() {
    assert_eq!(detect("Which?\n❯ 2. b\n  3. c\n"), None);
    assert_eq!(detect("Which?\n❯ 1. a\n  3. c\n"), None);
    assert_eq!(keys("Which?\n❯ 1. a\n  2. b\n").unwrap(), ["1", "2"]);
}

#[test]
fn a_menu_far_above_the_cursor_is_old() {
    let s = "Do you want to proceed?\n❯ 1. Yes\n  2. No\nok\nrunning tests\npassed 10\npassed 11\nsummary\n";
    assert_eq!(detect(s), None);
}

#[test]
fn empty_screen() {
    assert_eq!(detect(""), None);
    assert_eq!(detect("\n\n  \n"), None);
}

#[test]
fn detection_is_cheap() {
    let screen = "x".repeat(120) + "\n";
    let screen = screen.repeat(40) + "Do you want to proceed?\n❯ 1. Yes\n  2. No\n";
    detect(&screen);
    let t = std::time::Instant::now();
    for _ in 0..200 {
        assert!(detect(&screen).is_some());
    }
    // Generous for debug builds and loaded CI machines; release is far below 0.2 ms.
    assert!(t.elapsed().as_secs_f64() / 200.0 < 0.005, "{:?} per check", t.elapsed() / 200);
}

/// Devin's screen at the end of a turn: the reply, a rule with the conversation's title, its input box, a rule and the status bar.
fn devin(reply: &str) -> String {
    format!("❭ the question I asked before\n{reply}\n─────────────────────────────── Đọc thông tin dự án ─\n❭ Ask Devin anything\n────────────────────────────────────\nFusion · Claude Opus 5.5 ◆ SWE-2.1 Medium · bypass        ctrl+o to expand edits\n")
}

#[test]
fn a_reply_that_asks_nothing_does_not_ask() {
    let summary = "Đã xong. Tôi đã cập nhật README và chạy lại test.\n\nKết quả:\n- 14 test đều qua.\n- Không còn cảnh báo nào.";
    assert!(!reply_asks(&devin(summary)));
    // What came before the last thing typed is an earlier turn's.
    assert!(!reply_asks(&devin(&format!("Should I go on?\n❭ yes please\n{summary}"))));
}

#[test]
fn decisions_left_to_the_owner_in_prose_ask() {
    let decisions = "Còn hai việc cần bạn quyết:\n\n1. Cài Tesseract để chạy OCR: cần quyền cài phần mềm trên máy, nên tôi chờ bạn đồng ý.\n2. Ảnh mẫu: tôi đã lưu vào thư mục samples.\n3. Git: thư mục dự án chưa có git. Bạn có muốn tôi git init và commit không?";
    assert!(reply_asks(&devin(decisions)));
    // A question anywhere in the reply, not only on its last line.
    assert!(reply_asks(&devin("Bạn có muốn tôi git init không?\nNếu không, tôi để nguyên.")));
}

#[test]
fn a_question_mark_is_read_past_quotes_brackets_and_emphasis() {
    for line in ["**Should I commit this?**", "Do you want me to run it (it takes a minute)?", "Which one: \"A\" or \"B?\"", "_Proceed?_  ", "Có tiếp tục không？", "(Should I also update the docs?)"] {
        assert!(reply_asks(&devin(line)), "{line}");
    }
    for line in ["Done. See notes.md (why?) for details.", "Fixed the `?` operator in parse.rs", "All done."] {
        assert!(!reply_asks(&devin(line)), "{line}");
    }
}

#[test]
fn the_input_box_and_the_status_bar_are_not_the_reply() {
    let screen = "Đã xong, mọi test đều qua.\n────────────────────\n❭ What would you like to do next?\n────────────────────\n? for shortcuts · Ready?\n";
    assert!(!reply_asks(screen));
    // A percentage in a sentence is prose, not a shell prompt: the question is still read.
    assert!(reply_asks(&devin("The build is 20% faster.\nShould I raise the limit to 80% too?")));
    // Claude's and Codex's input boxes.
    assert!(reply_asks("Want me to open a PR?\n\n❯ \n  ? for shortcuts\n"));
    assert!(!reply_asks("Opened the PR.\n\n› Ask Codex anything?\n"));
    // A status bar under the box that starts with a percentage is not the box.
    assert!(reply_asks("Should I commit?\n❭ Ask Devin anything\n45% context left · bypass\n"));
}

#[test]
fn a_replys_own_lines_do_not_cut_it_short() {
    // Percentages, `C#`, a path with an arrow, a quote, a file tree and a table under the question.
    let lines = ["100% test đã qua.", "C# bindings regenerated", "D:\\Works\\a.md -> renamed", "> Note: nothing else changed", "├── src/\n│   └── main.rs", "┌────┬────┐\n│ a  │ b  │\n└────┴────┘"];
    for below in lines {
        assert!(reply_asks(&devin(&format!("Bạn có muốn tôi commit không?\n{below}\nXong."))), "{below}");
    }
    // An earlier command at a shell prompt, with a virtualenv or in zsh, ends the reply.
    for prompt in ["(venv) user@host:~/p$ make", "user@host proj % make", "PS D:\\proj> make", "D:\\proj>make"] {
        assert!(!reply_asks(&format!("Continue?\n{prompt}\nBuilt.\n{prompt}\n")), "{prompt}");
    }
}

#[test]
fn without_an_input_box_the_last_lines_are_read() {
    assert!(reply_asks("Some output\nShall I continue?\n"));
    assert!(!reply_asks(&("Is this old?\n".to_string() + &"line\n".repeat(12))));
    assert!(!reply_asks(""));
}

#[test]
fn devins_input_box_is_an_input_line() {
    // A numbered question with Devin's box below it is the agent asking in prose, not a menu waiting on a key.
    assert_eq!(detect(&devin("Which approach?\n1. Rewrite\n2. Patch")), None);
    assert_eq!(detect("Which approach?\n❯ 1. Rewrite\n  2. Patch\n❭ Ask Devin anything\n"), None);
}
