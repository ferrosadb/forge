//! Local, read-only inventory. A merged tip does not imply a safe deletion.
//! Explicit, guarded branch changes are isolated in branches.
use crate::code_explore::{cache, key};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
mod branches;
pub(crate) mod repository;
mod watch;

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(["-c", "core.fsmonitor=false", "-C"])
        .arg(root)
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "git {} failed in {}",
        args[0],
        root.display()
    );
    Ok(output.stdout)
}
fn line(root: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(git(root, args)?)?
        .trim_end_matches('\n')
        .into())
}
pub(crate) fn common(root: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(line(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?)
    .canonicalize()?)
}
fn top(root: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(line(root, &["rev-parse", "--show-toplevel"])?).canonicalize()?)
}
#[derive(Default, Debug)]
struct Tree {
    path: PathBuf,
    head: String,
    branch: String,
    locked: bool,
    prunable: bool,
    bare: bool,
}

fn list(root: &Path) -> Result<Vec<Tree>> {
    let raw = String::from_utf8(git(root, &["worktree", "list", "--porcelain", "-z"])?)?;
    let mut trees = Vec::new();
    for record in raw.split("\0\0").filter(|s| !s.is_empty()) {
        let mut t = Tree::default();
        for field in record.split('\0') {
            let (k, v) = field.split_once(' ').unwrap_or((field, ""));
            match k {
                "worktree" => t.path = PathBuf::from(v),
                "branch" => t.branch = v.trim_start_matches("refs/heads/").into(),
                "HEAD" => t.head = v.into(),
                "locked" => t.locked = true,
                "prunable" => t.prunable = true,
                "bare" => t.bare = true,
                _ => (),
            }
        }
        ensure!(t.path.is_absolute(), "invalid Git worktree path");
        trees.push(t);
    }
    Ok(trees)
}
fn base(root: &Path) -> Option<String> {
    [
        "refs/remotes/origin/main",
        "refs/heads/main",
        "refs/remotes/origin/HEAD",
        "refs/heads/master",
    ]
    .into_iter()
    .find(|r| git(root, &["rev-parse", "--verify", r]).is_ok())
    .map(String::from)
}
fn paths(raw: Vec<u8>) -> Result<BTreeSet<String>> {
    Ok(String::from_utf8(raw)?
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect())
}
fn dirty(root: &Path) -> Result<BTreeSet<String>> {
    let raw = String::from_utf8(git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
    )?)?;
    raw.split('\0')
        .filter(|s| !s.is_empty())
        .map(|s| s.get(3..).map(String::from).context("invalid status"))
        .collect()
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn state_dir(root: &Path) -> Result<PathBuf> {
    Ok(cache()?.join(key(root)))
}
fn read_state(root: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(state_dir(root).ok()?.join("watch.json")).ok()?).ok()
}

fn attribution(path: &Path) -> Option<Value> {
    let canonical = path.canonicalize().ok()?;
    let record = dirs::home_dir()?
        .join(".ferrosa/forge-edits")
        .join(key(&canonical));
    let note: Value = serde_json::from_slice(&std::fs::read(record).ok()?).ok()?;
    if !canonical.is_file() || canonical.metadata().ok()?.len() > 4 * 1024 * 1024 {
        return None;
    }
    let hash = crate::code_explore::digest(&std::fs::read(canonical).ok()?);
    (note["digest"] == hash).then(|| json!({"session":note["session"],"at":note["at"]}))
}

fn inspect(t: &Tree, base: Option<&str>, row: &mut Value) -> Result<BTreeSet<String>> {
    let root = &t.path;
    let mut files = dirty(root)?;
    row["dirty"] = json!(files.len());
    row["edits"] = Value::Array(
        files
            .iter()
            .take(50)
            .map(|p| json!({"file":p,"author":attribution(&root.join(p))}))
            .collect(),
    );
    if let Some(base) = base {
        let counts = line(
            root,
            &[
                "rev-list",
                "--left-right",
                "--count",
                &format!("{base}...HEAD"),
            ],
        )?;
        let mut counts = counts.split_whitespace();
        let behind: usize = counts.next().context("missing behind")?.parse()?;
        let ahead: usize = counts.next().context("missing ahead")?.parse()?;
        row["ahead"] = json!(ahead);
        row["behind"] = json!(behind);
        row["merged"] = json!(ahead == 0);
        if ahead > 0 {
            files.extend(paths(git(
                root,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    &format!("{base}...HEAD"),
                    "--",
                ],
            )?)?);
        }
    }
    Ok(files)
}

pub(crate) fn report(root: &Path) -> Result<Value> {
    let current = top(root)?;
    let reference = base(root);
    let mut rows = Vec::new();
    let mut touched: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, t) in list(root)?.into_iter().enumerate() {
        let mut row = json!({"path":t.path,"branch":t.branch,"head":t.head,"main_checkout":i==0,"current":t.path==current,"locked":t.locked,"prunable":t.prunable,"bare":t.bare,"index":read_state(&t.path),"overlap":[],"overlap_count":0});
        if !t.bare && !t.prunable {
            match inspect(&t, reference.as_deref(), &mut row) {
                Ok(files) => {
                    for file in files {
                        touched.entry(file).or_default().push(i);
                    }
                }
                Err(e) => row["error"] = json!(e.to_string()),
            }
        }
        rows.push(row);
    }
    for (file, ids) in touched.into_iter().filter(|(_, ids)| ids.len() > 1) {
        for &i in &ids {
            let row = &mut rows[i];
            let n = row["overlap_count"].as_u64().unwrap_or(0);
            row["overlap_count"] = json!(n + 1);
            if n < 20 {
                row["overlap"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"file":file,"trees":ids}));
            }
        }
    }
    Ok(json!({"base":reference,"worktrees":rows,"at":now()}))
}
pub(crate) fn run(
    dir: Option<PathBuf>,
    watch: bool,
    all: bool,
    live: bool,
    graph: bool,
    focus: Option<String>,
    prune: Vec<String>,
) -> Result<()> {
    let root = top(&dir.unwrap_or(std::env::current_dir()?))?;
    if graph {
        return branches::run(&root, focus, prune);
    }
    if watch {
        return watch::run(&root, all);
    }
    loop {
        println!("{}", report(&root)?);
        if !live {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(4));
        if !root.is_dir() {
            bail!("checkout moved");
        }
    }
}

pub(crate) fn monitor(root: &Path) -> Value {
    let mut state = read_state(root).unwrap_or_else(|| json!({}));
    let locked = state_dir(root)
        .ok()
        .and_then(|dir| std::fs::File::open(dir.join("writer.lock")).ok())
        .is_some_and(|lock| matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
    state["watching"] = json!(locked);
    state
}
