use super::*;

#[test]
fn chmod_bits() {
    assert_eq!((chmod_file_mode(0o755, false, Some(0o644), None), chmod_dir_mode(0o755, false, Some(0o700), None)), (0o755, 0o755));
    // x for folders only: folders always get it, files keep their own.
    assert_eq!(chmod_dir_mode(0o644, true, Some(0o700), None), 0o755);
    assert_eq!(chmod_file_mode(0o644, true, Some(0o600), None), 0o644, "a plain file does not become runnable");
    assert_eq!(chmod_file_mode(0o644, true, Some(0o755), None), 0o755, "a script stays runnable");
    assert_eq!(chmod_file_mode(0o750, true, Some(0o700), None), 0o740);
    assert_eq!(chmod_file_mode(0o640, true, None, None), 0o640);
    assert_eq!(chmod_file_mode(0o700, true, Some(0o755), None), 0o700, "x only where the new mode lets read: never 0711");
    assert_eq!(chmod_file_mode(0o640, true, Some(0o755), None), 0o750);
}

#[test]
fn a_recursive_chmod_changes_only_the_bits_the_person_changed_and_never_spreads_special_bits() {
    // On a setgid shared folder (2775) the person only turns on "others: read" (mask 0o004).
    let (mode, mask) = (0o2775 | 0o004, Some(0o004));
    assert_eq!(chmod_dir_mode(mode, false, Some(0o2770), mask), 0o2774, "the folder keeps its setgid, gets o+r");
    assert_eq!(chmod_file_mode(mode, false, Some(0o640), mask), 0o644, "files get o+r and nothing else");
    assert_eq!(chmod_file_mode(mode, true, Some(0o750), mask), 0o754, "a script keeps its x, gets no setgid");
    // Without a mask (all bits): still never setuid / setgid on files.
    assert_eq!(chmod_file_mode(0o4755, false, Some(0o644), None), 0o755);
    assert_eq!(chmod_file_mode(0o755, false, Some(0o4700), None), 0o4755, "a file's own special bit is not removed either");
}

#[test]
fn choices_set_the_policy_for_the_rest() {
    assert_eq!(Choice::Replace.policy(), Policy::Replace);
    assert_eq!(Choice::Discard.policy(), Policy::Skip);
    assert_eq!(Choice::SaveCopy.policy(), Policy::KeepBoth);
}

use crate::files::mem_fs::MemFs;

struct Rig {
    q: Arc<Queue>,
    a: MemFs,
    b: MemFs,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    dir: PathBuf,
}

