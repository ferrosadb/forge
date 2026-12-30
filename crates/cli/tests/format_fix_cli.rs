//! `frg format-fix --check` is made for CI, so its exit code must tell whether
//! the code is formatted.

use std::path::Path;
use std::process::{Command, Output};

fn check(dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_frg"))
        .args(["format-fix", "--check"])
        .arg(dir)
        .output()
        .expect("run frg")
}

fn rust_project(main_rs: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a project folder");
    let manifest = "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    std::fs::write(dir.path().join("Cargo.toml"), manifest).expect("write Cargo.toml");
    std::fs::create_dir(dir.path().join("src")).expect("create src");
    std::fs::write(dir.path().join("src/main.rs"), main_rs).expect("write main.rs");
    dir
}

#[test]
fn a_check_of_formatted_code_succeeds() {
    let project = rust_project("fn main() {}\n");
    let output = check(project.path());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn a_check_of_unformatted_code_fails() {
    let project = rust_project("fn main(){   }\n");
    let output = check(project.path());
    let report = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{report}");
    assert!(report.contains("\"status\":\"fixed\""), "{report}");
}
