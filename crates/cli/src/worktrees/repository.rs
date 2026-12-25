//! One streamed history walk for all three churn windows. Count commits touching each path.
use super::*;
use std::io::{BufRead, BufReader};
use std::process::Stdio;
type Churn = BTreeMap<String, [usize; 3]>;
fn changes(reader: impl BufRead, at: u64, included: &BTreeSet<String>) -> Result<Churn> {
    let mut files = BTreeMap::<String, [usize; 3]>::new();
    let mut parts = reader.split(0);
    let mut stamp = None;
    while let Some(part) = parts.next() {
        let part = part?;
        if part.is_empty() {
            let Some(raw) = parts.next() else { break };
            stamp = Some(std::str::from_utf8(&raw?)?.parse::<u64>()?);
            continue;
        }
        let Some(time) = stamp else { continue };
        let name = String::from_utf8_lossy(&part);
        let file = name.strip_prefix('\n').unwrap_or(&name);
        if !included.contains(file) {
            continue;
        }
        let entry = files.entry(file.to_string()).or_default();
        for (i, days) in [7, 30].into_iter().enumerate() {
            entry[i] += usize::from(at.saturating_sub(time) <= days * 86400);
        }
        entry[2] += 1;
    }
    Ok(files)
}
fn top_files(files: Churn) -> Value {
    let mut out = json!({});
    for (i, key) in ["week", "month", "all"].iter().enumerate() {
        let mut top = BTreeSet::new();
        for (file, counts) in &files {
            if counts[i] > 0 {
                top.insert((counts[i], file));
                if top.len() > 10 {
                    top.pop_first();
                }
            }
        }
        out[*key] = json!(top
            .into_iter()
            .rev()
            .map(|(n, file)| json!({"file":file,"commits":n}))
            .collect::<Vec<_>>());
    }
    out
}
pub(crate) fn history(root: &Path, snapshot: Option<&str>) -> Result<Churn> {
    // Only current refactoring targets should compete for a top-ten slot.
    let included = crate::code_explore::included_paths(root, snapshot)?;
    let mut git = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "log",
            "--format=%x00%ct",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-merges",
            "HEAD",
            "--",
        ])
        .stdout(Stdio::piped())
        .spawn()?;
    let result = changes(
        BufReader::new(git.stdout.take().context("git output")?),
        now(),
        &included,
    );
    ensure!(git.wait()?.success(), "Git history unavailable");
    result
}
pub(crate) fn trees(
    root: &Path,
    mut emit: impl FnMut(Value) -> Result<()>,
) -> Result<Option<String>> {
    let current = top(root)?;
    let reference = base(&current);

    for t in list(&current)? {
        if t.bare {
            continue;
        }
        let mut row = json!({"path":t.path,"branch":t.branch,"head":t.head,"current":t.path==current,"prunable":t.prunable});
        if let Some(r) = &reference {
            if let Ok(delta) = line(
                root,
                &[
                    "rev-list",
                    "--left-right",
                    "--count",
                    &format!("{r}...{}", t.head),
                ],
            ) {
                let mut counts = delta.split_whitespace().map(|s| s.parse::<usize>().ok());
                row["behind"] = json!(counts.next().flatten());
                row["ahead"] = json!(counts.next().flatten());
            }
        }
        emit(row)?;
    }
    Ok(reference)
}
pub(crate) fn details(root: &Path, snapshot: Option<&str>) -> Result<Value> {
    let current = top(root)?;
    let mut rows = Vec::new();
    let reference = trees(root, |row| {
        rows.push(row);
        Ok(())
    })?;
    rows.sort_by_key(|r| r["current"] != true);
    let total = rows.len();
    rows.truncate(200);
    Ok(
        json!({"base":reference,"trees":rows,"total":total,"churn":history(&current,snapshot).map(top_files).ok(),"shallow":line(root,&["rev-parse","--is-shallow-repository"]).ok().as_deref()==Some("true")}),
    )
}
#[test]
fn windows() {
    let data = changes(
        &b"\x003000000\0\na.rs\0\x001999999\0\na.rs\0b.py\0\x001\0\na.rs\0"[..],
        3000000,
        &BTreeSet::from(["a.rs".to_owned()]),
    )
    .unwrap();
    let data = top_files(data);
    for (k, n) in [("week", 1), ("month", 2), ("all", 3)] {
        assert_eq!(data[k].as_array().unwrap().len(), 1);
        assert_eq!(data[k][0]["commits"], n);
    }
}
