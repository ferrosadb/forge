//! Local path registry for hashed workspace keys. Ferrosa remains authoritative
//! for the current generation and counters. Never enumerate source trees here.
use super::*;
use std::{fs, io::Write, path::PathBuf};

pub(super) fn remember(dir: &Path, root: &Path) -> Result<()> {
    let path = dir.join("checkout.json");
    if read_root(dir).as_deref() == Some(root) {
        return Ok(());
    }
    let mut out = tempfile::NamedTempFile::new_in(dir)?;
    out.write_all(&serde_json::to_vec(root)?)?;
    out.persist(path)?;
    Ok(())
}

fn read_root(dir: &Path) -> Option<PathBuf> {
    let file = fs::File::open(dir.join("checkout.json")).ok()?;
    let root: PathBuf = serde_json::from_reader(std::io::Read::take(file, 32768)).ok()?;
    if !root.is_absolute() || !root.is_dir() || dir.file_name()?.to_str()? != key(&root) {
        return None;
    }
    Some(root)
}

fn discover(base: &Path, cache: &Path) -> Result<()> {
    let base = base.canonicalize()?;
    let register = |root: &Path| -> Result<()> {
        let dir = cache.join(key(root));
        if dir.join("v3.sqlite").is_file() {
            remember(&dir, root)?;
        }
        Ok(())
    };
    register(&base)?;
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            register(&entry.path())?;
        }
    }
    Ok(())
}

pub(crate) fn page(base: Option<&Path>, after: Option<&str>) -> Result<Value> {
    let cache = cache()?;
    if let Some(base) = base {
        discover(base, &cache)?;
    }
    let mut roots = BTreeMap::new();
    if cache.is_dir() {
        for entry in fs::read_dir(&cache)? {
            let entry = entry?;
            let id = entry.file_name().to_string_lossy().into_owned();
            if id.as_str() <= after.unwrap_or_default() || !entry.file_type()?.is_dir() {
                continue;
            }
            if let Some(path) = read_root(&entry.path()) {
                roots.insert(id, path);
            }
        }
    }
    let mut rows = Vec::new();
    let mut next = None;
    if !roots.is_empty() {
        let db = CodeIndex::open()?;
        let mut iter = roots.into_iter().peekable();
        while let Some((id, root)) = iter.next() {
            let Some(head) = db.get(&id, "head", "@current")? else {
                continue;
            };
            let Some(raw) = db.get(&id, &head, "@metadata")? else {
                continue;
            };
            let meta: Value = serde_json::from_str(&raw)?;
            rows.push(
                json!({"root":root,"files":meta["files"],"symbols":meta["symbols"],
                "pairs":meta["duplicates"]["total"],"calls":meta["graph"]["call_sites"],
                "indexed":meta["indexed_unix"]}),
            );
            if rows.len() == 16 && iter.peek().is_some() {
                next = Some(id);
                break;
            }
        }
    }
    Ok(json!({"rows":rows,"next":next}))
}

#[cfg(test)]
#[test]
fn discovery_requires_a_matching_local_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let project = base.join("project");
    let cache = base.join("cache");
    let dir = cache.join(key(&project));
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir(&project).unwrap();
    discover(&base, &cache).unwrap();
    assert!(read_root(&dir).is_none());
    fs::write(dir.join("v3.sqlite"), []).unwrap();
    discover(&base, &cache).unwrap();
    assert_eq!(read_root(&dir), Some(project));
    fs::write(
        dir.join("checkout.json"),
        serde_json::to_vec(&base).unwrap(),
    )
    .unwrap();
    assert!(read_root(&dir).is_none());
}
