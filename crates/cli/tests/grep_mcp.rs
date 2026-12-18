//! MCP contract tests for the `grep` tool.
//!
//! These tests exercise the full `frg --mcp` pipeline: spawn the binary,
//! send a JSON-RPC request over stdin, and assert the response shape.

use std::io::Write;
use std::process::{Command, Stdio};

fn send_rpc(request: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_frg"))
        .arg("--mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn frg --mcp");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        stdin.write_all(request.as_bytes()).expect("write request");
        stdin.write_all(b"\n").expect("write newline");
    }
    let output = child.wait_with_output().expect("wait for frg");
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn fixture() -> tempfile::TempDir {
    let td = tempfile::tempdir().expect("tempdir");
    let root = td.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.rs"), "fn alpha() {}\nlet needle = 1;\n").unwrap();
    std::fs::write(root.join("src/b.rs"), "fn beta() {}\n").unwrap();
    td
}

fn json_path(p: &std::path::Path) -> String {
    p.display().to_string().replace('\\', "\\\\")
}

#[test]
fn grep_tool_returns_bounded_matches() {
    let td = fixture();
    let req = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"grep","arguments":{{"pattern":"needle","path":"{}","no_gitignore":true}}}}}}"#,
        json_path(td.path())
    );
    let out = send_rpc(&req);
    // The tool body is JSON-escaped inside the `text` field.
    assert!(out.contains(r#"\"file\":\"src/a.rs\""#), "got: {out}");
    assert!(out.contains(r#"\"line\":2"#), "got: {out}");
    assert!(out.contains(r#"\"total_matches\":1"#), "got: {out}");
    assert!(out.contains(r#""isError":false"#), "got: {out}");
}

#[test]
fn grep_summary_mode_returns_counts_without_lines() {
    let td = fixture();
    let req = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"grep","arguments":{{"pattern":"fn ","path":"{}","summary":true,"no_gitignore":true}}}}}}"#,
        json_path(td.path())
    );
    let out = send_rpc(&req);
    assert!(out.contains(r#"\"files\""#), "got: {out}");
    assert!(out.contains(r#"\"matches\":1"#), "got: {out}");
    // Summary mode carries no matched lines.
    assert!(!out.contains(r#"\"line\":"#), "got: {out}");
}

#[test]
fn grep_invalid_regex_is_an_error_not_an_empty_result() {
    let td = fixture();
    let req = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"grep","arguments":{{"pattern":"(","path":"{}","no_gitignore":true}}}}}}"#,
        json_path(td.path())
    );
    let out = send_rpc(&req);
    assert!(out.to_lowercase().contains("invalid regex"), "got: {out}");
}

#[test]
fn grep_respects_max_results_and_reports_truncation() {
    let td = fixture();
    let req = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"grep","arguments":{{"pattern":"fn ","path":"{}","max_results":1,"no_gitignore":true}}}}}}"#,
        json_path(td.path())
    );
    let out = send_rpc(&req);
    assert!(
        out.contains(r#"\"truncated_reason\":\"max_results\""#),
        "got: {out}"
    );
    assert!(out.contains(r#"\"total_matches\":2"#), "got: {out}");
}

#[test]
fn grep_tool_appears_in_list_as_read_only() {
    let req = r#"{"jsonrpc":"2.0","id":4,"method":"tools/list","params":{}}"#;
    let out = send_rpc(req);
    // 0.21+ prefixes every tool name with `frg_`.
    assert!(out.contains("\"name\":\"frg_grep\""), "got: {out}");

    // Parse rather than substring-window: the grep description is long, so a
    // fixed-size window past the name would miss the annotations field.
    let line = out
        .lines()
        .find(|l| l.contains("\"frg_grep\""))
        .expect("line");
    let resp: serde_json::Value = serde_json::from_str(line.trim()).expect("json");
    let tools = resp["result"]["tools"].as_array().expect("tools array");
    let grep = tools
        .iter()
        .find(|t| t.get("name").and_then(|v| v.as_str()) == Some("frg_grep"))
        .expect("frg_grep in tools/list");
    assert_eq!(
        grep["annotations"]["readOnly"].as_bool(),
        Some(true),
        "frg_grep must be annotated read-only"
    );
    assert_eq!(grep["inputSchema"]["required"][0].as_str(), Some("pattern"));
}
