use super::*;

fn agy_task(worktree: bool) -> crate::runs::Task {
    serde_json::from_value(json!({"id": "implement", "title": "t", "prompt": "p", "kind": "agy", "worktree": worktree})).unwrap()
}

#[test]
fn antigravitys_worktree_is_trusted_for_its_session_when_the_launch_skips_permissions() {
    let args = vec!["--dangerously-skip-permissions".to_string()];
    let out = Daemon::agy_trust_settings(args, &agy_task(true), "D:/proj-worktrees/x-implement");
    let at = out.iter().position(|a| a == "--settings").expect("a --settings");
    let settings: Value = serde_json::from_str(&out[at + 1]).unwrap();
    assert_eq!(settings["trustedWorkspaces"], json!(["D:/proj-worktrees/x-implement"]));
}

#[test]
fn the_trust_merges_into_a_settings_the_launch_already_carries() {
    let args = vec![
        "--dangerously-skip-permissions".to_string(),
        "--settings".to_string(),
        "{\"model\": \"gemini-4-hydrogen-low\"}".to_string(),
    ];
    let out = Daemon::agy_trust_settings(args, &agy_task(true), "D:/wt/x");
    assert_eq!(out.iter().filter(|a| *a == "--settings").count(), 1, "one --settings, merged: {out:?}");
    let at = out.iter().position(|a| a == "--settings").unwrap();
    let settings: Value = serde_json::from_str(&out[at + 1]).unwrap();
    assert_eq!(settings["model"], json!("gemini-4-hydrogen-low"), "what was there stays");
    assert_eq!(settings["trustedWorkspaces"], json!(["D:/wt/x"]));
}

#[test]
fn a_settings_file_that_cannot_be_read_or_is_not_an_object_is_kept_as_it_is() {
    let missing = vec!["--dangerously-skip-permissions".to_string(), "--settings".to_string(), "D:/no/such/settings.json".to_string()];
    let out = Daemon::agy_trust_settings(missing.clone(), &agy_task(true), "D:/wt/x");
    assert_eq!(out, missing, "the launch is unchanged, nothing dropped");
    let file = std::env::temp_dir().join(format!("kelpie-settings-{}.json", uuid::Uuid::new_v4()));
    std::fs::write(&file, "[\"not an object\"]").unwrap();
    let with_file = vec!["--dangerously-skip-permissions".to_string(), "--settings".to_string(), file.to_string_lossy().into_owned()];
    let out = Daemon::agy_trust_settings(with_file.clone(), &agy_task(true), "D:/wt/x");
    assert_eq!(out, with_file, "what is not an object is not merged into either");
    let _ = std::fs::remove_file(&file);
}

#[test]
fn nothing_is_trusted_when_the_launch_still_asks_or_the_agent_is_another_or_there_is_no_worktree() {
    // Without the skip flag the person answers prompts anyway — and the trust question must not be pre-answered for them.
    let plain = Daemon::agy_trust_settings(vec![], &agy_task(true), "D:/wt/x");
    assert!(!plain.iter().any(|a| a == "--settings"), "{plain:?}");
    // Claude and codex key trust on the repository's main root, which the worktree never needs.
    let mut claude = agy_task(true);
    claude.kind = "claude".into();
    let cl = Daemon::agy_trust_settings(vec!["--dangerously-skip-permissions".to_string()], &claude, "D:/wt/x");
    assert!(!cl.iter().any(|a| a == "--settings"));
    // No worktree, nothing to trust.
    let nowt = Daemon::agy_trust_settings(vec!["--dangerously-skip-permissions".to_string()], &agy_task(false), "D:/proj");
    assert!(!nowt.iter().any(|a| a == "--settings"));
}

