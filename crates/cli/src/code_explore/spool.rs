//! Rebuildable per-file compiler cache. The query path only reads Ferrosa.
//! One file is parsed at a time, then a sorted cursor merges one symbol at
//! a time. Keep the transaction until publication succeeds so retries see
//! deletions and replacements even if the database went away mid-upload.
use super::*;
use rusqlite::{params, Connection, OptionalExtension};
use std::io::Read;

pub(super) fn open(dir: &Path) -> Result<Connection> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    let db = Connection::open(dir.join("v3.sqlite"))?;
    db.execute_batch("PRAGMA cache_size=-4096; PRAGMA temp_store=FILE; PRAGMA mmap_size=0;
        CREATE TABLE IF NOT EXISTS files(file TEXT PRIMARY KEY,digest BLOB,valid INTEGER);
        CREATE TEMP TABLE seen(file TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS parts(name TEXT,file TEXT,payload TEXT,PRIMARY KEY(name,file)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS by_file ON parts(file);
        CREATE TABLE IF NOT EXISTS defs(path TEXT,file TEXT,PRIMARY KEY(path,file)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS defs_by_file ON defs(file);")?;
    quality::init(&db)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS fingerprints(file TEXT,payload TEXT);CREATE INDEX IF NOT EXISTS clone_file ON fingerprints(file);CREATE TABLE IF NOT EXISTS measures(file TEXT PRIMARY KEY, lang TEXT, cyclo INTEGER, cognitive INTEGER, partial INTEGER)")?;
    Ok(db)
}

fn parse(file: &str, text: &str) -> Option<Graph> {
    let tree = syn::parse_file(text).ok()?;
    let mut graph = Graph::new();
    Scan {
        file,
        graph: &mut graph,
        scope: module_scope(file),
        owner: None,
        parent_import: false,
    }
    .visit_file(&tree);
    Some(graph)
}

fn update(db: &Connection, file: &str, text: &str, digest: &[u8]) -> Result<()> {
    let a = languages::analyze(file, text)?;
    db.execute(
        "INSERT OR REPLACE INTO measures VALUES (?,?,?,?,?)",
        params![file, a.lang, a.cyclomatic, a.cognitive, a.partial],
    )?;
    duplicates::save(db, file, &a.sketches)?;
    let parsed = if a.lang == "Rust" {
        quality::analyze(db, file, text)?;
        parse(file, text)
    } else {
        Some(a.graph)
    };
    // The tree is gone. Its source map must not accumulate in the MCP worker.
    proc_macro2::extra::invalidate_current_thread_spans();
    db.execute("DELETE FROM parts WHERE file=?", [file])?;
    db.execute("DELETE FROM defs WHERE file=?", [file])?;
    db.execute(
        "INSERT OR REPLACE INTO files VALUES (?,?,?)",
        params![file, digest, parsed.is_some()],
    )?;
    let mut put = db.prepare_cached("INSERT INTO parts VALUES (?,?,?)")?;
    let mut def = db.prepare_cached("INSERT OR IGNORE INTO defs VALUES (?,?)")?;
    for (name, sym) in parsed.into_iter().flatten() {
        for d in &sym.definitions {
            if d.symbol == "fn" {
                def.execute(params![d.qualified, file])?;
            }
        }
        put.execute(params![name, file, serde_json::to_string(&sym)?])?;
    }
    Ok(())
}

fn source_files(root: &Path) -> impl Iterator<Item = Result<ignore::DirEntry>> {
    ignore::WalkBuilder::new(root)
        .add_custom_ignore_filename(".forgeignore")
        .filter_entry(|e| e.file_name() != "target" && e.file_name() != "node_modules")
        .build()
        .map(|entry| {
            let entry = entry?;
            if let Some(error) = entry.error() {
                anyhow::bail!(
                    "Cannot apply ignore rules at {}: {error}",
                    entry.path().display()
                );
            }
            Ok(entry)
        })
        .filter(|entry| match entry {
            Err(_) => true,
            Ok(e) => e.file_type().is_some_and(|t| t.is_file()) && languages::supports(e.path()),
        })
}

fn explicit_project(root: &Path) -> bool {
    root.join(".forgeignore").is_file()
        || super::cache().is_ok_and(|dir| dir.join(super::key(root)).join("v3.sqlite").is_file())
}

pub(super) fn detects(root: &Path) -> Result<bool> {
    Ok(root.join("Cargo.toml").is_file()
        || explicit_project(root)
        || source_files(root).next().transpose()?.is_some())
}

pub(super) fn preview(root: &Path) -> Result<Value> {
    let dir = tempfile::tempdir()?;
    scan(&open(dir.path())?, root)
}

fn scan(db: &Connection, root: &Path) -> Result<Value> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS receipt(head TEXT)")?;
    // Recompute only legacy per-file summaries which lost sites at the detail cap.
    if db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? < 2 {
        db.execute_batch(
            r#"UPDATE files SET digest=NULL WHERE file IN
            (SELECT file FROM parts WHERE instr(payload, '"truncated":true') > 0);
            PRAGMA user_version=2;"#,
        )?;
    }
    let mut changed = 0;
    let mut skipped = 0;
    for entry in source_files(root) {
        let entry = entry?;
        let path = entry.path();
        let file = path
            .strip_prefix(root)?
            .to_str()
            .context("non-UTF8 file path")?;
        let mut text = String::new();
        const MAX: usize = 4 * 1024 * 1024;
        let input = std::fs::File::open(path)?;
        if input.metadata()?.len() > MAX as u64 {
            skipped += 1;
            continue;
        }
        input.take(MAX as u64 + 1).read_to_string(&mut text)?;
        if text.len() > MAX {
            skipped += 1;
            continue;
        }
        db.execute("INSERT INTO seen VALUES (?)", [file])?;
        let digest = Sha256::digest(text.as_bytes());
        let same = db
            .query_row(
                "SELECT 1 FROM files JOIN measures USING(file) WHERE file=? AND digest=?",
                params![file, digest.as_slice()],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !same {
            update(db, file, &text, digest.as_slice())?;
            changed += 1;
        }
    }
    for table in [
        "parts",
        "defs",
        "scores",
        "smells",
        "measures",
        "fingerprints",
    ] {
        db.execute(&format!("DELETE FROM {table} WHERE file IN (SELECT file FROM files EXCEPT SELECT file FROM seen)"),[])?;
    }
    let deleted = db.execute("DELETE FROM files WHERE file NOT IN seen", [])?;
    let (files, invalid): (usize, usize) = db.query_row(
        "SELECT count(*) FILTER(WHERE valid), count(*) FILTER(WHERE NOT valid) FROM files",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let symbols: usize =
        db.query_row("SELECT count(DISTINCT name) FROM parts", [], |r| r.get(0))?;
    ensure!(
        symbols > 0
            || (skipped + invalid == 0
                && (deleted > 0
                    || files > 0
                    || explicit_project(root)
                    || db.query_row("SELECT EXISTS(SELECT 1 FROM receipt)", [], |r| r
                        .get::<_, bool>(0))?)),
        "No supported symbols found. Previous snapshot unchanged"
    );
    Ok(
        json!({"duplicates":duplicates::rank(db,changed+deleted>0)?,"insights":insights::summary(root,db)?,"files":files,"skipped_files":skipped+invalid,"symbols":symbols,"reparsed":changed,"deleted":deleted,
    "indexed_unix":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs()}),
    )
}

fn merge(db: &Connection, out: &mut Symbol, part: Symbol) -> Result<()> {
    out.truncated |= part.truncated;
    for (key, count) in part.overflow {
        *out.overflow.entry(key).or_default() += count;
    }
    let mut exists = db.prepare_cached("SELECT 1 FROM defs WHERE path=? LIMIT 1")?;
    for (kind, sites) in [
        ("def", part.definitions),
        ("in", part.callers),
        ("out", part.callees),
    ] {
        for mut site in sites {
            if let Some(path) = site.lexical.take() {
                for candidate in path.split('|') {
                    if exists.exists([candidate])? {
                        let path = candidate.to_owned();
                        if kind == "in" {
                            site.local = Some(path)
                        } else {
                            site.qualified = Some(path)
                        }
                        break;
                    }
                }
            }
            out.add_preview(kind, site);
        }
    }
    Ok(())
}

pub(super) fn rows(
    db: &Connection,
    mut publish: impl FnMut(
        &mut dyn Iterator<Item = Result<(String, String)>>,
        &std::cell::RefCell<stats::Counts>,
    ) -> Result<()>,
) -> Result<usize> {
    let mut query = db.prepare("SELECT name,payload FROM parts ORDER BY name,file")?;
    let mut cursor = query
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .peekable();
    let counts = std::cell::RefCell::new(stats::Counts::default());
    let mut stream = std::iter::from_fn(|| {
        let first = cursor.next()?;
        Some((|| -> Result<_> {
            let (name, value) = first?;
            let mut out = Symbol::default();
            merge(db, &mut out, serde_json::from_str(&value)?)?;
            while matches!(cursor.peek(),Some(Ok((next,_))) if *next==name) {
                let (_, value) = cursor.next().context("missing symbol")??;
                merge(db, &mut out, serde_json::from_str(&value)?)?;
            }
            counts.borrow_mut().record(&name, &out);
            Ok((name, serde_json::to_string(&out)?))
        })())
    });
    publish(&mut stream, &counts)?;
    Ok(counts.into_inner().truncated)
}

fn scan_for_publish(db: &Connection, root: &Path, force: bool) -> Result<Value> {
    // Invalidate within the publication transaction so a failed rebuild rolls back.
    if force {
        db.execute("UPDATE files SET digest=NULL", [])?;
    }
    scan(db, root)
}

pub(super) fn publish(
    root: &Path,
    workspace: &str,
    store: &CodeIndex,
    force: bool,
) -> Result<Value> {
    let dir = super::cache()?.join(workspace);
    let mut db = open(&dir)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

    let start = std::time::Instant::now();
    let mut meta = scan_for_publish(&tx, root, force)?;
    meta["scan_ms"] = json!(start.elapsed().as_millis());
    let receipt: Option<String> = tx
        .query_row("SELECT head FROM receipt", [], |row| row.get(0))
        .optional()?;
    let mut reused = false;
    if !force
        && meta["reparsed"] == 0
        && meta["deleted"] == 0
        && receipt.is_some()
        && receipt == store.get(workspace, "head", "@current")?
    {
        let current = receipt.as_deref().context("missing cached identifier")?;
        let saved: Value = serde_json::from_str(
            &store
                .get(workspace, current, "@metadata")?
                .context("Snapshot expired")?,
        )?;
        reused = saved["graph"].is_object()
            && saved["skipped_files"] == meta["skipped_files"]
            && saved["insights"] == meta["insights"]
            && saved["duplicates"] == meta["duplicates"];
        if reused {
            meta["indexed_unix"] = saved["indexed_unix"].clone();
        }
        meta["truncated_symbols"] = saved["truncated_symbols"].clone();
        meta["reused"] = json!(true);
        meta["written_symbols"] = json!(0);
        meta["snapshot"] = json!(current);
    }
    if !reused {
        meta.as_object_mut().unwrap().remove("reused");
        meta.as_object_mut().unwrap().remove("snapshot");
        meta["quality"] = quality::summary(&tx)?;
        if let Some(previous) = store.get(workspace, "head", "@current")? {
            if let Some(raw) = store.get(workspace, &previous, "@metadata")? {
                let before: Value = serde_json::from_str(&raw)?;
                meta["previous"] = json!({"snapshot":previous,"indexed_unix":before["indexed_unix"],"symbols":before["symbols"],"calls":before["graph"]["call_sites"],"smells":before["quality"]["smell_count"],"high":before["quality"]["high"]});
            }
        }
        let version = super::overlay::publish(root, workspace, store, &tx, &mut meta)?;
        tx.execute("DELETE FROM receipt", [])?;
        tx.execute("INSERT INTO receipt VALUES (?)", [&version])?;
        meta["snapshot"] = json!(version);
    }
    meta["elapsed_ms"] = json!(start.elapsed().as_millis());
    tx.commit()?;
    super::catalog::remember(&dir, root)?;
    Ok(meta)
}

#[cfg(test)]
pub(super) fn index(root: &Path) -> Result<(Graph, Value)> {
    let dir = tempfile::tempdir()?;
    let db = open(dir.path())?;
    let meta = scan(&db, root)?;
    let mut graph = Graph::new();
    rows(&db, |stream, _| {
        for row in stream {
            let (name, payload) = row?;
            graph.insert(name, serde_json::from_str(&payload)?);
        }
        Ok(())
    })?;
    Ok((graph, meta))
}

#[test]
fn changes_and_removals() {
    let src = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let a = src.path().join("lib.rs");
    let b = src.path().join("other.rs");
    std::fs::write(&a, "fn entry(){original();}").unwrap();
    std::fs::write(&b, "fn original(){}").unwrap();
    let run = || scan(&open(dir.path()).unwrap(), src.path()).unwrap();
    assert_eq!(run()["reparsed"], 2);
    assert_eq!(run()["reparsed"], 0);
    std::fs::write(a, "fn entry(){modified();}").unwrap();
    std::fs::remove_file(b).unwrap();
    let meta = run();
    assert_eq!(meta["deleted"], 1);
    assert_eq!(meta["reparsed"], 1);
    assert_eq!(meta["symbols"], 2);
    rows(&open(dir.path()).unwrap(), |stream, _| {
        for row in stream {
            assert!(!row?.1.contains("original"));
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn ignore_refresh_prunes_and_restores() -> Result<()> {
    let src = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let root = src.path();
    let run = || scan(&open(dir.path())?, root);
    let rules = root.join(".forgeignore");
    std::fs::create_dir(root.join("generated"))?;
    std::fs::write(root.join("keep.py"), "def keep(): return 42")?;
    let file = root.join("generated/copy.py");
    std::fs::write(&file, "def copy(): return keep()")?;
    assert_eq!(run()?["files"], 2);
    std::fs::write(&rules, "/generated/\n")?;
    let meta = run()?;
    assert_eq!(meta["deleted"], 1);
    assert_eq!(meta["reparsed"], 0);
    let db = open(dir.path())?;
    for table in [
        "files",
        "parts",
        "defs",
        "scores",
        "smells",
        "measures",
        "fingerprints",
    ] {
        assert!(
            !db.prepare(&format!(
                "SELECT 1 FROM {table} WHERE file LIKE 'generated/%'"
            ))?
            .exists([])?,
            "{table}"
        );
    }
    std::fs::write(&rules, "*.py\n")?;
    assert!(detects(root)?);
    assert_eq!(preview(root)?["files"], 0);
    assert_eq!(run()?["symbols"], 0);
    assert_eq!(run()?["files"], 0);
    assert!(file.exists());
    db.execute("INSERT INTO receipt VALUES ('empty')", [])?;
    assert!(included_paths(root, Some("empty"))?.is_empty());
    std::fs::write(&rules, "*.py\n!keep.py\n")?;
    assert_eq!(included_paths(root, Some("different"))?.len(), 1);
    assert_eq!(run()?["files"], 1);
    std::fs::remove_file(rules)?;
    assert_eq!(run()?["files"], 2);
    Ok(())
}

/// Churn can reuse the compiler's path list only for the same published revision.
pub(crate) fn included_paths(
    root: &Path,
    snapshot: Option<&str>,
) -> Result<std::collections::BTreeSet<String>> {
    if let Some(version) = snapshot {
        let path = super::cache()?.join(super::key(root)).join("v3.sqlite");
        if let Ok(db) =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        {
            let tx = db.unchecked_transaction()?;
            if tx
                .query_row("SELECT head FROM receipt", [], |r| r.get::<_, String>(0))
                .as_deref()
                .ok()
                == Some(version)
            {
                let mut stmt = tx.prepare("SELECT file FROM files")?;
                let paths = stmt
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                return Ok(paths);
            }
        }
    }
    source_files(root)
        .map(|entry| {
            Ok(entry?
                .path()
                .strip_prefix(root)?
                .to_string_lossy()
                .into_owned())
        })
        .collect()
}

#[test]
fn reindex_rebuilds_unchanged_analysis() -> Result<()> {
    let src = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        src.path().join("lib.rs"),
        "fn choose(x: bool) -> i32 { if x { 1 } else { 2 } }",
    )?;
    let run = |force| scan_for_publish(&open(dir.path())?, src.path(), force);
    let first = run(false)?;
    open(dir.path())?.execute("DELETE FROM scores", [])?;
    assert_eq!(run(false)?["reparsed"], 0);
    let fresh = run(true)?;
    assert_eq!(fresh["reparsed"], 1);
    assert_eq!(fresh["insights"], first["insights"]);
    assert_eq!(
        open(dir.path())?.query_row("SELECT count(*) FROM scores", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert_eq!(run(false)?["reparsed"], 0);
    Ok(())
}
