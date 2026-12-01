//! The task board from a phone (`tasks`, `task_add`, `task_approve`): what the list shows and hides, whose name a
//! phone-filed task is filed in, and what a read-only phone is told.

use super::*;

fn folder(tag: &str) -> String {
    let dir = std::env::temp_dir().join(format!("kelpie-phone-tasks-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.to_string_lossy().into_owned()
}

fn set_launch(d: &Arc<Daemon>, path: &str) {
    let (tx, _rx) = crate::session::client_channel();
    d.dispatch(
        1,
        &tx,
        &json!(1),
        "mobile.set_launch",
        json!({"projects": [{"id": "p1", "name": "Shop", "path": path}], "agents": []}),
    )
    .unwrap();
}

#[tokio::test]
async fn a_phone_files_lists_and_approves_tasks_but_never_as_an_agent_and_never_with_a_folder_or_a_spec() {
    let mut r = rig();
    let path = folder("tasks");
    set_launch(&r.daemon, &path);
    // Empty at first, then a filing: the person's own, so it is ready at once, never waiting for a click.
    let empty = r.ask_write(json!({"type": "tasks"})).await;
    assert_eq!(empty["tasks"], json!([]), "{empty}");
    let filed = r.ask_write(json!({"type": "task_add", "cid": "t1", "project": "p1", "title": "Phone task", "spec": "the spec"})).await;
    assert_eq!(filed["result"], "ok", "{filed}");
    let id = filed["id"].as_str().expect("an id").to_string();
    let on_board = |d: &Arc<Daemon>, tid: &str| d.task_rpc("task.list", &json!({})).unwrap().as_array().unwrap().iter().find(|t| t["id"] == tid).cloned();
    let row0 = on_board(&r.daemon, &id).expect("filed");
    assert_eq!((row0["status"].as_str(), row0["created_by"].as_str(), row0["project_id"].as_str()), (Some("ready"), Some("person"), Some("p1")));
    // The list says what the row needs and never the folder or the spec.
    let list = r.ask_write(json!({"type": "tasks"})).await;
    let row = list["tasks"].as_array().unwrap().iter().find(|t| t["id"] == id).cloned().expect("listed");
    assert_eq!((row["title"].as_str(), row["status"].as_str(), row["project_name"].as_str()), (Some("Phone task"), Some("ready"), Some("Shop")));
    assert!(!list.to_string().contains(&path) && !list.to_string().contains("the spec"), "{list}");
    // An agent-filed task waits in the inbox; the phone's approve moves it to ready.
    let inbox = r
        .daemon
        .task_rpc("task.add", &json!({"project": "p1", "title": "Agent task", "spec": "agent spec", "session_id": "c1"}))
        .unwrap();
    let aid = inbox["id"].as_str().unwrap().to_string();
    assert_eq!(on_board(&r.daemon, &aid).unwrap()["status"], "inbox");
    let approved = r.ask_write(json!({"type": "task_approve", "task": aid})).await;
    assert_eq!(approved["result"], "ok", "{approved}");
    assert_eq!(on_board(&r.daemon, &aid).unwrap()["status"], "ready");
    // A task nothing knows is said so, and the audit log remembers both verbs without the spec.
    assert_eq!(code(&r.ask_write(json!({"type": "task_approve", "task": "k-99"})).await), Some("bad_request"));
    assert_eq!(code(&r.ask_write(json!({"type": "task_add", "cid": "t2", "project": "nobody", "title": "x", "spec": "y"})).await), Some("bad_request"));
    let audit = r.daemon.mobile.audit_entries(50).to_string();
    assert!(audit.contains("task_add") && audit.contains("task_approve"), "{audit}");
    assert!(!audit.contains("the spec"), "{audit}");
    let _ = std::fs::remove_dir_all(path);
}

#[tokio::test]
async fn a_read_only_phone_reads_the_board_but_files_and_approves_nothing() {
    let mut r = rig();
    let path = folder("readonly");
    set_launch(&r.daemon, &path);
    // Listing is a read: allowed.
    let list = r.ask(Permission::Read, json!({"type": "tasks"})).await;
    assert_eq!(list["type"], "tasks", "{list}");
    for req in [
        json!({"type": "task_add", "cid": "t1", "project": "p1", "title": "x", "spec": "y"}),
        json!({"type": "task_approve", "task": "k-1"}),
    ] {
        assert_eq!(code(&r.ask(Permission::Read, req.clone()).await), Some("read_only"), "{req}");
    }
    assert_eq!(r.daemon.task_rpc("task.list", &json!({})).unwrap(), json!([]), "nothing was filed");
    let _ = std::fs::remove_dir_all(path);
}
