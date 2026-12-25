//! Bounded bottom-k sketches of syntax token shingles. Persist hashes and locations only.
use super::*;
use rusqlite::{params, Connection};
use std::collections::{HashMap, VecDeque};
use tree_sitter::Node;
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Sketch {
    name: String,
    start: usize,
    end: usize,
    tokens: usize,
    exact: String,
    hashes: Vec<u64>,
}
pub(super) fn sketch(n: Node<'_>, src: &str, name: &str) -> Option<Sketch> {
    let start = n.start_position().row + 1;
    let end = n.end_position().row + 1;
    if end < start + 4 {
        return None;
    }
    let mut set = BTreeSet::new();
    let mut window = VecDeque::new();
    let mut tokens = 0;
    let mut c = n.walk();
    loop {
        let v = c.node();
        if !v.kind().contains("comment") {
            if c.goto_first_child() {
                continue;
            }
            let token = if v.kind().contains("identifier") {
                "id"
            } else {
                src.get(v.byte_range())?
            };
            let h = token.bytes().fold(14695981039346656037u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(1099511628211)
            });
            window.push_back(h);
            tokens += 1;
            if window.len() == 5 {
                let shingle = window.iter().fold(0u64, |h, t| {
                    h.rotate_left(13)
                        .wrapping_add(*t)
                        .wrapping_mul(0x9e3779b97f4a7c15)
                });
                set.insert(shingle);
                if set.len() > 32 {
                    set.pop_last();
                }
                window.pop_front();
            }
        }
        while !c.goto_next_sibling() {
            if !c.goto_parent() {
                break;
            }
        }
        if c.depth() == 0 {
            break;
        }
    }
    if tokens < 40 || set.len() < 12 {
        return None;
    }
    Some(Sketch {
        name: name.into(),
        start,
        end,
        tokens,
        exact: digest(src.get(n.byte_range())?.as_bytes()),
        hashes: set.into_iter().collect(),
    })
}
pub(super) fn save(db: &Connection, file: &str, items: &[Sketch]) -> Result<()> {
    db.execute("DELETE FROM fingerprints WHERE file=?", [file])?;
    let mut stmt = db.prepare_cached("INSERT INTO fingerprints VALUES(?,?)")?;
    for s in items {
        stmt.execute(params![file, serde_json::to_string(s)?])?;
    }
    Ok(())
}
fn location(file: &str, s: &Sketch) -> Value {
    json!({"file":file,"name":s.name,"start":s.start,"end":s.end})
}
fn similarity(a: &Sketch, b: &Sketch) -> usize {
    let last = a.hashes.last().min(b.hashes.last()).copied().unwrap_or(0);
    let shared = a
        .hashes
        .iter()
        .take_while(|&&h| h <= last)
        .filter(|h| b.hashes.binary_search(h).is_ok())
        .count();
    let count = |s: &Sketch| s.hashes.partition_point(|&h| h <= last);
    100 * shared / (count(a) + count(b) - shared).max(1)
}
pub(super) fn rank(db: &Connection, changed: bool) -> Result<Value> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS clone_summary(version INTEGER PRIMARY KEY,payload TEXT)",
    )?;
    if !changed {
        use rusqlite::OptionalExtension;
        if let Some(s) = db
            .query_row(
                "SELECT payload FROM clone_summary WHERE version=4",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(serde_json::from_str(&s)?);
        }
    }
    let result = compare(db, 4096)?;
    db.execute(
        "INSERT OR REPLACE INTO clone_summary VALUES(4,?)",
        [result.to_string()],
    )?;
    Ok(result)
}