fn rig(name: &str) -> Rig {
    let dir = std::env::temp_dir().join(format!("kelpie-queue-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let events: Arc<Mutex<Vec<(String, Value)>>> = Default::default();
    let sink = events.clone();
    let emit: Emit = Arc::new(move |e: &str, p: Value| sink.lock().push((e.to_string(), p)));
    let q = Queue::new(dir.clone(), Arc::new(Pool::new(PathBuf::from("kelpied"))), emit);
    let (a, b) = (MemFs::new(), MemFs::new());
    q.test_ends.lock().insert("a".into(), Arc::new(a.clone()));
    q.test_ends.lock().insert("b".into(), Arc::new(b.clone()));
    Rig { q, a, b, events, dir }
}

async fn start(r: &Rig, p: Value) -> String {
    r.q.rpc("xfer.start", &p).await.unwrap()["id"].as_str().unwrap().to_string()
}

async fn until(r: &Rig, id: &str, what: impl Fn(&Job) -> bool) -> Job {
    for _ in 0..400 {
        if let Some(j) = r.q.get(id).filter(|j| what(j)) {
            return j;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out: {:?}", r.q.get(id));
}

fn partial(id: &str, dir: &str, name: &str) -> String {
    format!("{dir}/{}", partial_name(name, &tag(id)))
}

/// The journal is written off the async workers, behind other writes to disk: read it once it says what is expected. Half a minute,
/// because two seconds were not enough on a loaded Windows runner.
async fn journal_until(r: &Rig, ok: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..3000 {
        if let Some(v) = std::fs::read(r.dir.join("transfers.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(|v| ok(v)) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the journal never said so");
}

fn data(n: usize) -> Vec<u8> {        (0..n).map(|i| (i * 7 % 253) as u8).collect()
}

#[tokio::test]
async fn copies_a_folder_between_two_hosts() {
    let r = rig("copy");
    r.a.put("/src/p/one.txt", b"1", 10);
    r.a.put("/src/p/sub/two.bin", &data(3 << 20), 20);
    r.b.mkdir_all("/dst");
    let id = start(&r, json!({"kind": "copy", "src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/src/p"], "dst_dir": "/dst", "conflict": "ask"})).await;
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.state, State::Done, "{j:?}");
    assert_eq!((j.totals.files, j.totals.done_files, j.totals.failed), (2, 2, 0));
    assert_eq!(r.b.read("/dst/p/sub/two.bin").unwrap(), data(3 << 20));
    assert_eq!(r.b.stat("/dst/p/one.txt").await.unwrap().mtime, 10, "times are kept");
    assert!(r.b.paths().iter().all(|p| !p.contains("kelpie-part")));
    assert!(r.events.lock().iter().any(|(e, _)| e == "xfer.updated"));
    let saved = journal_until(&r, |v| v["jobs"][0]["state"] == "done").await;
    assert_eq!(saved["jobs"][0]["state"], "done");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_conflict_waits_for_the_answer_and_keeps_both() {
    let r = rig("ask");
    r.a.put("/src/x.txt", b"new", 10);
    r.b.put("/dst/x.txt", b"old", 5);
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/src/x.txt"], "dst_dir": "/dst"})).await;
    let j = until(&r, &id, |j| !j.questions.is_empty()).await;
    assert_eq!(j.state, State::Waiting);
    assert_eq!(j.questions[0].path, "/dst/x.txt");
    r.q.rpc("xfer.answer", &json!({"id": id, "choice": "keep_both"})).await.unwrap();
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.state, State::Done);
    assert_eq!(r.b.read("/dst/x.txt").unwrap(), b"old", "never overwritten unasked");
    assert_eq!(r.b.read("/dst/x (2).txt").unwrap(), b"new");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn apply_to_all_answers_the_rest_of_the_job_only() {
    let r = rig("all");
    for n in ["a", "b", "c"] {
        r.a.put(&format!("/src/d/{n}"), b"new", 10);
        r.b.put(&format!("/dst/d/{n}"), b"old", 5);
    }
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/src/d"], "dst_dir": "/dst"})).await;
    until(&r, &id, |j| !j.questions.is_empty()).await;
    r.q.rpc("xfer.answer", &json!({"id": id, "choice": "replace", "all": true})).await.unwrap();
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!((j.state, j.conflict), (State::Done, Policy::Replace));
    for n in ["a", "b", "c"] {
        assert_eq!(r.b.read(&format!("/dst/d/{n}")).unwrap(), b"new", "{n}");
    }
    // A new job starts with its own policy again.
    r.a.put("/src/e", b"new", 10);
    r.b.put("/dst/e", b"old", 5);
    let id2 = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/src/e"], "dst_dir": "/dst"})).await;
    until(&r, &id2, |j| !j.questions.is_empty()).await;
    r.q.rpc("xfer.control", &json!({"id": id2, "action": "cancel"})).await.unwrap();
    until(&r, &id2, |j| j.state == State::Cancelled).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_dropped_connection_is_retried_and_resumes_from_the_partial() {
    let r = rig("retry");
    let all = data(2 << 20);
    r.a.put("/src/big.bin", &all, 10);
    r.b.mkdir_all("/dst");
    r.a.fail_reads_after(Some(1 << 20));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/src/big.bin"], "dst_dir": "/dst", "conflict": "replace"})).await;
    let j = until(&r, &id, |j| j.state == State::Reconnecting).await;
    assert_eq!(j.attempt, 1);
    assert!(r.b.exists(&partial(&id, "/dst", "big.bin")), "kept for the resume");
    r.a.fail_reads_after(None);
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.state, State::Done, "{j:?}");
    assert_eq!(r.b.read("/dst/big.bin").unwrap(), all);
    assert!(j.partials.is_empty());
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn cancel_removes_the_partial() {
    let r = rig("cancel");
    r.a.put("/src/big.bin", &data(1 << 20), 10);
    r.b.mkdir_all("/dst");
    r.a.fail_reads_after(Some(300_000));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/src/big.bin"], "dst_dir": "/dst"})).await;
    until(&r, &id, |j| j.state == State::Reconnecting).await;
    r.q.rpc("xfer.control", &json!({"id": id, "action": "cancel"})).await.unwrap();
    until(&r, &id, |j| j.state == State::Cancelled).await;
    for _ in 0..100 {
        if !r.b.exists(&partial(&id, "/dst", "big.bin")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!r.b.exists(&partial(&id, "/dst", "big.bin")));
    assert!(!r.b.exists("/dst/big.bin"));
    until(&r, &id, |j| j.partials.is_empty()).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_cancelled_partial_leaves_the_journal_only_once_it_is_gone() {
    let r = rig("cancelkeep");
    r.a.put("/src/big.bin", &data(1 << 20), 10);
    r.b.mkdir_all("/dst");
    r.a.fail_reads_after(Some(300_000));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/src/big.bin"], "dst_dir": "/dst"})).await;
    until(&r, &id, |j| j.state == State::Reconnecting).await;
    let p = partial(&id, "/dst", "big.bin");
    // The second host still holds the file (a Windows server and a copier that did not stop).
    r.b.refuse_remove(&p, true);
    r.q.rpc("xfer.control", &json!({"id": id, "action": "cancel"})).await.unwrap();
    until(&r, &id, |j| j.state == State::Cancelled).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(r.b.exists(&p));
    assert!(r.q.get(&id).unwrap().partials.contains_key(&p), "kept in the journal for a later try");
    // Clearing the job tries again.
    r.b.refuse_remove(&p, false);
    r.q.rpc("xfer.control", &json!({"id": id, "action": "clear"})).await.unwrap();
    for _ in 0..100 {
        if !r.b.exists(&p) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!r.b.exists(&p));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_stop_the_first_host_could_not_confirm_is_said_on_the_job() {
    let r = rig("unstopped");
    let id = r.q.queue_for_test();
    let live = Live::default();
    live.stale_pids.lock().push(4242);
    r.q.finish_stopped(&id, Outcome::Cancelled, &live);
    let j = r.q.get(&id).unwrap();
    assert_eq!(j.state, State::Cancelled);
    assert!(j.error.as_deref().unwrap_or_default().contains("could not be confirmed stopped (process 4242)"), "{j:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn deletes_a_folder_children_first_and_never_follows_links() {
    let r = rig("delete");
    r.a.put("/srv/old/a.txt", b"a", 1);
    r.a.put("/srv/old/sub/b.txt", b"b", 1);
    r.a.put("/keep/k.txt", b"k", 1);
    r.a.link("/srv/old/to-keep", "/keep");
    let id = start(&r, json!({"kind": "delete", "src": {"dest": "a"}, "items": ["/srv/old"]})).await;
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.state, State::Done, "{j:?}");
    assert!(!r.a.exists("/srv/old"));
    assert_eq!(r.a.read("/keep/k.txt").unwrap(), b"k", "a link's target is never touched");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_restart_loads_unfinished_jobs_as_interrupted_and_a_bad_journal_is_kept() {
    let r = rig("restart");
    r.a.put("/src/x", b"x", 1);
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/src/x"], "dst_dir": "/nowhere", "conflict": "replace"})).await;
    until(&r, &id, |j| j.state.finished()).await;
    // As if the daemon stopped while it ran.
    let mut saved = journal_until(&r, |v| v["jobs"][0]["finished"].is_number()).await;
    saved["jobs"][0]["state"] = json!("running");
    std::fs::write(r.dir.join("transfers.json"), serde_json::to_vec(&saved).unwrap()).unwrap();
    let again = Queue::new(r.dir.clone(), Arc::new(Pool::new(PathBuf::from("kelpied"))), Arc::new(|_: &str, _: Value| {}));
    assert_eq!(again.get(&id).unwrap().state, State::Interrupted);
    std::fs::write(r.dir.join("transfers.json"), b"{broken").unwrap();
    // Its previous version is whole (a power cut damages only the file being replaced): the jobs come back.
    let restored = Queue::new(r.dir.clone(), Arc::new(Pool::new(PathBuf::from("kelpied"))), Arc::new(|_: &str, _: Value| {}));
    assert!(restored.get(&id).is_some());
    assert!(restored.notice.lock().is_none());
    drop(restored);
    std::fs::write(r.dir.join("transfers.json"), b"{broken").unwrap();
    std::fs::write(r.dir.join("transfers.json.prev"), b"{broken too").unwrap();
    let fresh = Queue::new(r.dir.clone(), Arc::new(Pool::new(PathBuf::from("kelpied"))), Arc::new(|_: &str, _: Value| {}));
    assert!(fresh.jobs.lock().is_empty());
    assert!(fresh.notice.lock().is_some());
    assert!(std::fs::read_dir(&r.dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("damaged")));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn refuses_jobs_it_cannot_run() {
    let r = rig("refuse");
    for bad in [
        json!({"src": {}, "dst": {}, "items": ["/x"], "dst_dir": "/y"}),
        json!({"src": {"dest": "a"}, "dst": {}, "items": [], "dst_dir": "/y"}),
        json!({"src": {"dest": "-oProxyCommand=x"}, "dst": {}, "items": ["/x"], "dst_dir": "C:\\y"}),
        json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["relative"], "dst_dir": "/y"}),
        json!({"kind": "delete", "src": {}, "items": ["C:\\x"]}),
        json!({"kind": "chmod", "src": {"dest": "a"}, "items": ["/x"]}),
        // A whole drive of a Windows host.
        json!({"kind": "delete", "src": {"dest": "a"}, "items": ["/C:"]}),
        json!({"kind": "delete", "src": {"dest": "a"}, "items": ["/C:/"]}),
        json!({"kind": "chmod", "src": {"dest": "a"}, "items": ["/d:"], "mode": 0o755}),
        json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/C:"], "dst_dir": "/y"}),
    ] {
        assert!(r.q.rpc("xfer.start", &bad).await.is_err(), "{bad}");
    }
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn two_files_for_one_target_never_share_a_partial() {
    // Same name from two folders in one job, and a second job to the same folder.
    let r = rig("claims");
    let (one, two) = (data(3 << 20), (0..3 << 20).map(|i| (i % 7) as u8).collect::<Vec<u8>>());
    r.a.put("/x/readme.md", &one, 10);
    r.a.put("/y/readme.md", &two, 20);
    r.b.mkdir_all("/dst");
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/x/readme.md", "/y/readme.md"], "dst_dir": "/dst"})).await;
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!((j.state, j.totals.done_files), (State::Done, 2), "{j:?}");
    let got = [r.b.read("/dst/readme.md").unwrap(), r.b.read("/dst/readme (2).md").unwrap()];
    assert!(got.contains(&one) && got.contains(&two), "each target holds one whole source");
    // Two jobs at once to one folder, replacing: the result is one source, whole.
    r.b.remove_file("/dst/readme.md").await.unwrap();
    let first = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/x/readme.md"], "dst_dir": "/dst", "conflict": "replace"})).await;
    let second = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/y/readme.md"], "dst_dir": "/dst", "conflict": "replace"})).await;
    until(&r, &first, |j| j.state.finished()).await;
    until(&r, &second, |j| j.state.finished()).await;
    let end = r.b.read("/dst/readme.md").unwrap();
    assert!(end == one || end == two, "never a mix of the two");
    assert!(r.b.paths().iter().all(|p| !p.contains("kelpie-part")), "{:?}", r.b.paths());
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn the_retry_window_runs_from_the_drop() {
    let t0 = Instant::now();
    let mut r = Retry::default();
    // A drop long after the job started still retries; the waits grow.
    assert_eq!(r.on_drop(t0 + Duration::from_secs(3600), false), Some(2));
    assert_eq!(r.on_drop(t0 + Duration::from_secs(3610), false), Some(5));
    // An attempt that wrote something starts the count again.
    assert_eq!(r.on_drop(t0 + Duration::from_secs(3700), true), Some(2));
    assert_eq!(r.attempt, 1);
    // Five minutes after the first drop without progress, it gives up.
    assert_eq!(r.on_drop(t0 + Duration::from_secs(3700) + RETRY_FOR, false), None);
}

#[tokio::test]
async fn a_connection_lost_while_listing_is_retried_not_done() {
    let r = rig("walkdrop");
    for d in 0..6 {
        r.a.put(&format!("/t/d{d}/f.txt"), b"x", 1);
    }
    r.b.mkdir_all("/dst");
    r.a.fail_lists_after(Some(2));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/t"], "dst_dir": "/dst", "conflict": "replace"})).await;
    let j = until(&r, &id, |j| j.state == State::Reconnecting || j.state.finished()).await;
    assert_eq!(j.state, State::Reconnecting, "never done with folders left out");
    r.a.fail_lists_after(None);
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!((j.state, j.totals.done_files), (State::Done, 6), "{j:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_failure_releases_files_waiting_on_a_question() {
    let r = rig("release");
    r.a.put("/s/a-asks.txt", b"new", 10);
    r.a.put("/s/b-big.bin", &data(1 << 20), 10);
    r.b.put("/dst/s/a-asks.txt", b"old", 5);
    // The first file waits on its question; the second loses the connection.
    r.a.fail_reads_after(Some(100_000));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s"], "dst_dir": "/dst"})).await;
    let j = until(&r, &id, |j| j.state == State::Reconnecting || j.state.finished()).await;
    // Without the release this waits for an answer with a dead connection.
    assert_eq!(j.state, State::Reconnecting, "{j:?}");
    r.q.rpc("xfer.control", &json!({"id": id, "action": "cancel"})).await.unwrap();
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_retry_needs_room_only_for_what_is_still_to_write() {
    let r = rig("room");
    let (one, two) = (data(1 << 20), data(3 << 20));
    r.a.put("/s/one.bin", &one, 10);
    r.a.put("/s/two.bin", &two, 20);
    r.b.mkdir_all("/dst");
    // two.bin loses the connection after 2 MiB.
    r.a.fail_reads_of("/s/two.bin", Some(2 << 20));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s"], "dst_dir": "/dst", "conflict": "replace"})).await;
    until(&r, &id, |j| j.state == State::Reconnecting).await;
    // The retry finds less room than both files need, but enough for what is left of them.
    r.b.set_free(Some(5 << 19));
    r.a.fail_reads_of("/s/two.bin", None);
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.state, State::Done, "{j:?}");
    assert_eq!(r.b.read("/dst/s/two.bin").unwrap(), two);
    assert_eq!(r.b.read("/dst/s/one.bin").unwrap(), one);
    // A file that does not fit still fails the job, keeping its partial for a retry once there is room.
    r.a.put("/t/big.bin", &data(2 << 20), 1);
    r.b.set_free(Some(1 << 20));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/t"], "dst_dir": "/dst"})).await;
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.state, State::Failed);
    assert!(j.error.as_deref().unwrap_or_default().contains("not enough free space"), "{j:?}");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_full_disk_fails_the_files_instead_of_retrying_forever() {
    let r = rig("full");
    r.a.put("/s/a.bin", &data(1 << 20), 1);
    r.a.put("/s/b.bin", &data(1 << 20), 1);
    r.b.mkdir_all("/dst");
    r.b.fail_writes_after(Some(100_000));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s"], "dst_dir": "/dst"})).await;
    let j = until(&r, &id, |j| j.state.finished() || j.state == State::Reconnecting).await;
    assert_eq!(j.state, State::Done, "the host's answer, never a lost connection: {j:?}");
    assert_eq!(j.totals.failed, 2);
    assert!(j.failures[0].error.contains("No space left on device"), "{j:?}");
    assert!(r.b.paths().iter().all(|p| !p.contains("kelpie-part")), "{:?}", r.b.paths());
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_lost_connection_on_one_file_keeps_the_partials_of_the_others() {
    let r = rig("siblings");
    let (one, two) = (data(4 << 20), (0..4 << 20).map(|i| (i % 7) as u8).collect::<Vec<u8>>());
    r.a.put("/s/one.bin", &one, 1);
    r.a.put("/s/two.bin", &two, 1);
    r.b.mkdir_all("/dst");
    // one.bin stops answering after 1 MiB; two.bin then loses the connection.
    r.a.stall_reads_of("/s/one.bin", Some(1 << 20));
    r.a.fail_reads_of("/s/two.bin", Some(3 << 20));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s"], "dst_dir": "/dst"})).await;
    until(&r, &id, |j| j.state == State::Reconnecting).await;
    r.a.stall_reads_of("/s/one.bin", None);
    r.a.fail_reads_of("/s/two.bin", None);
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!((j.state, j.totals.failed), (State::Done, 0), "never \"the source changed\": {j:?}");
    assert_eq!(r.b.read("/dst/s/one.bin").unwrap(), one);
    assert_eq!(r.b.read("/dst/s/two.bin").unwrap(), two);
    assert_eq!(r.a.opened_at("/s/one.bin").last(), Some(&(1 << 20)), "one.bin continued from its partial");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn files_kept_beside_each_other_keep_their_names_across_retries_and_restarts() {
    let r = rig("samename");
    let (one, two) = (data(1 << 20), (0..1 << 20).map(|i| (i % 7) as u8).collect::<Vec<u8>>());
    r.a.put("/x/readme.md", &one, 10);
    r.a.put("/y/readme.md", &two, 20);
    r.b.mkdir_all("/dst");
    r.a.fail_reads_of("/y/readme.md", Some(1 << 19));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/x/readme.md", "/y/readme.md"], "dst_dir": "/dst", "conflict": "replace"})).await;
    until(&r, &id, |j| j.state == State::Reconnecting).await;
    // As if the daemon stopped now and started again.
    r.q.shutdown();
    until(&r, &id, |j| j.state == State::Paused).await;
    journal_until(&r, |v| v["jobs"][0]["state"] == "paused" && v["jobs"][0]["names"]["/y/readme.md"] == "readme (2).md").await;
    let again = Queue::new(r.dir.clone(), Arc::new(Pool::new(PathBuf::from("kelpied"))), Arc::new(|_: &str, _: Value| {}));
    again.test_ends.lock().insert("a".into(), Arc::new(r.a.clone()));
    again.test_ends.lock().insert("b".into(), Arc::new(r.b.clone()));
    r.a.fail_reads_of("/y/readme.md", None);
    again.rpc("xfer.control", &json!({"id": id, "action": "resume"})).await.unwrap();
    let mut tries = 0;
    let j = loop {
        let j = again.get(&id).unwrap();
        tries += 1;
        if j.state.finished() || tries > 400 {
            break j;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(j.state, State::Done, "{j:?}");
    assert_eq!(r.b.read("/dst/readme.md").unwrap(), one, "the first source was not replaced by the second");
    assert_eq!(r.b.read("/dst/readme (2).md").unwrap(), two);
    assert!(!r.b.exists("/dst/readme (3).md"), "{:?}", r.b.paths());
    assert!(r.b.paths().iter().all(|p| !p.contains("kelpie-part")), "{:?}", r.b.paths());
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_cleanup_removes_only_the_jobs_own_hidden_files() {
    let r = rig("owned");
    r.a.put("/s/x", b"x", 1);
    r.b.mkdir_all("/dst");
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s/x"], "dst_dir": "/dst"})).await;
    until(&r, &id, |j| j.state.finished()).await;
    let own = partial(&id, "/dst", "x");
    r.b.put(&own, b"part", 1);
    r.b.put("/dst/important.txt", b"keep", 1);
    {
        let mut jobs = r.q.jobs.lock();
        let j = jobs.iter_mut().find(|j| j.id == id).unwrap();
        j.partials.insert(own.clone(), (1, 1));
        // A damaged or edited journal naming someone else's file.
        j.partials.insert("/dst/important.txt".into(), (1, 1));
    }
    r.q.rpc("xfer.clear_finished", &json!({})).await.unwrap();
    for _ in 0..100 {
        if !r.b.exists(&own) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!r.b.exists(&own));
    assert_eq!(r.b.read("/dst/important.txt").unwrap(), b"keep");
    assert!(owns(&tag(&id), &format!("/dst/.x.{}.kelpie-old.2", tag(&id))));
    assert!(!owns(&tag(&id), "/dst/.x.othertag.kelpie-part"));
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_job_still_copying_beside_a_question_is_running() {
    let r = rig("mixed");
    r.a.put("/s/a.txt", b"new", 10);
    r.b.put("/dst/s/a.txt", b"old", 5);
    r.a.put("/s/b.bin", &data(1 << 20), 10);
    r.a.stall_reads_of("/s/b.bin", Some(1 << 19));
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s"], "dst_dir": "/dst"})).await;
    until(&r, &id, |j| !j.questions.is_empty() && j.state == State::Running).await;
    assert_eq!(r.q.active_count(), 1, "it holds an update while b.bin copies");
    r.q.rpc("xfer.control", &json!({"id": id, "action": "cancel"})).await.unwrap();
    until(&r, &id, |j| j.state == State::Cancelled).await;
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_target_that_keeps_changing_fails_plainly_instead_of_looping() {
    let r = rig("changing");
    r.a.put("/s/log.txt", &data(1000), 10);
    r.b.put("/dst/log.txt", b"live", 5);
    r.b.bump_mtime_on_lstat("/dst/log.txt");
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s/log.txt"], "dst_dir": "/dst", "conflict": "replace"})).await;
    // Every re-check finds it changed: asked each time (a new question each time), then the file fails.
    let mut answered = 0;
    for _ in 0..10 {
        let j = until(&r, &id, |j| j.questions.first().is_some_and(|q| q.id > answered) || j.state.finished()).await;
        if j.state.finished() {
            break;
        }
        assert!(j.questions[0].changed, "a changed target is asked about, never decided by policy");
        answered = j.questions[0].id;
        r.q.rpc("xfer.answer", &json!({"id": id, "choice": "replace", "question": answered})).await.unwrap();
    }
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.totals.failed, 1, "{j:?}");
    assert!(j.failures[0].error.contains("keeps changing"));
    assert_eq!(r.b.read("/dst/log.txt").unwrap(), b"live");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_host_to_host_copy_says_how_it_travelled() {
    let r = rig("route");
    r.a.put("/s/x", b"x", 1);
    r.b.mkdir_all("/dst");
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s/x"], "dst_dir": "/dst", "route": "relay"})).await;
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!((j.route, j.route_used.as_deref(), j.route_reason.as_deref()), (Route::Relay, Some("relay"), Some("you chose to copy through this computer")));
    assert_eq!(r.b.read("/dst/x").unwrap(), b"x");
    assert!(r.q.rpc("xfer.start", &json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s/x"], "dst_dir": "/dst", "route": "teleport"})).await.is_err());
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_missing_target_folder_fails_the_job() {
    let r = rig("nofolder");
    r.a.put("/s/x", b"x", 1);
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s/x"], "dst_dir": "/not/there"})).await;
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.state, State::Failed, "never a job of skips into nowhere");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn names_windows_cannot_hold_and_unicode_names_arrive_on_this_computer() {
    let r = rig("names");
    r.a.put("/s/ünïcødé 日本語.txt", b"u", 1);
    r.a.put("/s/a:b?.txt", b"w", 1);
    let local = r.dir.join("down");
    std::fs::create_dir_all(&local).unwrap();
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {}, "items": ["/s"], "dst_dir": local.to_string_lossy()})).await;
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.state, State::Done, "{j:?}");
    assert_eq!(std::fs::read(local.join("s").join("ünïcødé 日本語.txt")).unwrap(), b"u");
    if cfg!(windows) {
        assert_eq!(std::fs::read(local.join("s").join("a_b_.txt")).unwrap(), b"w");
        assert_eq!(j.renamed, vec![("a:b?.txt".to_string(), "a_b_.txt".to_string())]);
    }
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_delete_on_a_server_whose_listing_follows_links_keeps_the_target() {
    let r = rig("deletefollow");
    let host = MemFs::new().following_links(true);
    r.q.test_ends.lock().insert("f".into(), Arc::new(host.clone()));
    host.put("/srv/old/a.txt", b"a", 1);
    host.put("/keep/k.txt", b"k", 1);
    host.link("/srv/old/to-keep", "/keep");
    let id = start(&r, json!({"kind": "delete", "src": {"dest": "f"}, "items": ["/srv/old"]})).await;
    let j = until(&r, &id, |j| j.state.finished()).await;
    assert_eq!(j.state, State::Done, "{j:?}");
    assert!(!host.exists("/srv/old"));
    assert_eq!(host.read("/keep/k.txt").unwrap(), b"k", "data outside the selection is never touched");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn counts_the_transfers_an_update_waits_for() {
    let r = rig("active");
    assert_eq!(r.q.active_count(), 0);
    r.a.put("/s/x", b"x", 1);
    r.b.put("/dst/x", b"old", 1);
    let id = start(&r, json!({"src": {"dest": "a"}, "dst": {"dest": "b"}, "items": ["/s/x"], "dst_dir": "/dst"})).await;
    until(&r, &id, |j| !j.questions.is_empty() && j.state == State::Waiting).await;
    assert_eq!(r.q.active_count(), 0, "a transfer waiting only on an answer holds no update or hand-over");
    r.q.queue_for_test();
    assert_eq!(r.q.active_count(), 1, "one about to copy does");
    r.q.rpc("xfer.control", &json!({"id": id, "action": "pause"})).await.unwrap();
    until(&r, &id, |j| j.state == State::Paused).await;
    assert_eq!(r.q.active_count(), 1, "a paused one does not");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[tokio::test]
async fn a_job_task_fails_its_job_only_when_it_panics() {
    let r = rig("ending");
    let id = r.q.queue_for_test();
    // The daemon exiting drops unfinished tasks: the job keeps its state and loads as interrupted.
    drop(Ending { q: r.q.clone(), id: id.clone(), normal: false });
    assert_eq!(r.q.get(&id).unwrap().state, State::Queued);
    let (q, id2) = (r.q.clone(), id.clone());
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _ending = Ending { q, id: id2, normal: false };
        panic!("a bug in a transfer task (test)");
    }));
    assert_eq!(r.q.get(&id).unwrap().state, State::Failed, "never left running forever");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn states_that_load_as_interrupted() {
    for s in [State::Queued, State::Scanning, State::Running, State::Waiting, State::Reconnecting] {
        assert!(s.active(), "{s:?}");
    }
    for s in [State::Done, State::Cancelled, State::Failed] {
        assert!(s.finished() && !s.active(), "{s:?}");
    }
    assert!(!State::Paused.active() && !State::Interrupted.active());
}
