//! Reading back in a terminal session from a phone (`history`): what is asked, what comes, and who may.

use super::*;

/// The rig's terminal with a conversation of its own in a file, and `lines` printed.
fn with_conversation(r: &Rig, said: &[&str], lines: usize) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("kelpie-phone-history-{}", uuid::Uuid::new_v4()));
    let folder = dir.join("projects").join("p");
    std::fs::create_dir_all(&folder).unwrap();
    let conv = uuid::Uuid::new_v4().to_string();
    let text: String = said.iter().map(|s| format!("{}\n", json!({"type": "user", "sessionId": conv, "message": {"role": "user", "content": s}}))).collect();
    std::fs::write(folder.join(format!("{conv}.jsonl")), text).unwrap();
    {
        let mut spec = r.term.spec.lock();
        spec.agent_session_id = Some(conv);
        spec.env.insert("CLAUDE_CONFIG_DIR".into(), dir.to_string_lossy().into_owned());
    }
    let printed: String = (0..lines).map(|i| format!("printed {i}\r\n")).collect();
    r.term.ingest(printed.as_bytes());
    dir
}

#[tokio::test]
async fn a_phone_that_only_reads_reads_back_the_lines_kept_and_then_the_conversation() {
    let mut r = rig();
    let dir = with_conversation(&r, &["first question", "second question"], 300);
    let above: Vec<String> = (100..108).map(|i| format!("printed {i}")).collect();
    let reply = r.ask(Permission::Read, json!({"type": "history", "id": "t1", "above": above, "skip": 201})).await;
    let page = &reply["history"];
    assert_eq!((page["source"].as_str(), page["rows"][0][0].as_str(), page["rows"][99][0].as_str(), page["more"].as_bool()), (Some("rows"), Some("printed 0"), Some("printed 99"), Some(false)), "{reply}");
    // Nothing above what it has: what was said.
    let reply = r.ask(Permission::Read, json!({"type": "history", "id": "t1", "above": ["printed 0", "printed 1"], "skip": 301})).await;
    assert_eq!(reply["history"], json!({"source": "conversation", "before": null, "entries": [{"kind": "user", "text": "first question"}, {"kind": "user", "text": "second question"}]}), "{reply}");
    assert!(!reply.to_string().contains(&*dir.to_string_lossy()), "never where the file is");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn reading_back_says_so_when_there_is_nothing_and_refuses_a_place_that_is_none() {
    let mut r = rig();
    let reply = r.ask(Permission::Read, json!({"type": "history", "id": "t1", "above": ["x"], "skip": 1})).await;
    assert_eq!(reply["history"], json!({"source": "none"}), "{reply}");
    for bad in [json!({"type": "history", "id": "t1"}), json!({"type": "history", "id": "t1", "above": vec!["x"; 17]}), json!({"type": "history", "id": "t1", "above": ["x".repeat(70_000)]})] {
        assert_eq!(code(&r.ask_write(bad).await), Some("bad_request"));
    }
    assert!(code(&r.ask_write(json!({"type": "history", "id": "nobody", "above": ["x"]})).await).is_some(), "no such session");
}
