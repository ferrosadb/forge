//! Share a frozen symbol map across linked checkouts. Only its digests are
//! local. Queries reference immutable Ferrosa generations, never another
//! branch's moving head. Overlays are one level deep, including deletions.
use super::*;
use rusqlite::{params, Connection, OptionalExtension};
use std::cell::Cell;
type Anchor = (String, String, i64);

fn base(db: &Connection, store: &CodeIndex, now: i64) -> Result<Option<Anchor>> {
    let row: Option<Anchor> = db
        .query_row("SELECT workspace,version,created FROM anchor", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    if let Some((ws, version, created)) = row {
        // Data lives 30 days. Heads live 14, and no new overlay references
        // an anchor more than a week old.
        if (0..604800).contains(&(now - created))
            && store.get(&ws, "head", "@current")?.is_some()
            && store.get(&ws, &version, "@metadata")?.is_some()
        {
            return Ok(Some((ws, version, created)));
        }
    }
    Ok(None)
}

pub(super) fn publish(
    root: &Path,
    workspace: &str,
    store: &CodeIndex,
    local: &Connection,
    meta: &mut Value,
) -> Result<String> {
    let common = crate::worktrees::common(root).unwrap_or_else(|_| root.to_owned());
    let dir = super::cache()?.join("shared").join(super::key(&common));
    let mut db = super::spool::open(&dir)?;
    db.busy_timeout(std::time::Duration::from_secs(60))?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS anchor(workspace TEXT,version TEXT,created INTEGER);
        CREATE TABLE IF NOT EXISTS hashes(name TEXT PRIMARY KEY,hash BLOB);
        CREATE TEMP TABLE changed(name TEXT PRIMARY KEY,payload TEXT); CREATE TEMP TABLE current_hash(name TEXT PRIMARY KEY,hash BLOB);")?;
    let now = meta["indexed_unix"].as_i64().context("missing time")?;
    let anchor = base(&tx, store, now)?;
    // Separate cache namespaces for the overlay and per-checkout tables.
    if anchor.is_none() {
        tx.execute("DELETE FROM hashes", [])?;
    }
    if let Some((ws, version, _)) = &anchor {
        meta["base"] = json!({"workspace":ws,"snapshot":version});
    }
    let mut version = String::new();
    super::spool::rows(local, |stream, counts| {
        let mut put = tx.prepare("INSERT INTO current_hash VALUES (?,?)")?;
        let mut same = tx.prepare("SELECT 1 FROM hashes WHERE name=? AND hash=?")?;
        for item in stream {
            let (name, payload) = item?;
            let hash = Sha256::digest(payload.as_bytes());
            put.execute(params![name, hash.as_slice()])?;
            if !same.exists(params![name, hash.as_slice()])? {
                tx.prepare_cached("INSERT INTO changed VALUES (?,?)")?
                    .execute(params![name, payload])?;
            }
        }
        tx.execute("INSERT INTO changed SELECT name,'null' FROM hashes WHERE name NOT IN (SELECT name FROM current_hash)",[])?;
        let count = Cell::new(0usize);
        let mut query = tx.prepare("SELECT name,payload FROM changed")?;
        let delta = query
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .map(|r| {
                count.set(count.get() + 1);
                r.map_err(Into::into)
            });
        version = store.publish(workspace, delta, || {
            meta["truncated_symbols"] = json!(counts.borrow().truncated);
            meta["graph"] = counts.borrow().summary();
            meta["written_symbols"] = json!(count.get());
            meta.to_string()
        })?;
        Ok(())
    })?;
    if anchor.is_none() {
        tx.execute("DELETE FROM anchor", [])?;
        tx.execute(
            "INSERT INTO anchor VALUES (?,?,?)",
            params![workspace, version, now],
        )?;
        tx.execute("INSERT INTO hashes SELECT * FROM current_hash", [])?;
    }
    tx.commit()?;
    Ok(version)
}

pub(super) fn read(
    store: &CodeIndex,
    workspace: &str,
    version: &str,
    meta: &Value,
    name: &str,
) -> Result<Symbol> {
    let mut row = store.get(workspace, version, name)?;
    if row.is_none() {
        if let Some(base) = meta.get("base") {
            row = store.get(
                base["workspace"].as_str().context("invalid base")?,
                base["snapshot"].as_str().context("missing base")?,
                name,
            )?;
        }
    }
    match row.as_deref() {
        None | Some("null") => Ok(Symbol::default()),
        Some(data) => Ok(serde_json::from_str(data)?),
    }
}
