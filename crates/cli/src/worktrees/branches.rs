//! Local branches only. Ancestry, never similar names or patch text, authorizes pruning.
use super::*;
use std::io::Write;
use std::process::Stdio;

fn branches(root: &Path, filter: &[&str]) -> Result<Vec<(String, String)>> {
    let mut args = vec![
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(refname) %(objectname)",
    ];
    args.extend_from_slice(filter);
    args.push("refs/heads/");
    line(root, &args)?
        .lines()
        .map(|s| {
            let (name, oid) = s.split_once(' ').context("invalid branch record")?;
            Ok((name.to_owned(), oid.to_owned()))
        })
        .collect()
}
fn busy(root: &Path) -> Result<BTreeSet<String>> {
    let mut active = BTreeSet::new();
    for t in list(root)? {
        if !t.branch.is_empty() {
            active.insert(format!("refs/heads/{}", t.branch));
        }
        if t.bare || t.prunable {
            continue;
        }
        let dir = PathBuf::from(line(&t.path, &["rev-parse", "--absolute-git-dir"])?);
        for file in [
            "rebase-merge/head-name",
            "rebase-apply/head-name",
            "BISECT_START",
        ] {
            if dir.join(file).try_exists()? {
                let name = std::fs::read_to_string(dir.join(file))?;
                active.insert(format!(
                    "refs/heads/{}",
                    name.trim_end().trim_start_matches("refs/heads/")
                ));
            }
        }
    }
    Ok(active)
}
fn protected(name: &str, default: &str) -> bool {
    matches!(
        name,
        "main" | "master" | "develop" | "dev" | "trunk" | "release" | "production" | "stable"
    ) || name.starts_with("release/")
        || name == default
}
fn graph(root: &Path, selected: Option<&str>) -> Result<Value> {
    let known = base(root);
    let read_only = known.is_none();
    let anchor = known.unwrap_or_else(|| "HEAD".into());
    let default = line(root, &["rev-parse", "--symbolic-full-name", &anchor])?;
    let anchor = default.clone();
    let default = default
        .strip_prefix("refs/remotes/origin/")
        .unwrap_or(&default);
    let oid = line(root, &["rev-parse", "--verify", &anchor])?;
    let merged: BTreeSet<_> = branches(root, &["--merged", &oid])?.into_iter().collect();
    let active = busy(root)?;
    let mut rows = Vec::new();
    let mut tips = vec![oid.as_str()];
    let mut focus = None;
    for (reference, tip) in branches(root, &[])? {
        let name = reference.strip_prefix("refs/heads/").context("not local")?;
        let state = if read_only || protected(name, default) {
            "protected"
        } else if active.contains(&reference) {
            "in use"
        } else if merged.contains(&(reference.clone(), tip.clone())) {
            "merged"
        } else {
            "review"
        };
        let mut row = json!({"name":name,"tip":tip,"state":state});
        if state == "merged" {
            row["into"] = json!(anchor);
            row["target"] = json!(oid);
        }
        if selected == Some(name) {
            focus = Some(tip.clone());
            if state == "review" {
                if let Some((other, id)) = branches(root, &["--contains", &tip])?
                    .into_iter()
                    .find(|(_, id)| *id != tip)
                {
                    row["state"] = json!("superseded");
                    row["into"] = json!(other);
                    row["target"] = json!(id);
                } else {
                    row["state"] = json!("unique");
                }
            }
        }
        rows.push(row);
    }
    if let Some(id) = &focus {
        tips.push(id);
    } else {
        tips.push("--branches");
    }
    let mut args = vec![
        "log",
        "--graph",
        "--no-color",
        "--no-show-signature",
        "--decorate=short",
        "--decorate-refs=refs/heads/*",
        "--format=%h%d %s",
        "-80",
    ];
    args.extend(tips);
    args.push("--");
    let view = line(root, &args)?;
    Ok(
        json!({"root":root,"base":anchor,"branches":rows,"graph":view.lines().map(|s|s.chars().take(300).collect::<String>()).collect::<Vec<_>>()}),
    )
}
fn prune(root: &Path, name: &str, tip: &str, into: &str, target: &str) -> Result<Value> {
    let data = graph(root, Some(name))?;
    let row = data["branches"]
        .as_array()
        .context("missing branches")?
        .iter()
        .find(|r| r["name"] == name)
        .context("branch disappeared")?;
    ensure!(
        row["tip"] == tip && row["into"] == into && row["target"] == target,
        "branch or target changed, protected, in use or unmerged"
    );
    let reference = format!("refs/heads/{name}");
    ensure!(!busy(root)?.contains(&reference), "branch in use");
    let archive = format!(
        "refs/forge/pruned/{}/{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        name
    );
    let mut cmd = Command::new("git")
        .current_dir(root)
        .args(["update-ref", "--stdin", "--no-deref"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let transaction =
        format!("verify {into} {target}\ncreate {archive} {tip}\ndelete {reference} {tip}\n");
    let write = cmd
        .stdin
        .take()
        .context("git stdin")?
        .write_all(transaction.as_bytes());
    let status = cmd.wait()?;
    write?;
    ensure!(status.success(), "git rejected branch transaction");
    Ok(json!({"removed":name,"archive":archive,"tip":tip}))
}
pub(super) fn run(root: &Path, selected: Option<String>, delete: Vec<String>) -> Result<()> {
    let result = match delete.as_slice() {
        [] => graph(root, selected.as_deref())?,
        [name, tip, into, target] => prune(root, name, tip, into, target)?,
        _ => bail!("expected branch, tip, target ref and target commit"),
    };
    println!("{result}");
    Ok(())
}

#[test]
fn only_archives_reviewed_contained_tips() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let run = |args: &[&str]| line(p, args).unwrap();
    run(&["init", "-b", "main"]);
    let commit = || {
        run(&[
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=test",
            "commit",
            "--allow-empty",
            "-m",
            "test",
        ])
    };
    commit();
    run(&["branch", "old"]);
    let base = run(&["rev-parse", "HEAD"]);
    run(&["checkout", "-b", "topic"]);
    commit();
    let topic = run(&["rev-parse", "HEAD"]);
    run(&["checkout", "-b", "next"]);
    commit();
    let next = run(&["rev-parse", "HEAD"]);
    run(&["branch", "busy", &base]);
    run(&["worktree", "add", "second", "busy"]);
    assert!(prune(p, "busy", &base, "refs/heads/main", &base).is_err());
    assert_eq!(
        top(&p.join("second")).unwrap(),
        p.join("second").canonicalize().unwrap()
    );
    assert!(prune(p, "old", &topic, "refs/heads/main", &base).is_err());
    assert!(prune(p, "next", &next, "refs/heads/main", &base).is_err());
    assert!(prune(p, "main", &base, "refs/heads/main", &base).is_err());
    assert!(prune(p, "topic", &topic, "refs/heads/next", &base).is_err());
    let saved = prune(p, "topic", &topic, "refs/heads/next", &next).unwrap();
    assert_eq!(
        run(&["rev-parse", saved["archive"].as_str().unwrap()]),
        topic
    );
    assert!(git(p, &["rev-parse", "--verify", "refs/heads/topic"]).is_err());
    prune(p, "old", &base, "refs/heads/main", &base).unwrap();
}