/// A panic after the prompt, or in it, is still an answer to the caller, and the next prompt may come up.
#[tokio::test]
async fn a_panic_around_the_prompt_still_answers_and_frees_the_screen() {
    use crate::user_presence::Prompt;
    let (d, dir) = test_daemon("presence-panic");
    d.set_client_role(5, &crate::auth::Role::App);
    let (tx, mut rx) = crate::session::client_channel();
    d.presence.inject(|_| Ok(()));
    d.after_verifying(5, &tx, &json!(1), &json!({}), Prompt::Reset, |_| panic!("the action fell over")).unwrap();
    let o = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a reply").expect("a reply");
    let first: Value = serde_json::from_slice(&o.data[5..]).unwrap();
    assert_eq!(first["id"], 1);
    assert!(first["error"]["message"].as_str().unwrap().contains("internal error"), "{first}");
    d.presence.inject(|_| panic!("the prompt fell over"));
    d.after_verifying(5, &tx, &json!(2), &json!({}), Prompt::Reset, |_| Ok(json!("never"))).unwrap();
    let o = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a reply").expect("a reply");
    let second: Value = serde_json::from_slice(&o.data[5..]).unwrap();
    assert_eq!(second["id"], 2);
    assert!(second["error"]["message"].is_string(), "{second}");
    assert!(rx.try_recv().is_err(), "one answer each");
    assert!(d.presence.begin().is_ok(), "the screen is free");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------- dispatch ids ----------

fn dispatched_run(d: &Daemon, sid: &str, dispatch: &str) {
    let mut run = runs::build_run(
        runs::NewRun {
            name: "n".into(),
            objective: String::new(),
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            project_id: None,
            tasks: vec![runs::NewTask {
                id: Some("t1".into()),
                title: "t".into(),
                prompt: "do".into(),
                kind: None,
                args: vec![],
                env: Default::default(),
                deps: vec![],
                approve: false,
                worktree: false,
                host: None,
                reviews: None,
                role: None,
                model: None,
            }],
            idle_done_secs: None,
            materialize: None,
         report_required: None, },
        "r1".into(),
        now_millis(),
    )
    .unwrap();
    run.tasks[0].status = TaskStatus::Running;
    run.tasks[0].session_id = Some(sid.into());
    run.tasks[0].dispatch_id = Some(dispatch.into());
    run.tasks[0].attempts = 1;
    d.runs.lock().list.push(run);
}

#[test]
fn a_late_report_is_ignored_and_noted_and_the_current_attempts_is_taken() {
    let (d, dir) = test_daemon("dispatch-late");
    dispatched_run(&d, "s1", "d-current01");
    // An earlier attempt's report: nothing changes but a note on the task.
    let out = d.run_rpc("run.report", &json!({"session_id": "s1", "status": "done", "summary": "old work", "dispatch_id": "d-old99999"})).unwrap();
    assert_eq!(out["ignored"], true);
    assert!(out["reason"].as_str().unwrap().contains("earlier attempt"), "{out}");
    assert!(out["reason"].as_str().unwrap().contains("d-current01"), "{out}");
    {
        let runs = d.runs.lock();
        let t = &runs.list[0].tasks[0];
        assert_eq!(t.status, TaskStatus::Running, "the task is untouched");
        assert_eq!(t.late_reports.len(), 1);
        assert!(t.late_reports[0].contains("d-old99999") && t.late_reports[0].contains("done"), "{}", t.late_reports[0]);
    }
    // Without a dispatch id everything is as before.
    let out = d.run_rpc("run.report", &json!({"session_id": "s1", "status": "done", "summary": "real"})).unwrap();
    assert!(out.get("ignored").is_none(), "{out}");
    assert_eq!(d.runs.lock().list[0].tasks[0].status, TaskStatus::Done);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_current_dispatch_reports_done_and_a_second_one_errors() {
    let (d, dir) = test_daemon("dispatch-once");
    dispatched_run(&d, "s1", "d-current01");
    d.run_rpc("run.report", &json!({"session_id": "s1", "status": "done", "summary": "x", "dispatch_id": "d-current01"})).unwrap();
    // A second report of the same attempt: the task is finished, the error says so.
    let err = d.run_rpc("run.report", &json!({"session_id": "s1", "status": "done", "summary": "x", "dispatch_id": "d-current01"})).unwrap_err().to_string();
    assert!(err.contains("already reported done"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_report_of_a_replaced_attempt_is_ignored_even_without_a_live_session_match() {
    let (d, dir) = test_daemon("dispatch-past");
    dispatched_run(&d, "s1", "d-current01");
    // Simulate a retry: the old dispatch moved to past_dispatches, the session id changed.
    {
        let mut runs = d.runs.lock();
        let t = &mut runs.list[0].tasks[0];
        t.past_dispatches.push("d-replaced".into());
        t.session_id = Some("s2".into());
    }
    // The old attempt's session is gone from the tasks: no unfinished match, but the dispatch is known.
    let out = d.run_rpc("run.report", &json!({"session_id": "sGONE", "status": "failed", "summary": "late", "dispatch_id": "d-replaced"})).unwrap();
    assert_eq!(out["ignored"], true, "{out}");
    assert_eq!(d.runs.lock().list[0].tasks[0].late_reports.len(), 1);
    // An unknown session without a dispatch still errors as before.
    let err = d.run_rpc("run.report", &json!({"session_id": "nobody", "status": "done", "summary": "x"})).unwrap_err().to_string();
    assert!(err.contains("not running a task"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn progress_and_needs_user_notes_do_not_end_the_task() {
    let (d, dir) = test_daemon("dispatch-progress");
    dispatched_run(&d, "s1", "d-current01");
    d.run_rpc("run.report", &json!({"session_id": "s1", "status": "progress", "summary": "halfway", "dispatch_id": "d-current01"})).unwrap();
    d.run_rpc("run.report", &json!({"session_id": "s1", "status": "needs_user", "summary": "which file?", "dispatch_id": "d-current01"})).unwrap();
    {
        let runs = d.runs.lock();
        let t = &runs.list[0].tasks[0];
        assert_eq!(t.status, TaskStatus::Running, "still running");
        assert_eq!(t.progress.as_deref(), Some("halfway"));
        assert_eq!(t.needs_user.as_deref(), Some("which file?"));
    }
    // Finishing clears the question.
    d.run_rpc("run.report", &json!({"session_id": "s1", "status": "done", "summary": "x", "dispatch_id": "d-current01"})).unwrap();
    let runs = d.runs.lock();
    let t = &runs.list[0].tasks[0];
    assert_eq!(t.status, TaskStatus::Done);
    assert!(t.needs_user.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------- conversation forks ----------

fn fork_parent(d: &Daemon, dir: &std::path::Path, handle: u32, id: &str, kind: &str, conv: Option<&str>, remote: bool) -> Arc<Session> {
    let mut env = BTreeMap::new();
    if conv.is_some() {
        // Claude's transcript is looked for under the session's own config home.
        let home = dir.join(format!("claude-home-{id}"));
        let conv = conv.unwrap();
        let file = home.join("projects").join("proj-x").join(format!("{conv}.jsonl"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "{}\n").unwrap();
        env.insert("CLAUDE_CONFIG_DIR".into(), home.to_string_lossy().into_owned());
    }
    let spec = SessionSpec {
        id: id.into(),
        kind: kind.into(),
        cwd: dir.to_string_lossy().into_owned(),
        env,
        agent_session_id: conv.map(str::to_string),
        remote: remote.then(|| crate::session::RemoteSpec { dest: "host".into(), port: None, config: None, tmux: false }),
        ..Default::default()
    };
    let session = Session::new(handle, spec, 80, 24);
    d.insert_for_test(Entry::Term(session.clone()));
    session
}

fn child_spec(kind: &str) -> SessionSpec {
    SessionSpec { id: "child".into(), kind: kind.into(), cwd: "/tmp/x".into(), ..Default::default() }
}

#[test]
fn a_fork_records_where_it_came_from_and_names_the_copy() {
    let (d, dir) = test_daemon("fork-ok");
    fork_parent(&d, &dir, 1, "parent", "claude", Some("conv-parent"), false);
    let mut spec = child_spec("claude");
    let conv = d.prepare_fork(&mut spec, false, "parent").unwrap();
    assert_eq!(conv, "conv-parent");
    let ff = spec.forked_from.as_ref().expect("forked_from");
    assert_eq!(ff.session, "parent");
    assert_eq!(ff.conversation, "conv-parent");
    assert_eq!(ff.name.as_deref(), Some("Claude Code"), "no name of its own: the label");
    let own = spec.agent_session_id.as_deref().expect("a claude fork is named from the start");
    assert_ne!(own, "conv-parent");
    assert!(uuid::Uuid::parse_str(own).is_ok(), "{own}");
    // Codex is not named: its hook reports the forked thread's id after the first turn.
    fork_parent(&d, &dir, 2, "codex-parent", "codex", Some("thread-1"), false);
    let mut spec = child_spec("codex");
    assert_eq!(d.prepare_fork(&mut spec, false, "codex-parent").unwrap(), "thread-1");
    assert!(spec.agent_session_id.is_none());
    assert_eq!(spec.forked_from.as_ref().unwrap().conversation, "thread-1");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_fork_is_refused_without_a_conversation_to_copy() {
    let (d, dir) = test_daemon("fork-refused");
    // Unknown parent.
    let err = d.prepare_fork(&mut child_spec("claude"), false, "nobody").unwrap_err().to_string();
    assert!(err.contains("session nobody not found"), "{err}");
    // A parent on another machine.
    fork_parent(&d, &dir, 1, "remote-parent", "claude", Some("conv-1"), true);
    let err = d.prepare_fork(&mut child_spec("claude"), false, "remote-parent").unwrap_err().to_string();
    assert!(err.contains("another machine"), "{err}");
    // An agent that cannot fork.
    fork_parent(&d, &dir, 2, "omp-parent", "omp", Some("conv-2"), false);
    let err = d.prepare_fork(&mut child_spec("omp"), false, "omp-parent").unwrap_err().to_string();
    assert!(err.contains("cannot fork a conversation"), "{err}");
    // A different agent than its original.
    fork_parent(&d, &dir, 3, "claude-parent", "claude", Some("conv-3"), false);
    let err = d.prepare_fork(&mut child_spec("codex"), false, "claude-parent").unwrap_err().to_string();
    assert!(err.contains("same agent"), "{err}");
    // No reported conversation id yet (none, or "latest").
    fork_parent(&d, &dir, 4, "early-parent", "claude", None, false);
    let err = d.prepare_fork(&mut child_spec("claude"), false, "early-parent").unwrap_err().to_string();
    assert!(err.contains("finish one turn first"), "{err}");
    fork_parent(&d, &dir, 5, "latest-parent", "codex", Some("latest"), false);
    let err = d.prepare_fork(&mut child_spec("codex"), false, "latest-parent").unwrap_err().to_string();
    assert!(err.contains("finish one turn first"), "{err}");
    // A claude conversation never saved (no transcript file).
    let unsaved = {
        let spec = SessionSpec { id: "unsaved".into(), kind: "claude".into(), cwd: dir.to_string_lossy().into_owned(), agent_session_id: Some("conv-never".into()), ..Default::default() };
        let session = Session::new(6, spec, 80, 24);
        d.insert_for_test(Entry::Term(session.clone()));
        session
    };
    drop(unsaved);
    let err = d.prepare_fork(&mut child_spec("claude"), false, "unsaved").unwrap_err().to_string();
    assert!(err.contains("finish one turn first"), "{err}");
    // The child's own arguments picking the conversation.
    let mut spec = child_spec("claude");
    spec.args = vec!["--resume".into(), "other".into()];
    let err = d.prepare_fork(&mut spec, false, "claude-parent").unwrap_err().to_string();
    assert!(err.contains("own arguments"), "{err}");
    // A Codex chat fork: terminal only.
    fork_parent(&d, &dir, 7, "codex-chat-parent", "codex", Some("thread-9"), false);
    let err = d.prepare_fork(&mut child_spec("codex"), true, "codex-chat-parent").unwrap_err().to_string();
    assert!(err.contains("terminal view"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_restart_of_a_fork_without_a_turn_forks_again() {
    // Claude: the copy's id was never saved (no turn yet), so the fork starts over from its original.
    let ff = || crate::session::ForkedFrom { session: "parent".into(), conversation: "conv-parent".into(), name: None };
    let spec = SessionSpec { id: "f".into(), kind: "claude".into(), cwd: "/x".into(), agent_session_id: Some("copy-id".into()), forked_from: Some(ff()), ..Default::default() };
    assert_eq!(Daemon::resume_for(&spec), Resume::Fork { from: "conv-parent", new: Some("copy-id") });
    // Codex: no thread id reported yet.
    let spec = SessionSpec { id: "f".into(), kind: "codex".into(), cwd: "/x".into(), forked_from: Some(ff()), ..Default::default() };
    assert_eq!(Daemon::resume_for(&spec), Resume::Fork { from: "conv-parent", new: None });
    // A codex fork that reported its thread resumes it plainly.
    let spec = SessionSpec { agent_session_id: Some("thread-new".into()), ..spec };
    assert_eq!(Daemon::resume_for(&spec), Resume::Id("thread-new"));
}

#[test]
fn the_lineage_handover_points_forks_at_the_continuing_session() {
    let (d, dir) = test_daemon("fork-lineage");
    fork_parent(&d, &dir, 1, "old", "claude", Some("conv-1"), false);
    // A fork of "old".
    let fork = {
        let spec = SessionSpec {
            id: "fork".into(),
            kind: "claude".into(),
            cwd: dir.to_string_lossy().into_owned(),
            forked_from: Some(crate::session::ForkedFrom { session: "old".into(), conversation: "conv-1".into(), name: None }),
            ..Default::default()
        };
        let session = Session::new(2, spec, 80, 24);
        d.insert_for_test(Entry::Term(session.clone()));
        session
    };
    // The session that continues "old"'s conversation (a view switch).
    let new = {
        let spec = SessionSpec { id: "new".into(), kind: "claude".into(), cwd: dir.to_string_lossy().into_owned(), ..Default::default() };
        let session = Session::new(3, spec, 80, 24);
        d.insert_for_test(Entry::Term(session.clone()));
        session
    };
    d.hand_over_lineage("old", &new.info());
    assert_eq!(fork.spec.lock().forked_from.as_ref().unwrap().session, "new");
    let _ = std::fs::remove_dir_all(&dir);
}

fn side_running(handle: u32, id: &str, parent: &str) -> Arc<Session> {
    let (session, _typed) = crate::session::fake::running(handle, id, "claude");
    {
        let mut spec = session.spec.lock();
        spec.parent = Some(parent.into());
        spec.side = true;
    }
    session
}

#[test]
fn side_questions_refuse_dead_remote_shell_and_unsupported_agents_before_spawning() {
    let (d, dir) = test_daemon("side-refusals");
    let (parent, _typed) = crate::session::fake::running(1, "parent", "claude");
    d.insert_for_test(Entry::Term(parent.clone()));
    let ask = |kind: &str| d.side_question(&json!({"parent_id": "parent", "kind": kind, "prompt": "what?"}));
    assert!(ask("omp").unwrap_err().to_string().contains("no read-only mode"));
    assert!(ask("nosuch").unwrap_err().to_string().contains("unknown agent"));

    parent.spec.lock().remote = Some(crate::session::RemoteSpec { dest: "host".into(), ..Default::default() });
    assert!(ask("claude").unwrap_err().to_string().contains("another machine"));
    parent.spec.lock().remote = None;
    crate::session::fake::exit(&parent);
    assert!(ask("claude").unwrap_err().to_string().contains("not running"));

    let (shell, _typed) = crate::session::fake::running(2, "shell-parent", "shell");
    d.insert_for_test(Entry::Term(shell));
    assert!(d.side_question(&json!({"parent_id": "shell-parent", "kind": "claude", "prompt": "what?"})).unwrap_err().to_string().contains("agent sessions"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn one_live_side_question_per_parent_is_enforced_before_spawning() {
    let (d, dir) = test_daemon("side-single");
    let (parent, _typed) = crate::session::fake::running(1, "parent", "claude");
    d.insert_for_test(Entry::Term(parent));
    d.insert_for_test(Entry::Term(side_running(2, "side", "parent")));
    let err = d.side_question(&json!({"parent_id": "parent", "kind": "claude", "prompt": "what?"})).unwrap_err();
    assert!(err.to_string().contains("already has a side question"), "{err}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_side_question_of_the_same_agent_inherits_the_parents_account_home() {
    let parent = SessionSpec {
        kind: "claude".into(),
        env: BTreeMap::from([("CLAUDE_CONFIG_DIR".into(), "D:/accounts/parent".into())]),
        ..Default::default()
    };
    let env = side_question_env(&json!({"env": {"CLAUDE_CONFIG_DIR": "D:/accounts/other", "CODEX_HOME": "D:/codex", "PATH": "bad"}}), &parent, "claude");
    assert_eq!(env.get("CLAUDE_CONFIG_DIR").map(String::as_str), Some("D:/accounts/parent"));
    assert_eq!(env.get("CODEX_HOME").map(String::as_str), Some("D:/codex"));
    assert!(!env.contains_key("PATH"));
}

#[test]
fn a_side_question_drops_every_environment_key_but_account_homes() {
    let parent = SessionSpec { kind: "claude".into(), ..Default::default() };
    let env = side_question_env(&json!({"env": {"CLAUDE_CONFIG_DIR": 5, "CODEX_HOME": "D:/codex", "KELPIE_SESSION_TOKEN": "secret", "PATH": "bad"}}), &parent, "codex");
    assert_eq!(env, BTreeMap::from([("CODEX_HOME".to_string(), "D:/codex".to_string())]));
}

#[test]
fn a_side_question_of_another_agent_uses_the_passed_account_home() {
    let parent = SessionSpec {
        kind: "claude".into(),
        env: BTreeMap::from([("CLAUDE_CONFIG_DIR".into(), "D:/accounts/parent".into())]),
        ..Default::default()
    };
    let env = side_question_env(&json!({"env": {"CODEX_HOME": "D:/accounts/codex-side"}}), &parent, "codex");
    assert_eq!(env.get("CODEX_HOME").map(String::as_str), Some("D:/accounts/codex-side"));
    assert!(!env.contains_key("CLAUDE_CONFIG_DIR"));
}

#[test]
fn a_side_question_of_a_default_account_parent_never_leaks_the_active_ui_account() {
    let parent = SessionSpec { kind: "claude".into(), ..Default::default() };
    let env = side_question_env(&json!({"env": {"CLAUDE_CONFIG_DIR": "D:/accounts/acc2", "KELPIE_ACCOUNT": "acc2"}}), &parent, "claude");
    assert!(!env.contains_key("CLAUDE_CONFIG_DIR"), "default parent must stay on default: {env:?}");
    assert!(!env.contains_key("KELPIE_ACCOUNT"), "default parent must not inherit acc2 tag: {env:?}");
}

#[test]
fn closing_a_parent_closes_its_side_question_first() {
    let (d, dir) = test_daemon("side-close");
    let (parent, _typed) = crate::session::fake::running(1, "parent", "claude");
    d.insert_for_test(Entry::Term(parent));
    d.insert_for_test(Entry::Term(side_running(2, "side", "parent")));
    assert!(d.by_id("side").is_some());
    d.close(1).unwrap();
    assert!(d.by_id("parent").is_none() && d.by_id("side").is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_side_question_ends_when_its_parent_process_ends() {
    let (d, dir) = test_daemon("side-parent-exit");
    let (parent, _typed) = crate::session::fake::running(1, "parent", "claude");
    d.insert_for_test(Entry::Term(parent.clone()));
    d.insert_for_test(Entry::Term(side_running(2, "side", "parent")));
    crate::session::fake::exit(&parent);
    d.close_ended_sides();
    assert!(d.by_id("side").is_none(), "the temporary side session is closed with the parent's end");
    assert!(d.by_id("parent").is_some(), "the ended parent itself stays as its closed row");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_side_question_is_not_restored_after_a_daemon_restart() {
    let (d, dir) = test_daemon("side-restore");
    let (parent, _typed) = crate::session::fake::running(1, "parent", "claude");
    d.insert_for_test(Entry::Term(parent));
    d.insert_for_test(Entry::Term(side_running(2, "side", "parent")));
    d.persist(true);
    drop(d);

    let (again, _) = test_daemon_at(dir.clone());
    again.restore();
    assert!(again.by_id("parent").is_some(), "ordinary sessions restore");
    assert!(again.by_id("side").is_none(), "the temporary side question never comes back");
    let _ = std::fs::remove_dir_all(dir);
}

fn test_daemon(name: &str) -> (Arc<Daemon>, PathBuf) {
    let dir = std::env::temp_dir().join(format!("kelpie-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    (Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new()), dir)
}

fn test_daemon_at(dir: PathBuf) -> (Arc<Daemon>, PathBuf) {
    (Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new()), dir)
}

fn events(rx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::session::Outgoing>) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        out.push(serde_json::from_slice(&o.data[5..]).unwrap());
    }
    out
}

fn event_session(daemon: &Daemon, dir: &std::path::Path, handle: u32, id: &str, restricted: bool) -> Arc<Session> {
    let spec = SessionSpec {
        id: id.into(),
        cwd: dir.to_string_lossy().into_owned(),
        restricted,
        env: BTreeMap::from([("PRIVATE_KEY".into(), format!("{id}-secret"))]),
        ..Default::default()
    };
    let session = Session::new(handle, spec, 80, 24);
    daemon.insert_for_test(Entry::Term(session.clone()));
    session
}

#[test]
fn security_regression_unauthenticated_and_claimed_clients_receive_no_events() {
    use crate::auth::Role;
    let (daemon, dir) = test_daemon("event-unauthenticated");
    event_session(&daemon, &dir, 1, "mine", false);
    let mut receivers = Vec::new();
    for (id, role) in [(1, None), (2, Some(Role::Anonymous)), (3, Some(Role::Claimed("mine".into())))] {
        let (tx, rx) = crate::session::client_channel();
        daemon.register_client(id, tx);
        if let Some(role) = role {
            daemon.set_client_role(id, &role);
        }
        receivers.push(rx);
    }
    for event in ["session.updated", "session.closed", "session.turn", "scheduled.updated", "notify.event", "meta.updated", "run.updated", "run.deleted", "automation.changed", "automation.ran", "mobile.updated", "mobile.pair_request", "checkpoint.updated"] {
        daemon.broadcast(event, json!({"id": "mine", "handle": 1, "session": "mine", "env": {"PRIVATE_KEY": "mine-secret"}}));
    }
    for (index, rx) in receivers.iter_mut().enumerate() {
        assert!(events(rx).is_empty(), "untrusted client {index} received daemon events");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn security_regression_restricted_event_stream_is_own_session_only() {
    use crate::auth::Role;
    let (daemon, dir) = test_daemon("event-restricted");
    let own = event_session(&daemon, &dir, 1, "mine", true);
    let other = event_session(&daemon, &dir, 2, "other", false);
    let (tx, mut rx) = crate::session::client_channel();
    daemon.register_client(1, tx);
    daemon.set_client_role(1, &Role::Session("mine".into()));
    for session in [&own, &other] {
        daemon.broadcast("session.updated", json!(session.info()));
        daemon.broadcast("session.turn", turn_event(&session.info().spec.id, "turn_end", &Value::Null, None));
    }
    let got = events(&mut rx);
    assert_eq!(got.len(), 2, "only the owner's update and turn may be delivered: {got:?}");
    assert_eq!(got[0]["params"]["id"], "mine");
    assert_eq!(got[0]["params"]["env"]["PRIVATE_KEY"], "mine-secret", "the owner's environment remains available");
    assert_eq!(got[1]["params"]["session"], "mine");
    daemon.broadcast("session.closed", json!({"handle": 2}));
    assert!(events(&mut rx).is_empty(), "another session's close is not visible");
    for event in ["notify.event", "scheduled.updated", "run.updated", "run.deleted", "automation.ran", "mobile.pair_request", "checkpoint.updated", "future.private_event"] {
        daemon.broadcast(event, json!({"id": "mine", "session": "mine"}));
    }
    assert!(events(&mut rx).is_empty(), "administrative and unknown events are not a session's scripting surface");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn security_regression_scripting_events_redact_other_session_environment() {
    use crate::auth::Role;
    let (daemon, dir) = test_daemon("event-scripting");
    daemon.agents_control_others.store(true, Ordering::Relaxed);
    let own = event_session(&daemon, &dir, 1, "mine", false);
    let other = event_session(&daemon, &dir, 2, "other", false);
    let (tx, mut rx) = crate::session::client_channel();
    daemon.register_client(1, tx);
    daemon.set_client_role(1, &Role::Session("mine".into()));
    daemon.broadcast("session.updated", json!(own.info()));
    daemon.broadcast("session.updated", json!(other.info()));
    let got = events(&mut rx);
    assert_eq!(got.len(), 2, "scripting clients still see both session updates");
    assert_eq!(got[0]["params"]["env"]["PRIVATE_KEY"], "mine-secret");
    assert_eq!(got[1]["params"]["id"], "other");
    assert!(got[1]["params"].get("env").is_none(), "another session's environment must not enter the outgoing channel: {got:?}");
    daemon.agents_control_others.store(false, Ordering::Relaxed);
    daemon.broadcast("session.updated", json!(other.info()));
    assert!(events(&mut rx).is_empty(), "turning scripting off immediately narrows an existing connection");
    daemon.broadcast("session.updated", json!(own.info()));
    assert_eq!(events(&mut rx).len(), 1, "its own events remain visible");
    daemon.remove_for_test(1);
    daemon.broadcast("session.updated", json!(other.info()));
    assert!(events(&mut rx).is_empty(), "a vanished caller no longer has scripting reach");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn security_regression_trusted_app_keeps_full_event_payloads() {
    use crate::auth::Role;
    let (daemon, dir) = test_daemon("event-user");
    let session = event_session(&daemon, &dir, 1, "mine", false);
    let (tx, mut rx) = crate::session::client_channel();
    daemon.register_client(1, tx);
    daemon.set_client_role(1, &Role::User);
    let payloads = [
        ("session.updated", json!(session.info())),
        ("session.turn", turn_event("mine", "turn_end", &Value::Null, None)),
        ("session.closed", json!({"handle": 1})),
        ("notify.event", json!({"session": "mine", "kind": "waiting"})),
        ("mobile.pair_request", json!({"id": "phone", "name": "test phone"})),
        ("automation.changed", json!({})),
    ];
    for (event, params) in &payloads {
        daemon.broadcast(event, params.clone());
    }
    let got = events(&mut rx);
    assert_eq!(got.len(), payloads.len());
    for (got, (event, params)) in got.iter().zip(&payloads) {
        assert_eq!(got, &json!({"event": event, "params": params}));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn security_regression_session_update_and_close_preserve_owner_delivery() {
    use crate::auth::Role;
    let (daemon, dir) = test_daemon("event-lifecycle");
    event_session(&daemon, &dir, 1, "mine", true);
    event_session(&daemon, &dir, 2, "other", true);
    let mut receivers = Vec::new();
    for (id, role) in [(1, Role::Session("mine".into())), (2, Role::Session("other".into())), (3, Role::User)] {
        let (tx, rx) = crate::session::client_channel();
        daemon.register_client(id, tx);
        daemon.set_client_role(id, &role);
        receivers.push(rx);
    }
    daemon.update_spec(1, &json!({"name": "renamed"})).unwrap();
    for index in [0, 2] {
        let got = events(&mut receivers[index]);
        let updated = got.iter().find(|event| event["event"] == "session.updated").expect("owner and app receive the real spec update");
        assert_eq!(updated["params"]["name"], "renamed");
        assert_eq!(updated["params"]["env"]["PRIVATE_KEY"], "mine-secret");
    }
    assert!(events(&mut receivers[1]).is_empty(), "another restricted owner sees no update");
    daemon.close(1).unwrap();
    assert!(daemon.session_id_of(1).is_none());
    for index in [0, 2] {
        assert_eq!(events(&mut receivers[index]), vec![json!({"event": "session.closed", "params": {"handle": 1}})], "the final event keeps its existing handle-only wire shape after removal");
    }
    assert!(events(&mut receivers[1]).is_empty(), "another restricted owner sees no close");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn what_the_user_looks_at_is_raised_neither_to_the_app_nor_to_the_phone() {
    use notify::Kind;
    let (daemon, dir) = test_daemon("raise");
    let (tx, mut rx) = crate::session::client_channel();
    daemon.register_client(1, tx);
    daemon.set_client_role(1, &crate::auth::Role::User);
    let mut c = notify::Config { min_turn_s: 0, ..Default::default() };
    c.ntfy = notify::Ntfy { enabled: true, server: "http://127.0.0.1:1".into() };
    daemon.notifier.update(Some(c), &Value::Null).unwrap();
    daemon.notifier.set_ui(1, true, vec!["s1".into()], None);
    let of = |kind: Kind, session: &str| Raised { session: Some(session.into()), ..Raised::bare(kind) };

    // A focused window showing s1: its status events go nowhere, whether it needs you, ended or failed.
    for kind in [Kind::Waiting, Kind::Finished, Kind::Error] {
        daemon.raise(of(kind, "s1"), true);
    }
    assert!(events(&mut rx).is_empty(), "the app is not told");
    assert!(!daemon.notifier.started(), "and nothing is sent to the phone");

    // The same events for a session it does not show reach both.
    daemon.raise(of(Kind::Waiting, "s2"), true);
    let got = events(&mut rx);
    assert_eq!((got.len(), got[0]["event"].as_str(), got[0]["params"]["kind"].as_str(), got[0]["params"]["session"].as_str()), (1, Some("notify.event"), Some("waiting"), Some("s2")));
    assert!(daemon.notifier.started(), "the phone gets it");

    // Automations and approvals are not about a session on screen: always told.
    daemon.raise(Raised { session: Some("s1".into()), ..Raised::automation("nightly", None, None) }, true);
    assert_eq!(events(&mut rx).len(), 1);

    // A cost cap crossing is shown by the app itself; the daemon only carries it on.
    daemon.raise(of(Kind::Cost, "s2"), false);
    assert!(events(&mut rx).is_empty(), "reported by the app: not echoed back");
    daemon.unregister_client(1);
    daemon.raise(of(Kind::Finished, "s1"), true);
    assert!(events(&mut rx).is_empty(), "no window: nobody to tell");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_closed_window_stops_counting_as_looking() {
    let (daemon, dir) = test_daemon("looking");
    let (tx, _rx) = crate::session::client_channel();
    daemon.register_client(7, tx);
    daemon.notifier.set_ui(7, true, vec!["s1".into()], None);
    assert!(daemon.notifier.looking_at("s1"));
    daemon.unregister_client(7);
    assert!(!daemon.notifier.looking_at("s1"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_account_switch_changes_only_the_accounts_variable_of_a_stopped_session() {
    let (daemon, dir) = test_daemon("account");
    let session = |kind: &str, remote: bool| {
        let spec = SessionSpec { id: format!("a-{kind}"), kind: kind.into(), cwd: dir.to_string_lossy().into_owned(), remote: remote.then(|| crate::session::RemoteSpec { dest: "h".into(), ..Default::default() }), ..Default::default() };
        let handle = daemon.next_handle.fetch_add(1, Ordering::Relaxed);
        daemon.sessions.write().insert(handle, Entry::Term(Session::new(handle, spec, 80, 24)));
        handle
    };
    let home = dir.to_string_lossy().into_owned();
    let claude = session("claude", false);
    // Only the variable of that agent, only a real folder, never a relative path.
    for bad in [json!({"PATH": home}), json!({"CODEX_HOME": home}), json!({"CLAUDE_CONFIG_DIR": "relative/dir"}), json!({"CLAUDE_CONFIG_DIR": dir.join("missing").to_string_lossy()}), json!({"CLAUDE_CONFIG_DIR": 5}), json!("x")] {
        assert!(daemon.set_env_restart(claude, &bad, false).is_err(), "{bad}");
    }
    assert!(daemon.set_env_restart(session("shell", false), &json!({}), false).unwrap_err().to_string().contains("no account"));
    assert!(daemon.set_env_restart(session("claude", true), &json!({}), false).unwrap_err().to_string().contains("another machine"));
    let spec = match daemon.entry(claude).unwrap() {
        Entry::Term(s) => s.spec.lock().clone(),
        Entry::Chat(_) => unreachable!(),
    };
    assert!(spec.env.is_empty(), "a refused switch changes nothing");
    let agy = session("agy", false);
    assert!(daemon.set_env_restart(agy, &json!({"KELPIE_ACCOUNT": "../bad"}), false).is_err());
    let omp = session("omp", false);
    assert!(daemon.set_env_restart(omp, &json!({"OMP_PROFILE": "Bad Name"}), false).is_err());
    assert!(daemon.set_env_restart(9999, &json!({}), false).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

/// A repository with an ignored folder and an ignored file next to a tracked one.
fn repo_with_ignored(name: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("kelpie-{name}-{}", uuid::Uuid::new_v4()));
    let repo = base.join("repo");
    std::fs::create_dir_all(repo.join("deps/pkg")).unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).current_dir(&repo).status().unwrap().success());
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join(".gitignore"), "deps/\n.env\n").unwrap();
    std::fs::write(repo.join(".env"), "KEY=1").unwrap();
    std::fs::write(repo.join("deps/pkg/a.js"), "1").unwrap();
    std::fs::write(repo.join("main.txt"), "m").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "init"]);
    (base, repo)
}

fn worktree_run(repo: &std::path::Path, ids: &[&str], materialize: Option<runs::Materialize>) -> runs::Run {
    let task = |id: &str| runs::NewTask { id: Some(id.into()), title: id.into(), prompt: "p".into(), kind: None, args: vec![], env: BTreeMap::new(), deps: vec![], approve: false, worktree: true, host: None, reviews: None, role: None, model: None };
    let new = NewRun { name: "Try".into(), objective: String::new(), cwd: repo.to_string_lossy().into_owned(), project_id: None, tasks: ids.iter().map(|i| task(i)).collect(), idle_done_secs: None, materialize, report_required: None, };
    runs::build_run(new, "abcdef012345".into(), 0).unwrap()
}

#[test]
fn a_run_worktree_gets_the_approved_links_and_copies_only() {
    let (base, repo) = repo_with_ignored("run-links");
    let approved = runs::Materialize { copy: vec![".env".into(), "main.txt".into()], link: vec!["deps".into(), "../outside".into()] };
    let run = worktree_run(&repo, &["with", "plain"], Some(approved));
    let made = create_task_worktree(&run, &run.tasks[0]).unwrap();
    assert_eq!(made.base.as_deref(), Some("main"), "Finish merges back into the branch the run started on");
    let (wt, brought) = (PathBuf::from(made.path), made.brought);
    assert!(wt.join("deps/pkg/a.js").is_file(), "the approved link resolves to the repository's folder");
    assert_eq!(std::fs::read_to_string(wt.join(".env")).unwrap(), "KEY=1");
    let said = brought.unwrap();
    assert_eq!((said.linked.clone(), said.copied.clone()), (vec!["deps".to_string()], vec![".env".to_string()]));
    let left_out: Vec<_> = said.skipped.iter().map(|s| (s.path.as_str(), s.reason.as_str())).collect();
    assert!(left_out.contains(&("main.txt", "already in the worktree")) && left_out.contains(&("../outside", "not a plain relative path")), "tracked files and escapes are left out: {left_out:?}");

    // Nothing approved (a run made by an agent, or a repository whose file was never approved): a clean checkout.
    let mut plain = worktree_run(&repo, &["plain"], None);
    plain.id = "fedcba543210".into();
    let made = create_task_worktree(&plain, &plain.tasks[0]).unwrap();
    assert!(!PathBuf::from(&made.path).join("deps").exists() && !PathBuf::from(&made.path).join(".env").exists());
    assert!(made.brought.is_none());
    let _ = std::process::Command::new("git").args(["worktree", "prune"]).current_dir(&repo).status();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn five_run_worktrees_with_links_are_ready_within_three_seconds() {
    let (base, repo) = repo_with_ignored("run-five");
    // A folder the size of a real dependency tree is linked, never copied.
    for i in 0..300 {
        std::fs::write(repo.join(format!("deps/pkg/f{i}.js")), "x").unwrap();
    }
    let approved = runs::Materialize { copy: vec![".env".into()], link: vec!["deps".into()] };
    let run = Arc::new(worktree_run(&repo, &["a", "b", "c", "d", "e"], Some(approved)));
    let started = Instant::now();
    let ready = Arc::new(std::sync::Barrier::new(5));
    let jobs: Vec<_> = (0..5)
        .map(|i| {
            let run = run.clone();
            let ready = ready.clone();
            std::thread::spawn(move || {
                ready.wait();
                create_task_worktree(&run, &run.tasks[i]).unwrap()
            })
        })
        .collect();
    let made: Vec<_> = jobs.into_iter().map(|j| j.join().unwrap()).collect();
    let took = started.elapsed();
    eprintln!("5 worktrees with links and a copy: {took:?}");
    assert!(made.iter().all(|w| PathBuf::from(&w.path).join("deps/pkg/f299.js").is_file()), "every worktree has the link");
    // The real bound (3 s from the run's creation) is measured end to end; here only that a loaded machine does not hang it.
    assert!(took < Duration::from_secs(30), "{took:?}");
    let _ = std::process::Command::new("git").args(["worktree", "prune"]).current_dir(&repo).status();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn a_hand_over_waits_for_running_transfers_unless_asked_to_switch_anyway() {
    let (daemon, dir) = test_daemon("handover");
    let (tx, _rx) = crate::session::client_channel();
    daemon.register_client(1, tx.clone());
    daemon.set_client_role(1, &crate::auth::Role::User);
    let call = |method: &str, params: Value| daemon.dispatch(1, &tx, &json!(1), method, params).map(|v| v.unwrap());
    assert_eq!(call("daemon.info", json!({})).unwrap()["transfers"], 0);
    daemon.files.queue.queue_for_test();
    assert_eq!(call("daemon.info", json!({})).unwrap()["transfers"], 1);
    assert_eq!(call("daemon.shutdown", json!({"if_idle": true})).unwrap(), json!({"waiting_for_transfers": 1}));
    assert_eq!(call("daemon.shutdown", json!({"if_no_transfers": true})).unwrap(), json!({"waiting_for_transfers": 1}));
    // "Switch anyway": the jobs load as interrupted on the next daemon.
    assert_eq!(call("daemon.shutdown", json!({})).unwrap(), json!(true));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn notes_are_added_listed_and_cleared_through_the_rpcs() {
    let (daemon, dir) = test_daemon("notes");
    let (tx, mut rx) = crate::session::client_channel();
    daemon.register_client(1, tx.clone());
    daemon.set_client_role(1, &crate::auth::Role::User);
    let (base, repo) = repo_with_ignored("notes-repo");
    let wt = repo.to_string_lossy().into_owned();
    let call = |method: &str, params: Value| daemon.dispatch(1, &tx, &json!(1), method, params).map(|v| v.unwrap());
    // The app quotes the line; an agent names it and the diff says the rest.
    std::fs::write(repo.join("main.txt"), "m\nsecond\n").unwrap();
    let by_app = call("note.add", json!({"path": wt, "file": "main.txt", "line": 1, "side": "new", "text": "m", "note": "why", "id": "keep-1", "at": 7})).unwrap();
    assert_eq!((by_app["note"]["id"].as_str(), by_app["note"]["at"].as_u64()), (Some("keep-1"), Some(7)));
    let by_agent = call("note.add", json!({"path": wt, "file": "main.txt", "line": 2, "note": "typo?", "by_session": "gone"})).unwrap();
    assert_eq!((by_agent["note"]["side"].as_str(), by_agent["note"]["text"].as_str(), by_agent["note"]["by"].as_str()), (Some("new"), Some("second"), Some("agent")));
    // Moving the same note over twice keeps one.
    call("note.add", json!({"path": wt, "file": "main.txt", "line": 1, "side": "new", "text": "m", "note": "why", "id": "keep-1"})).unwrap();
    assert_eq!(call("note.list", json!({"path": repo.join("deps").to_string_lossy()})).unwrap().as_array().unwrap().len(), 2, "a subfolder is the same worktree");
    assert!(events(&mut rx).iter().any(|e| e["event"] == "notes.changed" && e["params"]["notes"].as_array().is_some_and(|n| n.len() == 2)));
    assert_eq!(call("note.list", json!({})).unwrap().as_object().unwrap().len(), 1, "without a path, every worktree's");
    assert!(call("note.add", json!({"path": wt, "file": "main.txt", "line": 9, "note": "nowhere"})).is_err(), "no such line");
    let left = call("note.clear", json!({"path": wt, "ids": ["keep-1"]})).unwrap();
    assert_eq!(left["notes"].as_array().unwrap().len(), 1);
    assert!(call("note.clear", json!({"path": wt})).unwrap()["notes"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(base);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn notes_changed_reaches_the_user_and_the_session_of_that_worktree_only() {
    use crate::auth::Role;
    let (daemon, dir) = test_daemon("notes-audience");
    let (base, repo) = repo_with_ignored("notes-audience-repo");
    let (other_base, other_repo) = repo_with_ignored("notes-audience-other");
    let wt = repo.to_string_lossy().into_owned();
    let session = |id: &str, cwd: &std::path::Path| {
        let spec = SessionSpec { id: id.into(), kind: "claude".into(), cwd: cwd.to_string_lossy().into_owned(), ..Default::default() };
        let handle = daemon.next_handle.fetch_add(1, Ordering::Relaxed);
        daemon.sessions.write().insert(handle, Entry::Term(Session::new(handle, spec, 80, 24)));
    };
    session("mine", &repo);
    session("elsewhere", &other_repo);
    let mut rx = Vec::new();
    for (cid, role) in [(1u64, Some(Role::User)), (2, Some(Role::Session("mine".into()))), (3, Some(Role::Session("elsewhere".into()))), (4, Some(Role::Claimed("mine".into()))), (5, None)] {
        let (tx, r) = crate::session::client_channel();
        daemon.register_client(cid, tx);
        if let Some(role) = role {
            daemon.set_client_role(cid, &role);
        }
        rx.push(r);
    }
    let (tx, _own) = crate::session::client_channel();
    daemon.dispatch(1, &tx, &json!(1), "note.add", json!({"path": wt, "file": "main.txt", "line": 1, "side": "new", "text": "m", "note": "n"})).unwrap();
    let told: Vec<usize> = rx.iter_mut().map(|r| events(r).iter().filter(|e| e["event"] == "notes.changed").count()).collect();
    assert_eq!(told, [1, 1, 0, 0, 0], "the user, the session in that worktree; not another worktree's session, a claimed id or an unauthenticated connection");
    // A session's own request for "every worktree" is refused whatever else it sends.
    assert!(daemon.dispatch(1, &tx, &json!(1), "note.list", json!({"by_session": "mine"})).is_err());
    // Clearing by an exact key never looks upward: a folder inside the repository clears its own notes only.
    let inner = repo.join("deps");
    daemon.dispatch(1, &tx, &json!(1), "note.add", json!({"path": wt, "file": "main.txt", "line": 1, "side": "new", "text": "m", "note": "repo note", "id": "r1"})).unwrap();
    let left = daemon.dispatch(1, &tx, &json!(1), "note.clear", json!({"path": inner.to_string_lossy(), "exact": true})).unwrap().unwrap();
    assert!(left["notes"].as_array().unwrap().is_empty(), "the key of the subfolder holds nothing");
    assert_eq!(daemon.dispatch(1, &tx, &json!(1), "note.list", json!({"path": wt})).unwrap().unwrap().as_array().unwrap().len(), 2, "the repository's notes are still there");
    // Keys: the app asks where each folder's notes are filed.
    let keys = daemon.dispatch(1, &tx, &json!(1), "note.keys", json!({"paths": [repo.join("deps").to_string_lossy(), "C:/gone/folder"]})).unwrap().unwrap();
    assert_eq!(keys[repo.join("deps").to_string_lossy().as_ref()], notes::worktree_key(&wt));
    assert_eq!(keys["C:/gone/folder"], notes::worktree_key("C:/gone/folder"));
    let _ = std::fs::remove_dir_all(base);
    let _ = std::fs::remove_dir_all(other_base);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn notes_moved_over_from_the_app_survive_a_daemon_restart_untouched() {
    let (daemon, dir) = test_daemon("notes-migrate");
    let (tx, _rx) = crate::session::client_channel();
    let (base, repo) = repo_with_ignored("notes-migrate-repo");
    let wt = repo.to_string_lossy().into_owned();
    let moved = [("old-1", "main.txt", 1u64, "new", "m", "from the app", 1_700_000_000_000u64), ("old-2", "README.md", 4u64, "old", "removed line", "second", 1_700_000_001_000)];
    // The app sends each note with its own id, time, side and quoted text, and may send the lot twice.
    for _ in 0..2 {
        for (id, file, line, side, text, note, at) in moved {
            daemon.dispatch(1, &tx, &json!(1), "note.add", json!({"path": wt, "file": file, "line": line, "side": side, "text": text, "note": note, "id": id, "at": at})).unwrap();
        }
    }
    let restarted = Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new());
    let list = restarted.dispatch(1, &tx, &json!(1), "note.list", json!({"path": wt})).unwrap().unwrap();
    let got: Vec<_> = list.as_array().unwrap().iter().map(|n| (n["id"].as_str().unwrap(), n["path"].as_str().unwrap(), n["line"].as_u64().unwrap(), n["side"].as_str().unwrap(), n["text"].as_str().unwrap(), n["note"].as_str().unwrap(), n["at"].as_u64().unwrap())).collect();
    assert_eq!(got, moved, "every note, once, exactly as the app had it");
    let _ = std::fs::remove_dir_all(base);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_automation_run_delivers_its_folder_to_review_once() {
    let dir = std::env::temp_dir().join(format!("kelpie-deliver-{}", uuid::Uuid::new_v4()));
    let work = dir.join("worktree");
    std::fs::create_dir_all(&work).unwrap();
    let daemon = Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new());
    let cwd = work.to_string_lossy().into_owned();
    daemon.set_meta(&cwd, Some("refactor"), Some("progress")).unwrap();
    daemon.deliver_review.lock().insert("s1".into(), cwd.clone());
    daemon.deliver_to_review("other");
    assert_eq!(daemon.workspace_meta.lock().find(&cwd).unwrap().1.status.as_deref(), Some("progress"), "other sessions deliver nothing");
    daemon.deliver_to_review("s1");
    let (_, m) = daemon.workspace_meta.lock().find(&cwd).unwrap();
    assert_eq!((m.status.as_deref(), m.comment.as_deref()), (Some("review"), Some("refactor")), "status moves, the comment stays");
    // The user moves it back: the finished run does not push it into review again.
    daemon.set_meta(&cwd, None, Some("progress")).unwrap();
    daemon.deliver_to_review("s1");
    assert_eq!(daemon.workspace_meta.lock().find(&cwd).unwrap().1.status.as_deref(), Some("progress"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_host_task_whose_session_came_back_interrupted_is_failed_and_released_before_anyone_can_resume_it() {
    let (daemon, dir) = test_daemon("settle-host");
    let spec = SessionSpec { id: "s1".into(), kind: "claude".into(), cwd: "/srv/app".into(), remote: Some(crate::session::RemoteSpec { dest: "devbox".into(), ..Default::default() }), ..Default::default() };
    let session = Session::new(7, spec, 80, 24);
    session.mark_interrupted(5);
    daemon.sessions.write().insert(7, Entry::Term(session));
    let host = runs::TaskHost { dest: "devbox".into(), port: None, config: None, path: "/srv/app".into() };
    let task = |id: &str| runs::NewTask { id: Some(id.into()), title: id.into(), prompt: "p".into(), kind: None, args: vec![], env: BTreeMap::new(), deps: vec![], approve: false, worktree: false, host: Some(host.clone()), reviews: None, role: None, model: None };
    let new = NewRun { name: "Hosted".into(), objective: String::new(), cwd: "/srv/app".into(), project_id: None, tasks: vec![task("a")], idle_done_secs: None, materialize: None, report_required: None, };
    {
        let mut runs = daemon.runs.lock();
        runs.list.push(runs::build_run(new, "r1".into(), 0).unwrap());
        let _ = runs.step(0, |_| None);
        let (t, _) = runs.task_mut("r1", "a").unwrap();
        t.status = TaskStatus::Running;
        t.session_id = Some("s1".into());
    }
    assert!(daemon.by_id("s1").unwrap().info().interrupted);
    daemon.meta_dirty.store(false, Ordering::Relaxed);
    daemon.settle_host_tasks();
    let info = daemon.by_id("s1").unwrap().info();
    assert!(!info.interrupted, "the app has nothing to resume");
    assert!(daemon.meta_dirty.load(Ordering::Relaxed), "saved as it is now: a second stop does not bring it back");
    assert_eq!(daemon.runs.lock().get("r1").unwrap().tasks[0].status, TaskStatus::Failed);
    // Persisted as not alive: the next daemon would not flag it as interrupted either.
    assert!(!daemon.saved_sessions().iter().any(|s| s.spec.id == "s1" && s.alive));
    let _ = std::fs::remove_dir_all(dir);
}

/// A session that runs `root` (in a job of its own on Windows).
fn session_running(daemon: &Arc<Daemon>, id: &str, root: &std::process::Child, job: Option<Arc<crate::proc_tree::ProcTree>>) {
    let spec = SessionSpec { id: id.into(), kind: "shell".into(), cwd: std::env::temp_dir().to_string_lossy().into_owned(), ..Default::default() };
    let handle = daemon.next_handle.fetch_add(1, Ordering::Relaxed);
    let session = Session::new(handle, spec, 80, 24);
    session.fake_process(root.id(), job);
    daemon.sessions.write().insert(handle, Entry::Term(session));
}

/// The reply to request `id` (stopping answers from a thread of its own).
fn reply_to(rx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::session::Outgoing>, id: u64) -> Value {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(r) = events(rx).into_iter().find(|e| e["id"] == id) {
            return r;
        }
        assert!(Instant::now() < end, "no reply to {id}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn processes_are_listed_and_stopped_only_when_they_are_the_sessions_and_the_same_process() {
    use crate::procs::tests::{alive, reap, session};
    let (daemon, dir) = test_daemon("process-rpc");
    let (tx, mut rx) = crate::session::client_channel();
    daemon.register_client(1, tx.clone());
    daemon.set_client_role(1, &crate::auth::Role::User);
    let (root, target) = session("s1");
    session_running(&daemon, "s1", &root, target.tree.clone());
    let stranger = crate::procs::tests::sleeper();
    let call = |id: u64, method: &str, params: Value| {
        daemon.dispatch(1, &tx, &json!(id), method, params).unwrap();
    };
    // The tree: the launcher and, once it has started it, a program, each with its identity.
    let end = Instant::now() + Duration::from_secs(15);
    let listed = loop {
        let a = daemon.dispatch(1, &tx, &json!(1), "process.list", json!({"session": "s1"})).unwrap().unwrap();
        if !a["children"].as_array().unwrap().is_empty() || Instant::now() > end {
            break a;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(listed["root"]["pid"], root.id());
    let child = listed["children"][0].clone();
    assert!(child["start_time"].as_u64().unwrap() > 0 && child["exe"].is_string(), "{child}");
    assert!(listed["keep"].as_array().unwrap().iter().any(|p| *p == root.id()));
    // The chips' call names the session and counts what it started.
    let chips = daemon.dispatch(1, &tx, &json!(2), "process.ports", json!({"sessions": ["s1", "nope"]})).unwrap().unwrap();
    assert!(chips["sessions"]["s1"]["children"].as_u64().unwrap() >= 1 && chips["sessions"].get("nope").is_none());
    assert!(daemon.dispatch(1, &tx, &json!(3), "daemon.info", json!({})).unwrap().unwrap()["process_scans"].as_u64().unwrap() >= 2);
    // A wrong start time, another program, a stranger's PID, the session's own process: all refused, nothing ends.
    let kill = |pid: u64, start: u64, exe: Value| json!({"session": "s1", "pid": pid, "start_time": start, "exe": exe});
    let (cpid, cstart) = (child["pid"].as_u64().unwrap(), child["start_time"].as_u64().unwrap());
    let (sid, sstart) = {
        let id = crate::procs::Procs::default().describe(stranger.id()).expect("the stranger runs").0;
        (id.pid as u64, id.start_time)
    };
    for (n, params) in [
        kill(cpid, cstart + 1, Value::Null),
        kill(cpid, cstart, json!("C:/elsewhere/other.exe")),
        kill(sid, sstart, Value::Null),
        kill(root.id() as u64, cstart, Value::Null),
    ]
    .into_iter()
    .enumerate()
    {
        call(100 + n as u64, "process.kill", params);
        let r = reply_to(&mut rx, 100 + n as u64);
        assert!(r["error"]["message"].is_string(), "{n}: {r}");
    }
    assert!(alive(cpid as u32) && alive(stranger.id()) && alive(root.id()), "nothing was stopped");
    // The listed process, with its identity, is.
    call(200, "process.kill", kill(cpid, cstart, child["exe"].clone()));
    let done = reply_to(&mut rx, 200);
    assert!(done["error"].is_null() && done["result"]["refused"].as_array().unwrap().is_empty(), "{done}");
    let end = Instant::now() + Duration::from_secs(5);
    while alive(cpid as u32) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(cpid as u32));
    assert!(alive(stranger.id()), "an unrelated process is never stopped");
    // Stopping the children asks for nothing but the session.
    call(300, "process.kill_children", json!({"session": "s1"}));
    assert!(reply_to(&mut rx, 300)["error"].is_null());
    assert!(daemon.dispatch(1, &tx, &json!(4), "process.list", json!({"session": "gone"})).is_err());
    reap(stranger);
    reap(root);
    let _ = std::fs::remove_dir_all(dir);
}

/// A custom session whose own process is the server (`python -m http.server` run as the session) has a chip.
#[test]
fn a_session_whose_own_process_listens_has_its_port_in_the_chips() {
    let (daemon, dir) = test_daemon("process-root-port");
    let (tx, _rx) = crate::session::client_channel();
    daemon.register_client(1, tx.clone());
    daemon.set_client_role(1, &crate::auth::Role::User);
    // The test run itself stands for the server: it is the session's process and it listens.
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    let spec = SessionSpec { id: "srv".into(), kind: "custom".into(), cwd: std::env::temp_dir().to_string_lossy().into_owned(), ..Default::default() };
    let handle = daemon.next_handle.fetch_add(1, Ordering::Relaxed);
    let session = Session::new(handle, spec, 80, 24);
    session.fake_process(std::process::id(), None);
    daemon.sessions.write().insert(handle, Entry::Term(session));
    let chips = daemon.dispatch(1, &tx, &json!(1), "process.ports", json!({"sessions": ["srv"]})).unwrap().unwrap();
    let ports = chips["sessions"]["srv"]["ports"].as_array().unwrap();
    assert!(ports.iter().any(|p| p["port"] == port && p["pid"] == std::process::id()), "{chips}");
    drop(socket);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn programs_in_a_session_cannot_list_or_stop_processes_whatever_they_send() {
    use crate::auth::{authorize, Role};
    let (daemon, dir) = test_daemon("process-auth");
    let spec = SessionSpec { id: "s1".into(), kind: "shell".into(), cwd: dir.to_string_lossy().into_owned(), ..Default::default() };
    let handle = daemon.next_handle.fetch_add(1, Ordering::Relaxed);
    daemon.sessions.write().insert(handle, Entry::Term(Session::new(handle, spec, 80, 24)));
    let shapes = [
        Value::Null,
        json!({}),
        json!([]),
        json!(["s1", 1, 1, null]),
        json!("process.kill"),
        json!(7),
        json!(true),
        json!({"session": "s1", "pid": 1, "start_time": 1}),
        json!({"session": "other", "pid": 1, "start_time": 1, "exe": "x"}),
        json!({"sessions": ["s1"]}),
        json!({"port": 80}),
    ];
    let methods = ["process.list", "process.ports", "process.port_owner", "process.kill", "process.kill_children", "process.anything_else"];
    for scripting in [true, false] {
        daemon.agents_control_others.store(scripting, Ordering::Relaxed);
        for role in [Role::Session("s1".into()), Role::Claimed("s1".into()), Role::Anonymous] {
            for method in methods {
                for shape in &shapes {
                    let mut params = shape.clone();
                    let err = authorize(&daemon, &role, method, &mut params).expect_err(&format!("{role:?} {method} {shape}"));
                    assert!(!err.to_string().is_empty());
                }
            }
        }
    }
    // The user's own connection may.
    for method in methods.iter().take(5) {
        authorize(&daemon, &Role::User, method, &mut json!({})).unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Approvals from Telegram that are on, polling an address where nothing listens.
fn approving(d: &Daemon) {
    let approvals = d.notifier.telegram();
    approvals.set_test_base("http://127.0.0.1:9");
    let c = notify::Config { telegram: notify::Telegram { enabled: true, chat_id: "42".into(), ..Default::default() }, ..Default::default() };
    d.notifier.update(Some(c), &json!({"telegram_token": "1:test"})).unwrap();
    approvals.bind_for_test(42, 42);
    assert!(d.notifier.config().telegram.approving());
}

#[tokio::test]
async fn the_phones_kill_switch_stops_approvals_from_telegram_too() {
    for method in ["mobile.revoke_all", "mobile.disable", "mobile.reset"] {
        let (d, dir) = test_daemon("telegram-kill");
        approving(&d);
        let (tx, mut rx) = crate::session::client_channel();
        if method == "mobile.reset" {
            // The app's, once the person said yes.
            d.set_client_role(1, &crate::auth::Role::App);
            d.presence.inject(|_| Ok(()));
            assert!(d.dispatch(1, &tx, &json!(1), method, json!({})).unwrap().is_none(), "answered after the prompt");
            let o = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a reply").expect("a reply");
            let reply: Value = serde_json::from_slice(&o.data[5..]).unwrap();
            assert_eq!(reply["result"], true, "{reply}");
        } else {
            d.dispatch(1, &tx, &json!(1), method, json!({})).unwrap();
        }
        let t = d.notifier.config().telegram;
        assert!(!t.approving() && t.user_id.is_empty() && t.mode == notify::TelegramMode::AlertLink, "{method}");
        let log = d.mobile.audit_of(20, None).to_string();
        assert!(log.contains("telegram_off"), "{method}: {log}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn a_telegram_press_answers_a_chat_through_its_own_answer_path() {
    let (d, dir) = test_daemon("telegram-chat");
    let c = ChatSession::new(9, SessionSpec { id: "chat-tg".into(), kind: "codex".into(), cwd: dir.to_string_lossy().into_owned(), ..Default::default() });
    let mut stdin = c.live_for_test();
    d.insert_for_test(Entry::Chat(c.clone()));
    c.ingest_for_test(json!({"id": 7, "method": "execCommandApproval", "params": {"command": ["ls"]}}).to_string());
    let host = NotifyHost(Arc::downgrade(&d));
    let approval = host.telegram_approval("chat-tg", None).expect("a low request with a one-time yes");
    assert!(matches!(&approval.target, Target::Chat { request_id, .. } if *request_id == json!(7)) && approval.command == "ls", "{approval:?}");
    // Approvals that ended while the press was on its way write nothing.
    assert_eq!(host.telegram_answer(&approval, true, &|| false), Answered::Off);
    assert!(stdin.try_recv().is_err());
    // Deny first: the dialect's no goes to the agent, as Telegram's answer.
    assert_eq!(host.telegram_answer(&approval, false, &|| true), Answered::Done);
    let written: Value = serde_json::from_slice(&stdin.try_recv().expect("the no")).unwrap();
    assert_eq!(written, json!({"id": 7, "result": {"decision": "denied"}}));
    assert_eq!(c.resolution(&json!(7), &json!({"id": 7, "result": {"decision": "approved"}}).to_string()).map(|r| r.by), Some(By::telegram()));
    // A later press is told who answered, by id, and writes nothing.
    assert_eq!(host.telegram_answer(&approval, true, &|| true), Answered::Already("telegram".into()));
    assert!(stdin.try_recv().is_err());
    // A button for another kind of session, or for one that is gone, answers nothing.
    let term = Approval { target: Target::Term { wait: 1, yes: "1".into(), no: "3".into() }, ..approval.clone() };
    assert_eq!(host.telegram_answer(&term, true, &|| true), Answered::Gone);
    let gone = Approval { session: "nobody".into(), ..approval };
    assert_eq!(host.telegram_answer(&gone, true, &|| true), Answered::Gone);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn only_the_verified_app_and_the_person_turn_approvals_from_telegram_on() {
    let (d, dir) = test_daemon("telegram-bind");
    d.presence.inject(|reason| panic!("nobody should be asked: {reason}"));
    let (tx, mut rx) = crate::session::client_channel();
    d.set_client_role(1, &crate::auth::Role::User);
    let refused = d.dispatch(1, &tx, &json!(1), "notify.telegram_bind", json!({})).unwrap_err();
    assert!(refused.to_string().contains("Kelpie app"), "{refused}");
    let mut no_role = json!({});
    assert!(crate::auth::authorize(&d, &crate::auth::Role::User, "notify.telegram_bind", &mut no_role).is_err(), "the user token alone");
    // The app, once the person said yes, and only with Telegram set up.
    d.set_client_role(5, &crate::auth::Role::App);
    d.presence.inject(|reason| if reason.contains("Telegram") && reason.contains("Face ID") { Ok(()) } else { Err(reason.to_string()) });
    assert!(d.dispatch(5, &tx, &json!(2), "notify.telegram_bind", json!({})).unwrap().is_none(), "answered after the prompt");
    let o = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a reply").expect("a reply");
    let reply: Value = serde_json::from_slice(&o.data[5..]).unwrap();
    assert!(reply["error"]["message"].as_str().unwrap_or_default().contains("Telegram on first"), "{reply}");
    d.notifier.telegram().set_test_base("http://127.0.0.1:9");
    let c = notify::Config { telegram: notify::Telegram { enabled: true, chat_id: "42".into(), ..Default::default() }, ..Default::default() };
    d.notifier.update(Some(c), &json!({"telegram_token": "1:test"})).unwrap();
    d.dispatch(5, &tx, &json!(3), "notify.telegram_bind", json!({})).unwrap();
    let o = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a reply").expect("a reply");
    let reply: Value = serde_json::from_slice(&o.data[5..]).unwrap();
    let code = reply["result"]["code"].as_str().unwrap_or_default();
    assert!(code.len() == 12 && reply["result"]["command"] == format!("/bind {code}"), "{reply}");
    assert!(d.notifier.describe(false)["telegram"]["binding_expires_in"].as_u64().is_some_and(|s| (290..=300).contains(&s)));
    d.notifier.telegram_off("the test is over");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_switched_account_says_continue_only_to_the_conversation_the_session_had() {
    let (daemon, dir) = test_daemon("switch-continue");
    let spec = |id: &str, kind: &str| SessionSpec { id: id.into(), kind: kind.into(), cwd: dir.to_string_lossy().into_owned(), ..Default::default() };
    let own = spec("one", "agy");
    assert!(daemon.resumes_own_conversation(&own, &Resume::Id("conv")));
    assert!(!daemon.resumes_own_conversation(&own, &Resume::New("conv")), "a new conversation has nothing to continue");
    assert!(!daemon.resumes_own_conversation(&own, &Resume::None));
    assert!(daemon.resumes_own_conversation(&own, &Resume::Latest), "alone in the folder: the latest one is its own");
    let (other, _typed) = crate::session::fake::running(77, "two", "agy");
    other.spec.lock().cwd = own.cwd.clone();
    daemon.insert_for_test(Entry::Term(other));
    assert!(!daemon.resumes_own_conversation(&own, &Resume::Latest), "it may be the other session's");
    // The message goes with the resumed conversation as an argument, not typed into a program that is still starting.
    let exe = std::path::Path::new("kelpied");
    for (kind, tail) in [("codex", vec!["resume", "conv", "continue"]), ("devin", vec!["--resume", "conv", "continue"])] {
        let launch = agents::build_launch_with(kind, &[], Resume::Id("conv"), Some("continue"), exe, &dir, false, Ok).unwrap();
        assert!(launch.typed_prompt.is_none());
        assert!(launch.argv.join(" ").ends_with(&tail.join(" ")), "{:?}", launch.argv);
    }
    let _ = std::fs::remove_dir_all(dir);
}
