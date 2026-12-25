//! Public discovery and snapshot boundaries, exercised across real processes.
use serde_json::{json, Value};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
fn rpc(root: &Path, method: &str, params: Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_frg"))
        .arg("--mcp")
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
    )
    .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"].take()
}
#[test]
fn only_explore_is_advertised_by_default() {
    let dir = tempfile::tempdir().unwrap();
    for full in [false, true] {
        let listing = rpc(dir.path(), "tools/list", json!({"include_all":full}));
        let names: Vec<_> = listing["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["name"].as_str())
            .filter(|n| n.starts_with("frg_code_"))
            .collect();
        assert!(names.contains(&"frg_code_explore"));
        assert_eq!(names.contains(&"frg_code_duplicates"), full);
        assert_eq!(names.len(), if full { 7 } else { 1 });
    }
}
#[test]
#[ignore = "requires FORGE_CQL_HOST pointing to an isolated Ferrosa with agent_memory"]
fn publish_and_replace_snapshot() {
    assert!(std::env::var("FORGE_CQL_HOST").is_ok());
    let dir = tempfile::tempdir().unwrap();
    let run = |name: &str, args: Value| {
        let result = rpc(
            dir.path(),
            "tools/call",
            json!({"name":format!("frg_code_{name}"),"arguments":args}),
        );
        assert_ne!(result["isError"], true, "{result}");
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    assert_eq!(run("explore", json!({}))["indexed"], false);
    let source = dir.path().join("lib.rs");
    std::fs::write(
        &source,
        "fn entry(){work();} fn work(){leaf();} fn leaf(){}",
    )
    .unwrap();
    let initial = run("index", json!({"confirm":true}));
    assert_eq!(initial["reparsed"], 1);
    let unchanged = run("index", json!({"confirm":true}));
    assert_eq!(unchanged["reparsed"], 0);
    assert_eq!(unchanged["reused"], true);
    let args = json!({"symbol":"entry","target":"leaf"});
    let first = run("path", args.clone());
    assert_eq!(first["result"]["path"].as_array().unwrap().len(), 2);
    let compact = run("explore", json!({"symbol":"work","sites_only":true}));
    assert_eq!(compact["snapshot"], first["snapshot"]);
    assert_eq!(compact["candidate_lines"]["lib.rs"], json!([1]));
    assert_eq!(compact["partial"], false);
    std::fs::write(&source, "fn entry(){} fn leaf(){}").unwrap();
    run("index", json!({"confirm":true}));
    let second = run("path", args);
    assert_ne!(first["snapshot"], second["snapshot"]);
    assert!(second["result"]["path"].is_null());
    std::fs::write(
        &source,
        "fn start(){a::work();} mod a {pub fn work(){left();}} mod b {pub fn work(){right();}}",
    )
    .unwrap();
    run("index", json!({"confirm":true}));
    assert_eq!(run("explore", json!({"symbol":"work"}))["ambiguous"], true);
    assert_eq!(
        run("callees", json!({"symbol":"b::work"}))["result"]["sites"][0]["symbol"],
        "right"
    );
    assert!(run("path", json!({"symbol":"start","target":"right"}))["result"]["path"].is_null());
    assert_eq!(
        run("path", json!({"symbol":"start","target":"left"}))["result"]["path"][0]["qualified"],
        "a::work"
    );
}

fn git(root: &std::path::Path, args: &[&str]) {
    let result = Command::new("git")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@localhost",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}
fn linked(root: &std::path::Path) {
    git(root, &["init", "-q", "-b", "main"]);
    std::fs::write(
        root.join("src.rs"),
        "fn entry(){old();} fn old(){} fn unchanged(){}",
    )
    .unwrap();
    git(root, &["add", "src.rs"]);
    git(root, &["commit", "-qm", "baseline"]);
    git(root, &["worktree", "add", "-qb", "topic", "../topic"]);
}
fn status(root: &std::path::Path) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_frg"))
        .arg("worktrees")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn report_shows_overlap_and_never_prunes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("main");
    std::fs::create_dir(&root).unwrap();
    linked(&root);
    let topic = dir.path().join("topic");
    for path in [&root, &topic] {
        std::fs::write(path.join("src.rs"), "fn entry(){}").unwrap();
    }
    git(&root, &["worktree", "lock", "../topic"]);
    let out = status(&root);
    assert_eq!(out["worktrees"][0]["overlap_count"], 1);
    assert_eq!(out["worktrees"][1]["locked"], true);
    assert_eq!(out["worktrees"][1]["dirty"], 1);
    assert_eq!(out["worktrees"][1]["merged"], true);
    assert!(topic.join("src.rs").exists());
}

#[test]
#[ignore = "requires isolated Ferrosa FORGE_CQL_HOST"]
fn linked_checkouts_share_symbols_without_leaking_deletions() {
    assert!(std::env::var("FORGE_CQL_HOST").is_ok());
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("main");
    std::fs::create_dir(&root).unwrap();
    linked(&root);
    let topic = dir.path().join("topic");
    let call = |where_: &std::path::Path, name: &str, args: Value| {
        let res = rpc(
            where_,
            "tools/call",
            json!({"name":format!("frg_code_{name}"),"arguments":args}),
        );
        assert_ne!(res["isError"], true, "{res}");
        serde_json::from_str::<Value>(res["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let publish = |p: &std::path::Path| call(p, "index", json!({"confirm":true}));
    let count = |p: &std::path::Path, s: &str| {
        call(p, "explore", json!({"symbol":s}))["result"]["definition_count"].clone()
    };
    let first = publish(&root);
    let second = publish(&topic);
    assert_eq!(second["written_symbols"], 0, "{second}");
    assert_eq!(second["base"]["snapshot"], first["snapshot"]);
    std::fs::write(
        topic.join("src.rs"),
        "fn entry(){new();} fn new(){} fn unchanged(){}",
    )
    .unwrap();
    let changed = publish(&topic);
    assert_eq!(changed["written_symbols"], 3);
    assert_eq!(count(&topic, "unchanged"), 1);
    assert_eq!(count(&topic, "old"), 0);
    assert_eq!(count(&topic, "new"), 1);
    assert_eq!(count(&root, "old"), 1);
    assert_eq!(count(&root, "new"), 0);
    std::fs::write(root.join("src.rs"), "fn other(){}").unwrap();
    publish(&root);
    assert_eq!(count(&topic, "unchanged"), 1);
    std::fs::remove_file(topic.join("src.rs")).unwrap();
    assert_eq!(publish(&topic)["symbols"], 0);
    assert_eq!(publish(&topic)["reused"], true);
    assert_eq!(count(&topic, "unchanged"), 0);
    assert_eq!(count(&root, "other"), 1);
}