// Compare every block with itself and the entire remaining suffix. The block
// size bounds RAM only. Descending sketch maxima mean that the probe's whole
// sketch participates in the bottom-k similarity denominator.
struct Block {
    rows: Vec<(String, Sketch)>,
    postings: HashMap<u64, Vec<usize>>,
    visited: Vec<usize>,
}
impl Block {
    fn new(rows: Vec<(String, Sketch)>) -> Self {
        let mut postings = HashMap::<_, Vec<_>>::new();
        for (i, (_, s)) in rows.iter().enumerate() {
            for h in &s.hashes {
                postings.entry(*h).or_default().push(i);
            }
        }
        Self {
            visited: vec![usize::MAX; rows.len()],
            rows,
            postings,
        }
    }
    fn probe(
        &mut self,
        index: usize,
        file: &str,
        item: &Sketch,
        put: &mut rusqlite::Statement<'_>,
    ) -> Result<()> {
        // A >=75% match can miss at most floor(n/4) probe hashes. Querying
        // that many plus one, rarest first, cannot discard a qualifying pair.
        let mut keys = item.hashes.clone();
        keys.sort_unstable_by_key(|key| self.postings.get(key).map_or(0, Vec::len));
        for h in keys.iter().take(keys.len() / 4 + 1) {
            let Some(ids) = self.postings.get(h) else {
                continue;
            };
            for &i in ids {
                if i >= index {
                    break;
                }
                if self.visited[i] == index {
                    continue;
                }
                self.visited[i] = index;
                let (other, prev) = &self.rows[i];
                let size = item.tokens.min(prev.tokens);
                if size * 100 < item.tokens.max(prev.tokens) * 75
                    || (file == other && item.start <= prev.end && prev.start <= item.end)
                {
                    continue;
                }
                let score = similarity(item, prev);
                if score >= 75 {
                    let exact = item.exact == prev.exact;
                    let pair = json!({"first":location(other,prev),"second":location(file,item),"exact":exact,"similarity":score,"tokens":size});
                    put.execute(params![size * score, exact, pair.to_string()])?;
                }
            }
        }
        Ok(())
    }
}

pub(super) const PAGE: usize = 20;
pub(super) fn page(db: &Connection, offset: usize) -> Result<Vec<Value>> {
    let mut stmt =
        db.prepare("SELECT payload FROM clone_pairs WHERE ordinal>? ORDER BY ordinal LIMIT ?")?;
    let mut rows = stmt.query(params![offset, PAGE])?;
    let mut pairs = Vec::new();
    while let Some(row) = rows.next()? {
        pairs.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
    }
    Ok(pairs)
}

