use super::rank::rank_on;
use super::*;

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("kelpie-search-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn paths(hits: &[QuickOpenHit]) -> Vec<&str> {
    hits.iter().map(|h| h.path.as_str()).collect()
}

#[test]
fn index_lists_folders_with_a_trailing_slash() {
    let root = scratch("dirs");
    std::fs::create_dir_all(root.join("src/ui")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("src/ui/panel.rs"), "x").unwrap();
    std::fs::write(root.join("README.md"), "x").unwrap();
    let mut index = walk_index(&root, true);
    index.sort();
    assert_eq!(index, ["README.md", "docs/", "src/", "src/ui/", "src/ui/panel.rs"]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn folders_are_found_only_when_asked_for() {
    let files: Vec<String> = ["src/", "src/ui/", "src/ui/panel.rs", "docs/", "docs/ui-guide.md"].map(String::from).to_vec();
    let with = rank(&files, "ui", 10, true);
    assert!(paths(&with).contains(&"src/ui/"));
    assert!(with.iter().find(|h| h.path == "src/ui/").unwrap().is_dir);
    assert!(!with.iter().find(|h| h.path == "src/ui/panel.rs").unwrap().is_dir);
    let without = rank(&files, "ui", 10, false);
    assert!(without.iter().all(|h| !h.path.ends_with('/') && !h.is_dir));
    // No query: the first entries, still without folders unless asked.
    assert_eq!(paths(&rank(&files, "", 10, false)), ["src/ui/panel.rs", "docs/ui-guide.md"]);
    assert_eq!(rank(&files, "", 2, true).len(), 2);
}

#[test]
fn a_folder_name_beats_a_deep_file_that_merely_contains_it() {
    let files: Vec<String> = ["app/src/components/", "app/src/components/right-panel.tsx", "src-tauri/src/search.rs"].map(String::from).to_vec();
    let hits = rank(&files, "components", 5, true);
    assert_eq!(hits[0].path, "app/src/components/");
    assert!(!hits[0].indices.is_empty());
}

#[test]
fn the_filename_bonus_ranks_a_name_match_above_a_scattered_path_match() {
    let files: Vec<String> = ["domain/model/x.rs", "src/main.rs", "mail/arch/index.rs"].map(String::from).to_vec();
    assert_eq!(rank(&files, "main", 3, false)[0].path, "src/main.rs");
}

/// A big index is scored by several workers: the result must not depend on how many.
#[test]
fn the_result_does_not_depend_on_the_number_of_workers() {
    let files: Vec<String> = (0..20_000).map(|i| format!("pkg-{}/src/mod-{}/file-{}.ts{}", i % 37, i % 101, i, if i % 50 == 0 { "/" } else { "" })).collect();
    for query in ["file", "pkg-3 mod-1", "src/file-19", "ts", "zzz"] {
        for dirs in [true, false] {
            let one = rank_on(&files, query, 50, dirs, 1);
            for workers in [2, 3, 8] {
                let many = rank_on(&files, query, 50, dirs, workers);
                assert_eq!(one.iter().map(|h| (&h.path, h.score)).collect::<Vec<_>>(), many.iter().map(|h| (&h.path, h.score)).collect::<Vec<_>>(), "{query:?} dirs={dirs} workers={workers}");
            }
        }
    }
}

#[test]
fn remote_file_lists_gain_their_parent_folders_once() {
    let files: Vec<String> = ["a/b/c.txt", "a/b/d.txt", "a/e.txt", "top.txt"].map(String::from).to_vec();
    let mut all = with_parent_dirs(files);
    all.sort();
    assert_eq!(all, ["a/", "a/b/", "a/b/c.txt", "a/b/d.txt", "a/e.txt", "top.txt"]);
}

/// Fuzzy search on a big tree: `KELPIE_BENCH_TREE=<dir>` names an empty scratch folder to fill
/// with 50 000 files (left in place for the caller to delete).
/// `cargo test --release -p kelpie fuzzy_p95 -- --ignored --nocapture`
#[test]
#[ignore]
fn fuzzy_p95_on_fifty_thousand_files() {
    let root = std::path::PathBuf::from(std::env::var("KELPIE_BENCH_TREE").expect("KELPIE_BENCH_TREE"));
    let mut made = 0;
    'fill: for a in 0..25 {
        for b in 0..20 {
            let dir = root.join(format!("module-{a}")).join(format!("component-{b}")).join("src");
            std::fs::create_dir_all(&dir).unwrap();
            for c in 0..100 {
                std::fs::write(dir.join(format!("file-{c}-{}.ts", ["view", "store", "util", "model"][c % 4])), "x").unwrap();
                made += 1;
                if made == 50_000 {
                    break 'fill;
                }
            }
        }
    }
    assert_eq!(made, 50_000);
    let started = std::time::Instant::now();
    let index = walk_index(&root, true);
    println!("index of {} entries built in {:?}", index.len(), started.elapsed());
    let queries = ["file", "view", "mod12 comp store", "src/file-7", "component-19 util", "zzz", "m3c4", "model 99", "ts", "module-24/component"];
    let mut times = Vec::new();
    for round in 0..20 {
        for q in queries {
            let t = std::time::Instant::now();
            let hits = rank(&index, q, 50, true);
            times.push(t.elapsed().as_secs_f64() * 1000.0);
            if round == 0 {
                println!("{q:?}: {} hits", hits.len());
            }
        }
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p95 = times[times.len() * 95 / 100];
    println!("fuzzy over {} entries: p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms", index.len(), times[times.len() / 2], p95, times[times.len() - 1]);
    // An unoptimised build is an order of magnitude slower: only the shipped one is held to the budget.
    if cfg!(debug_assertions) {
        println!("debug build: p95 not asserted");
    } else {
        assert!(p95 <= 30.0, "p95 {p95:.1} ms");
    }
}

fn write(root: &std::path::Path, rel: &str) {
    let full = root.join(rel);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, "x").unwrap();
}

fn fixture(name: &str) -> std::path::PathBuf {
    let root = scratch(name);
    std::fs::create_dir_all(root.join("content/items/261208-x/output/listen")).unwrap();
    write(&root, "src/parser.rs");
    write(&root, "content/items/261208-x/output/listen/ep1.mp3");
    root
}

#[test]
fn resolve_order_abs_cwd_root_suffix_and_never_outside() {
    let root = fixture("order");
    let root_s = root.to_string_lossy().replace('\\', "/");
    let index = FileIndex::default();
    let abs_dir = format!("{root_s}/content/items/261208-x/output/listen");
    let out = resolve_local(&index, &root_s, Some(&format!("{root_s}/src")), &[
        abs_dir.clone(),                 // absolute inside the project
        "parser.rs".into(),              // under cwd first
        "content/items/261208-x".into(), // under the root
        "output/listen".into(),          // suffix in the index (and on disk through the root? no: only via cwd or root)
    ]);
    assert_eq!(out[0], Some(Resolved { rel: "content/items/261208-x/output/listen".into(), is_dir: true }), "absolute inside");
    assert_eq!(out[1], Some(Resolved { rel: "src/parser.rs".into(), is_dir: false }), "cwd first: parser.rs is in src, not the root");
    assert_eq!(out[2], Some(Resolved { rel: "content/items/261208-x".into(), is_dir: true }), "root join");
    // `output/listen` exists neither at the root nor in src: the index suffix finds it.
    assert_eq!(out[3], Some(Resolved { rel: "content/items/261208-x/output/listen".into(), is_dir: true }), "index suffix");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resolve_refuses_outside_and_dotdot_and_strips_line_numbers() {
    let root = fixture("refuse");
    let root_s = root.to_string_lossy().replace('\\', "/");
    let index = FileIndex::default();
    let out = resolve_local(&index, &root_s, None, &[
        "../outside".into(),
        "src/../../etc/passwd".into(),
        "src/parser.rs:42".into(),
        "src/parser.rs:42:7".into(),
        "\"src/parser.rs\"".into(),
        "`src/parser.rs`".into(),
        "./src/parser.rs".into(),
    ]);
    assert_eq!(out[0], None, ".. leaves the project");
    assert_eq!(out[1], None, "embedded .. leaves the project");
    assert_eq!(out[2], Some(Resolved { rel: "src/parser.rs".into(), is_dir: false }), ":line stripped");
    assert_eq!(out[3], Some(Resolved { rel: "src/parser.rs".into(), is_dir: false }), ":line:col stripped");
    assert_eq!(out[4].as_ref().map(|r| r.rel.as_str()), Some("src/parser.rs"), "quotes stripped");
    assert_eq!(out[5].as_ref().map(|r| r.rel.as_str()), Some("src/parser.rs"), "backticks stripped");
    assert_eq!(out[6].as_ref().map(|r| r.rel.as_str()), Some("src/parser.rs"), "./ stripped");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resolve_finds_git_ignored_folders_by_stat_and_windows_backslashes() {
    let root = fixture("ignored");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".gitignore"), "output/\n").unwrap();
    std::fs::create_dir_all(root.join("output/build")).unwrap();
    let root_s = root.to_string_lossy().replace('\\', "/");
    let index = FileIndex::default();
    // `output/` is git-ignored: not in the index, but the stat steps reach it.
    let files = walk_index(&root, true);
    assert!(!files.iter().any(|p| p.starts_with("output")), "ignored folders stay out of the index: {files:?}");
    let backslashed = "output\\build".to_string();
    let out = resolve_local(&index, &root_s, None, &["output/build".into(), backslashed, "output/build/".into()]);
    assert_eq!(out[0], Some(Resolved { rel: "output/build".into(), is_dir: true }), "ignored dir by stat");
    assert_eq!(out[1].as_ref().map(|r| r.rel.as_str()), Some("output/build"), "backslashes as separators");
    assert_eq!(out[2].as_ref().map(|r| r.rel.as_str()), Some("output/build"), "trailing separator off");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn suffix_match_unique_or_ambiguous() {
    let index: Vec<String> = ["a/x/", "a/x/deep/", "b/x/", "a/x/file.rs", "top.rs"].map(String::from).to_vec();
    assert_eq!(suffix_match(&index, "x"), None, "two folders of the name: ambiguous");
    assert_eq!(suffix_match(&index, "deep"), Some(Resolved { rel: "a/x/deep".into(), is_dir: true }), "one match");
    assert_eq!(suffix_match(&index, "x/deep"), Some(Resolved { rel: "a/x/deep".into(), is_dir: true }));
    assert_eq!(suffix_match(&index, "file.rs"), Some(Resolved { rel: "a/x/file.rs".into(), is_dir: false }));
    assert_eq!(suffix_match(&index, "gone"), None);
}

#[test]
fn resolve_never_guesses_between_files_of_the_same_name() {
    let root = scratch("same-name");
    // The first is the shortest path: it used to win over the one the agent meant.
    let pisa = "content/items/261223-hist-pisa/output/thumb-1.png";
    let earth = "content/items/261223-if-backward-earth/package/thumb-1.png";
    write(&root, pisa);
    write(&root, earth);
    let root_s = root.to_string_lossy().replace('\\', "/");
    let index = FileIndex::default();
    let ask = |cwd: Option<&str>, c: &str| resolve_local(&index, &root_s, cwd, &[c.to_string()]).remove(0).map(|r| r.rel);
    assert_eq!(ask(None, "thumb-1.png"), None, "a bare name shared by two folders is ambiguous");
    assert_eq!(ask(None, "261223-if-backward-earth/package/thumb-1.png").as_deref(), Some(earth), "enough of the path names one");
    assert_eq!(ask(None, &format!("{root_s}/{earth}")).as_deref(), Some(earth), "the full path");
    let cwd = format!("{root_s}/content/items/261223-if-backward-earth/package");
    assert_eq!(ask(Some(&cwd), "thumb-1.png").as_deref(), Some(earth), "the session's folder decides");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_index_skips_venvs_node_modules_and_pycache() {
    let root = scratch("noise");
    write(&root, "src/main.rs");
    write(&root, "node_modules/pkg/index.js");
    write(&root, "pkg/__pycache__/mod.pyc");
    write(&root, ".venv/pyvenv.cfg");
    write(&root, ".venv/lib/python/site.py");
    write(&root, ".cache/vi-venv/pyvenv.cfg");
    write(&root, ".cache/vi-venv/lib/x.py");
    let files = walk_index(&root, true);
    assert!(files.iter().any(|p| p == "src/main.rs"), "{files:?}");
    for noise in ["node_modules", "__pycache__", ".venv", "vi-venv"] {
        assert!(!files.iter().any(|p| p.contains(noise)), "{noise} stays out of the index: {files:?}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_segment_bonus_ranks_a_path_query_like_a_path() {
    let files: Vec<String> = [
        "content/items/261208-ram-ai-gia-laptop-en/output/listen/",
        "content/items/261208-ram-ai-gia-laptop-en/output/listen/ep1.mp3",
        "content/items/261208-ram-ai-gia-laptop/output/listen/",
        "src/items/listen.rs",
        "x/listen",
    ].map(String::from).to_vec();
    let hits = rank(&files, "items/261208/listen", 10, true);
    // Segments in order, the last in the last segment: both deep `output/listen` folders beat the
    // paths that merely scatter the query's letters, whichever of the two ties first.
    assert!(hits[0].path.ends_with("output/listen/"), "segments in order, the last in the last segment: {hits:?}");
    assert!(hits[1].path.ends_with("output/listen/"), "{hits:?}");
    // A file inside such a folder matches the letters, but its last segment is not `listen`: no path bonus.
    assert!(hits.iter().position(|h| h.path.ends_with("ep1.mp3")).unwrap() > 1, "{hits:?}");
    // A folder-only query (trailing slash) lists no files.
    let dirs_only = rank(&files, "output/listen/", 10, true);
    assert!(dirs_only.iter().all(|h| h.is_dir), "{dirs_only:?}");
    assert!(dirs_only.iter().any(|h| h.path == "content/items/261208-ram-ai-gia-laptop-en/output/listen/"));
    // Folders after files at an otherwise equal score.
    let flat: Vec<String> = ["util/", "util.rs", "src/util.rs"].map(String::from).to_vec();
    let ranked = rank(&flat, "util", 10, true);
    assert!(ranked[0].path.ends_with("util.rs"), "a file before the folder: {ranked:?}");
}

#[test]
fn clean_candidate_shapes() {
    assert_eq!(clean_candidate("src/a.rs:12"), Some("src/a.rs".into()));
    assert_eq!(clean_candidate("src/a.rs:12:3"), Some("src/a.rs".into()));
    assert_eq!(clean_candidate("`src/a.rs`"), Some("src/a.rs".into()));
    assert_eq!(clean_candidate("./src/a.rs"), Some("src/a.rs".into()));
    assert_eq!(clean_candidate("a/b/"), Some("a/b".into()));
    assert_eq!(clean_candidate("D:/x/y"), Some("D:/x/y".into()), "a drive keeps its colon");
    assert_eq!(clean_candidate(""), None);
}

#[test]
fn rank_normalizes_windows_backslashes_quotes_and_line_numbers() {
    let files: Vec<String> = [
        "content/items/261215-pilot-castle-warm/output/hedingham-no-chimney.en.mp4",
        "content/items/261214-old-castle/output/hedingham-no-chimney.en.mp4",
        "src/main.rs",
    ]
    .map(String::from)
    .to_vec();
    let hits = rank(
        &files,
        "\"content\\items\\261215-pilot-castle-warm\\output\\hedingham-no-chimney.en.mp4\"",
        10,
        false,
    );
    assert_eq!(
        hits[0].path,
        "content/items/261215-pilot-castle-warm/output/hedingham-no-chimney.en.mp4"
    );
    let with_line = rank(&files, "src\\main.rs:42:5", 10, false);
    assert_eq!(with_line[0].path, "src/main.rs");
}

#[test]
fn walk_index_with_ignored_finds_output_artifacts_while_skipping_noise() {
    let root = scratch("ignored-all");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".gitignore"), "output/\n*.mp4\n").unwrap();
    write(&root, "src/app.ts");
    write(&root, "content/items/261215-pilot/output/hedingham-no-chimney.en.mp4");
    write(&root, "node_modules/pkg/a.js");
    write(&root, "target/debug/build.exe");
    let tracked = walk_index(&root, true);
    assert!(!tracked.iter().any(|p| p.ends_with(".mp4")), "tracked omits ignored mp4: {tracked:?}");
    let all = walk_index(&root, false);
    assert!(
        all.iter().any(|p| p == "content/items/261215-pilot/output/hedingham-no-chimney.en.mp4"),
        "include_ignored finds mp4 artifact: {all:?}"
    );
    assert!(!all.iter().any(|p| p.contains("node_modules")), "noise skipped");
    assert!(!all.iter().any(|p| p.contains("target/debug")), "rust target/debug skipped");
    let index = FileIndex::default();
    let root_s = root.to_string_lossy().replace('\\', "/");
    let resolved = resolve_local(&index, &root_s, None, &["hedingham-no-chimney.en.mp4".into()]);
    assert_eq!(
        resolved[0],
        Some(Resolved { rel: "content/items/261215-pilot/output/hedingham-no-chimney.en.mp4".into(), is_dir: false }),
        "resolve_local falls back to non-noise ignored index"
    );
    let _ = std::fs::remove_dir_all(&root);
}
