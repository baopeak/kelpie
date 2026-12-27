//! `files`: who may open and change a project's files from a phone, and which sessions have any here.

use super::*;

#[tokio::test]
async fn a_phone_that_types_opens_and_changes_the_files_of_its_session_and_one_that_only_watches_does_not() {
    let mut r = rig();
    let dir = r.daemon.data_dir.join("proj");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.ts"), "hello").unwrap();
    r.term.spec.lock().cwd = dir.to_string_lossy().into_owned();

    let list = json!({"type": "files", "op": "list", "id": "t1", "path": "src"});
    assert_eq!(code(&r.ask(Permission::Read, list.clone()).await), Some("read_only"));
    let reply = r.ask_write(list).await;
    assert_eq!(reply["files"]["entries"][0]["name"], "a.ts", "{reply}");

    let read = r.ask_write(json!({"type": "files", "op": "read", "id": "t1", "path": "src/a.ts", "at": 0})).await;
    assert_eq!((read["files"]["size"].as_u64(), read["files"]["data"].as_str()), (Some(5), Some("aGVsbG8=")));
    assert_eq!(code(&r.ask_write(json!({"type": "files", "op": "read", "id": "t1", "path": "../nowhere.json"})).await), Some("outside"));
    assert_eq!(code(&r.ask_write(json!({"type": "files", "op": "write", "id": "t1", "path": "src/a.ts"})).await), Some("bad_request"));
    let write = json!({"type": "files", "op": "write", "id": "t1", "path": "src/a.ts", "data": "aGk=", "mtime": read["files"]["mtime"]});
    assert_eq!(code(&r.ask(Permission::Read, write.clone()).await), Some("read_only"));
    assert_eq!(r.ask_write(write.clone()).await["type"], "ack");
    assert_eq!(std::fs::read_to_string(dir.join("src/a.ts")).unwrap(), "hi");
    let sent = r.ask_write(json!({"type": "photo", "op": "chunk", "id": "t1", "pid": "p", "seq": 0, "data": "aGk=", "last": true, "name": "my notes.txt"})).await;
    for expected in ["src/my notes.txt", "src/my notes-2.txt"] {
        let from = sent["text"].as_str().unwrap();
        let _ = std::fs::write(from, "hi");
        let reply = r.ask_write(json!({"type": "files", "op": "import", "id": "t1", "from": from, "path": "src", "name": "my notes.txt"})).await;
        assert_eq!(reply["files"]["path"], expected, "{reply}");
        assert!(dir.join(expected).is_file() && !std::path::Path::new(from).exists());
    }
    let log = r.daemon.mobile.audit_of(50, None).to_string();
    assert!(log.contains("t1: write src/a.ts") && log.contains("t1: import into src"), "{log}");
    assert!(r.typed.writes().is_empty());
}

#[tokio::test]
async fn a_session_on_another_machine_has_its_files_there_and_never_here() {
    let mut r = rig();
    r.term.spec.lock().remote = Some(Default::default());
    assert_eq!(code(&r.ask_write(json!({"type": "files", "op": "list", "id": "t1", "path": ""})).await), Some("failed"), "asked of the host, whose name is no name here");
}

#[tokio::test]
async fn any_file_with_a_name_is_kept_for_the_agent_and_without_one_only_a_picture() {
    let mut r = rig();
    let sent = |name: Value| json!({"type": "photo", "op": "chunk", "id": "t1", "pid": "p", "seq": 0, "data": "aGVsbG8=", "last": true, "name": name});
    assert_eq!(code(&r.ask_write(sent(Value::Null)).await), Some("not_a_picture"));
    let kept = r.ask_write(sent(json!("../../crash log.txt"))).await;
    let path = std::path::PathBuf::from(kept["text"].as_str().unwrap_or_else(|| panic!("{kept}")));
    assert_eq!(std::fs::read(&path).unwrap(), b"hello");
    assert!(path.starts_with(&r.daemon.data_dir) && path.to_string_lossy().ends_with("-crash-log.txt"), "{path:?}");
}