fn compare(db: &Connection, block_size: usize) -> Result<Value> {
    db.execute_batch(
        "DROP TABLE IF EXISTS temp.sketch_order;
        DROP TABLE IF EXISTS temp.matches;
        CREATE TEMP TABLE sketch_order(ordinal INTEGER PRIMARY KEY,file TEXT,payload TEXT);
        INSERT INTO sketch_order(file,payload) SELECT file,payload FROM fingerprints
        ORDER BY length(payload -> '$.hashes[#-1]') DESC, payload -> '$.hashes[#-1]' DESC,file,rowid;
        CREATE TEMP TABLE matches(weight INTEGER,exact INTEGER,payload TEXT);
        CREATE TABLE IF NOT EXISTS clone_pairs(ordinal INTEGER PRIMARY KEY,payload TEXT);
        DELETE FROM clone_pairs;",
    )?;
    let mut put = db.prepare("INSERT INTO matches VALUES(?,?,?)")?;
    let mut query =
        db.prepare("SELECT file,payload FROM sketch_order WHERE ordinal>? ORDER BY ordinal")?;
    let mut offset = 0;
    loop {
        let mut rows = query
            .query_map([offset], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .map(|row| -> Result<(String, Sketch)> {
                let (file, raw) = row?;
                Ok((file, serde_json::from_str(&raw)?))
            });
        let chunk = rows.by_ref().take(block_size).collect::<Result<Vec<_>>>()?;
        if chunk.is_empty() {
            break;
        }
        let mut block = Block::new(chunk);
        for i in 0..block.rows.len() {
            let (file, item) = block.rows[i].clone();
            block.probe(i, &file, &item, &mut put)?;
        }
        let size = block.rows.len();
        for (i, row) in rows.enumerate() {
            let (file, item) = row?;
            block.probe(size + i, &file, &item, &mut put)?;
        }
        offset += size;
    }
    let (groups,copies):(usize,usize)=db.query_row("SELECT count(*),coalesce(sum(n-1),0) FROM
        (SELECT count(*) n FROM fingerprints GROUP BY json_extract(payload,'$.exact') HAVING count(*)>1)",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let total=db.execute("INSERT INTO clone_pairs(payload) SELECT payload FROM matches ORDER BY weight DESC,exact DESC,rowid",[])?;
    let near: usize = db.query_row("SELECT count(*) FROM matches WHERE exact=0", [], |r| {
        r.get(0)
    })?;
    db.execute_batch("DROP TABLE temp.matches; DROP TABLE temp.sketch_order;")?;
    Ok(
        json!({"candidates":page(db,0)?,"functions":offset,"limited":false,"exact_groups":groups,"extra_copies":copies,"near_pairs_observed":near,"total":total,"offset":0}),
    )
}
#[test]
fn renamed_and_exact_duplicates() {
    let root = tempfile::tempdir().unwrap();
    let body="def foo(value):\n    if value > 0:\n        value = value * 2 + 1\n    else:\n        value = abs(value) + 2\n    for x in range(5):\n        value += x * 3\n    return str(value)\n";
    for (f, text) in [
        ("a.py", body.to_string()),
        (
            "b.py",
            body.replace("value", "counter").replace("foo", "bar"),
        ),
        ("c.py", body.into()),
    ] {
        std::fs::write(root.path().join(f), text).unwrap();
    }
    let (_, meta) = spool::index(root.path()).unwrap();
    let hits = meta["duplicates"]["candidates"].as_array().unwrap();
    assert_eq!(hits.len(), 3);
    assert_eq!(meta["duplicates"]["near_pairs_observed"], 2);
    assert_eq!(hits.iter().filter(|s| s["exact"] == true).count(), 1);
}

#[test]
fn every_pair_across_blocks() {
    let root = tempfile::tempdir().unwrap();
    let db = super::spool::open(root.path()).unwrap();
    for n in [41, 42, 43, 43, 43] {
        let item = Sketch {
            name: "sample".into(),
            start: 1,
            end: 9,
            tokens: n,
            exact: n.to_string(),
            hashes: (0..32).collect(),
        };
        save(&db, &format!("{}.py", db.last_insert_rowid() + 1), &[item]).unwrap();
    }
    let data = compare(&db, 2).unwrap();
    assert_eq!(data["functions"], 5);
    assert_eq!(data["exact_groups"], 1);
    assert_eq!(data["extra_copies"], 2);
    assert_eq!(
        data["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["exact"] == true)
            .count(),
        3
    );
    assert_eq!(data["total"], 10);
    assert_eq!(data["candidates"][0]["exact"], true);
}

#[test]
fn no_bucket_or_page_loss() {
    let root = tempfile::tempdir().unwrap();
    let db = super::spool::open(root.path()).unwrap();
    for n in 0..23 {
        let item = Sketch {
            name: "f".into(),
            start: 1,
            end: 8,
            tokens: 50,
            exact: "abc".into(),
            hashes: (0..32).collect(),
        };
        save(&db, &format!("{n}.py"), &[item]).unwrap();
    }
    let report = compare(&db, 3).unwrap();
    assert_eq!(report["total"], 253);
    let mut pairs = BTreeSet::new();
    while pairs.len() < 253 {
        let next = page(&db, pairs.len()).unwrap();
        assert!(!next.is_empty());
        for pair in next {
            assert!(pairs.insert(pair.to_string()));
        }
    }
    assert!(page(&db, pairs.len()).unwrap().is_empty());
}
