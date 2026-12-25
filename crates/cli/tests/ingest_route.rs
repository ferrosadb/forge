use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn preview_uses_workspace_index_without_cql() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("lib.rs"),
        "fn hello() { world() } fn world() {}",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_frg"))
        .args(["ingest", "--dry-run"])
        .arg(root.path())
        .env("FORGE_CQL_HOST", "127.0.0.1:1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["indexer"], "forge_code_v1");
    assert_eq!(report["files"], 1);
    assert_eq!(report["symbols"], 2);
    assert!(report.get("snapshot").is_none());
}

#[test]
fn ignored_build_output_does_not_turn_docs_into_code() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("README.md"), "# Intro\nSome text.").unwrap();
    fs::create_dir(root.path().join("target")).unwrap();
    fs::write(root.path().join("target/generated.rs"), "fn generated() {}").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_frg"))
        .args(["ingest", "--dry-run"])
        .arg(root.path())
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["language"], "markdown");
}

#[test]
fn scoped_write_cannot_silently_publish_to_default_board() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("lib.rs"), "fn hello() {}").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_frg"))
        .args(["ingest", "--tenant", "restricted"])
        .arg(root.path())
        .env("FORGE_CQL_HOST", "127.0.0.1:1")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("entities"));
}
