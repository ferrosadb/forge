//! Read small batches from one published revision. Release the read transaction
//! before writing to a slow pipe so a paused consumer cannot block publication.
use super::*;
use rusqlite::{Connection, OpenFlags};
use std::{io::Write, path::PathBuf};

#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum Kind {
    Duplicates,
    Files,
    Sites,
    Churn,
    Worktrees,
    Functions,
    Smells,
}

fn checked<T>(
    root: &Path,
    version: &str,
    read: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    let db = Connection::open_with_flags(
        cache()?.join(key(root)).join("v3.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .context("Run frg ingest here to build the local stream")?;
    let tx = db.unchecked_transaction()?;
    let receipt: String = tx.query_row("SELECT head FROM receipt", [], |r| r.get(0))?;
    ensure!(
        receipt == version,
        "Local index changed during streaming. Restart the request."
    );
    read(&tx)
}

pub(super) fn replace_page(
    root: &Path,
    version: &str,
    data: &mut Value,
    offset: usize,
) -> Result<()> {
    let rows = checked(root, version, |db| duplicates::page(db, offset))?;
    data["offset"] = json!(offset);
    data["candidates"] = json!(rows);
    Ok(())
}

pub(crate) fn run(kind: Kind, dir: Option<PathBuf>, symbol: Option<String>) -> Result<()> {
    let root = dir.unwrap_or(std::env::current_dir()?).canonicalize()?;
    let version = CodeIndex::open()?
        .get(&key(&root), "head", "@current")?
        .context("Run frg ingest first")?;
    ensure!(
        symbol.is_none() || matches!(kind, Kind::Sites),
        "--symbol filters the sites stream only"
    );
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    let mut first = true;
    let mut emit = |v: Value| -> Result<()> {
        serde_json::to_writer(&mut output, &v)?;
        writeln!(output)?;
        if first {
            output.flush()?;
            first = false;
        }
        Ok(())
    };
    match kind {
        Kind::Worktrees => {
            crate::worktrees::repository::trees(&root, &mut emit)?;
        }
        Kind::Churn => {
            for (file, [week, month, all]) in
                crate::worktrees::repository::history(&root, Some(&version))?
            {
                emit(json!({"file":file,"week":week,"month":month,"all":all}))?;
            }
        }
        Kind::Functions | Kind::Smells => {
            let sql = if matches!(kind, Kind::Smells) {
                "SELECT rowid,json_object('file',file,'line',line,'kind',kind) FROM smells WHERE rowid>? ORDER BY rowid LIMIT 256"
            } else {
                "SELECT rowid,json_object('file',file,'line',line,'name',name,'lines',lines,'cognitive',cognitive,'nesting',nesting,'test',test) FROM scores WHERE rowid>? ORDER BY rowid LIMIT 256"
            };
            let mut next = 0i64;
            loop {
                let batch = checked(&root, &version, |db| {
                    let mut stmt = db.prepare(sql)?;
                    let rows = stmt
                        .query_map([next], |r| {
                            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(rows)
                })?;
                if batch.is_empty() {
                    break;
                }
                for (id, raw) in batch {
                    next = id;
                    emit(serde_json::from_str(&raw)?)?;
                }
            }
        }
        Kind::Duplicates => {
            let mut offset = 0;
            loop {
                let batch = checked(&root, &version, |db| duplicates::page(db, offset))?;
                if batch.is_empty() {
                    break;
                }
                offset += batch.len();
                for pair in batch {
                    emit(pair)?;
                }
            }
        }
        Kind::Files => {
            let coverage = checked(&root, &version, |db| Ok(insights::report(&root, db)?.1))?;
            let mut last = String::new();
            loop {
                let batch = checked(&root, &version, |db| {
                    let mut stmt=db.prepare("SELECT file,lang,cyclo,cognitive,partial FROM measures JOIN files USING(file) WHERE valid AND file>? ORDER BY file LIMIT 128")?;
                    let rows=stmt.query_map([&last],|r|{
                        let file:String=r.get(0)?;
                        Ok(json!({"file":file,"language":r.get::<_,String>(1)?,"cyclomatic":r.get::<_,usize>(2)?,"cognitive":r.get::<_,usize>(3)?,"partial":r.get::<_,bool>(4)?,"coverage":coverage.get(&file)}))
                    })?.collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(rows)
                })?;
                if batch.is_empty() {
                    break;
                }
                for item in batch {
                    last = item["file"].as_str().unwrap_or_default().to_owned();
                    emit(item)?;
                }
            }
        }
        Kind::Sites => {
            let filter = symbol.as_deref().unwrap_or_default();
            ensure!(
                !filter.contains("::"),
                "Use the unqualified symbol name for source sites"
            );
            let mut name = filter.to_owned();
            let mut file = String::new();
            loop {
                let batch = checked(&root, &version, |db| {
                    ensure!(
                        db.query_row("PRAGMA user_version", [], |r| r.get::<_, usize>(0))? >= 2,
                        "Reindex for complete sites"
                    );
                    let mut stmt=db.prepare(if filter.is_empty(){
                        "SELECT name,file,payload FROM parts WHERE (name,file)>(?1,?2) ORDER BY name,file LIMIT 64"
                    }else{
                        "SELECT name,file,payload FROM parts WHERE name=?1 AND file>?2 ORDER BY file LIMIT 64"
                    })?;
                    let rows = stmt
                        .query_map(rusqlite::params![name, file], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(rows)
                })?;
                if batch.is_empty() {
                    break;
                }
                for (n, f, raw) in batch {
                    name = n;
                    file = f;
                    let part: Symbol = serde_json::from_str(&raw)?;
                    for (kind, sites) in [
                        ("definition", part.definitions),
                        ("caller", part.callers),
                        ("callee", part.callees),
                    ] {
                        for site in sites {
                            emit(json!({"name":name,"kind":kind,"site":site}))?;
                        }
                    }
                }
            }
        }
    }
    output.flush()?;
    Ok(())
}

/// Authorize against the local index before opening a path. A changed file
/// cannot be shown against line numbers from an earlier revision.
pub(crate) fn source_page(root: &Path, version: &str, file: &str, line: usize) -> Result<Value> {
    use std::io::Read;
    ensure!(
        line > 0
            && !file.is_empty()
            && Path::new(file)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "Invalid source location"
    );
    let digest: Vec<u8> = checked(root, version, |db| {
        Ok(db.query_row(
            "SELECT digest FROM files WHERE file=? AND valid",
            [file],
            |row| row.get(0),
        )?)
    })?;
    let path = root.join(file);
    ensure!(
        path.canonicalize()? == path && path.is_file(),
        "Invalid source path"
    );
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(4 * 1024 * 1024 + 1)
        .read_to_string(&mut text)?;
    ensure!(
        Sha256::digest(text.as_bytes())[..] == digest[..],
        "File changed. Reindex before viewing."
    );
    source_lines(&text, line)
}

fn source_lines(text: &str, line: usize) -> Result<Value> {
    let mut lines = Vec::new();
    let mut bytes = 0;
    let mut next = None;
    for s in text.lines().skip(line - 1) {
        let len = serde_json::to_vec(s)?.len() + 1;
        if lines.len() >= 200 || bytes + len > 32768 {
            ensure!(!lines.is_empty(), "Line exceeds the preview limit");
            next = Some(line + lines.len());
            break;
        }
        bytes += len;
        lines.push(s);
    }
    Ok(json!({"start":line,"lines":lines,"next":next}))
}

#[cfg(test)]
#[test]
fn source_pages_use_one_based_lines_and_reject_escape() {
    let text = format!("{}last\n", "α\r\n".repeat(200));
    let first = source_lines(&text, 1).unwrap();
    assert_eq!(first["next"], 201);
    assert_eq!(source_lines(&text, 201).unwrap()["lines"], json!(["last"]));
    assert!(source_page(Path::new("/"), "x", "../secret", 1).is_err());
    assert!(source_lines(&"x".repeat(32769), 1).is_err());
}
