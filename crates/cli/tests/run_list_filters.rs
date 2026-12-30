//! `frg run --list-filters` lists the active filter rules and exits, so it
//! needs no command to run. A user's `filters.toml` that Forge cannot use is an
//! error, before any command runs.

use std::process::Command;

#[test]
fn list_filters_needs_no_command() {
    let output = Command::new(env!("CARGO_BIN_EXE_frg"))
        .args(["run", "--list-filters"])
        .output()
        .expect("run frg");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("--list-filters prints JSON");
    assert!(report.get("filters").is_some(), "stdout: {report}");
}

#[test]
fn an_invalid_user_filter_file_stops_the_run_and_is_named() {
    let home = tempfile::tempdir().expect("a home folder");
    // The settings folder on Linux and on macOS.
    for config in [".config/forge", "Library/Application Support/forge"] {
        let dir = home.path().join(config);
        std::fs::create_dir_all(&dir).expect("create the settings folder");
        std::fs::write(dir.join("filters.toml"), "[[filter]\nname = ").expect("write the file");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_frg"))
        .args(["run", "--", "echo", "it-ran"])
        .env("HOME", home.path())
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("run frg");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "stderr: {stderr}");
    assert!(stderr.contains("filters.toml"), "stderr: {stderr}");
    assert!(output.stdout.is_empty(), "the command must not run");
}
