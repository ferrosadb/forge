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
        assert_eq!(names.len(), if full { 6 } else { 1 });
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
