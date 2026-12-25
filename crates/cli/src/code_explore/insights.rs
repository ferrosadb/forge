//! Join test-suite LCOV with the indexed files. Missing measurement is never zero.
use super::*;
use rusqlite::Connection;
use std::io::{BufRead, BufReader};
use std::time::UNIX_EPOCH;

fn relative(root: &Path, raw: &str) -> Option<String> {
    let p = Path::new(raw);
    if p.is_absolute() {
        if let Ok(path) = p.strip_prefix(root) {
            return path.to_str().map(String::from);
        }
        // CI uses an absolute runner checkout. Only accept the same repo component.
        let marker = format!("/{}/", root.file_name()?.to_str()?);
        return raw.rsplit_once(&marker).map(|(_, file)| file.to_owned());
    }
    Some(raw.trim_start_matches("./").to_owned())
}
fn lcov(root: &Path, reader: impl BufRead) -> Result<BTreeMap<String, u64>> {
    let mut map = BTreeMap::new();
    let (mut path, mut found, mut hit) = (None, 0u64, 0u64);
    for row in reader.lines() {
        let row = row?;
        if let Some(file) = row.strip_prefix("SF:") {
            path = relative(root, file);
            found = 0;
            hit = 0;
        } else if let Some(data) = row.strip_prefix("DA:") {
            if let Some(count) = data.split(',').nth(1).and_then(|s| s.parse::<u64>().ok()) {
                found += 1;
                hit += u64::from(count > 0);
            }
        } else if row == "end_of_record" && found > 0 {
            if let Some(file) = path.take() {
                map.insert(file, 100 * hit / found);
            }
        }
    }
    Ok(map)
}
fn local_report(root: &Path) -> Result<(Value, BTreeMap<String, u64>)> {
    let mut newest = None;
    for name in [
        "coverage/lcov.info",
        "lcov.info",
        "coverage/lcov-report/lcov.info",
        "target/llvm-cov/lcov.info",
    ] {
        let path = root.join(name);
        if let Ok(m) = path.metadata() {
            if !m.is_file() || !path.canonicalize()?.starts_with(root) {
                continue;
            }
            let at = m.modified()?.duration_since(UNIX_EPOCH)?.as_secs();
            if newest.is_none_or(|(old, _)| at > old) {
                newest = Some((at, name));
            }
        }
    }
    let Some((at, name)) = newest else {
        return Ok((Value::Null, BTreeMap::new()));
    };
    let file = std::fs::File::open(root.join(name))?;
    Ok((
        json!({"path":name,"at":at}),
        lcov(root, BufReader::new(file))?,
    ))
}
// A coordination checkout can own several independent test suites. Only join
// child reports for projects present in the index, and keep their prefixes.
pub(super) fn report(root: &Path, db: &Connection) -> Result<(Value, BTreeMap<String, u64>)> {
    let (mut source, mut map) = local_report(root)?;
    if !source.is_null() {
        return Ok((source, map));
    }
    let mut dirs = db.prepare(
        "SELECT DISTINCT substr(file,1,instr(file,'/')-1) FROM measures WHERE instr(file,'/')>0",
    )?;
    let mut count = 0;
    for name in dirs.query_map([], |row| row.get::<_, String>(0))? {
        let name = name?;
        let dir = root.join(&name);
        if !dir.join(".git").exists() || dir.is_symlink() {
            continue;
        }
        let (mut info, values) = local_report(&dir)?;
        if info.is_null() {
            continue;
        }
        count += 1;
        if source.is_null() || info["at"].as_u64() < source["at"].as_u64() {
            info["path"] = json!(format!(
                "{name}/{}",
                info["path"].as_str().unwrap_or_default()
            ));
            source = info;
        }
        map.extend(
            values
                .into_iter()
                .map(|(file, pct)| (format!("{name}/{file}"), pct)),
        );
    }
    if count > 1 {
        source["path"] = json!(format!("{count} LCOV reports · oldest"));
    }
    Ok((source, map))
}
#[derive(Default)]
struct Ranking(BTreeSet<(u64, String)>);
impl Ranking {
    fn add(&mut self, score: u64, path: &str) {
        self.0.insert((score, path.to_owned()));
        if self.0.len() > 10 {
            self.0.pop_first();
        }
    }
    fn rows(&self, db: &Connection, cov: &BTreeMap<String, u64>) -> Result<Vec<Value>> {
        let mut stmt = db.prepare_cached("SELECT cyclo,cognitive FROM measures WHERE file=?")?;
        self.0
            .iter()
            .rev()
            .map(|(_, file)| {
                let (cyclo, cog): (u64, u64) =
                    stmt.query_row([file], |row| Ok((row.get(0)?, row.get(1)?)))?;
                Ok(json!({"file":file,"cyclomatic":cyclo,"cognitive":cog,"coverage":cov.get(file)}))
            })
            .collect()
    }
}
pub(super) fn summary(root: &Path, db: &Connection) -> Result<Value> {
    let (source, cov) =
        report(root, db).unwrap_or_else(|_| (json!({"error":"Unreadable LCOV"}), BTreeMap::new()));
    let mut langs = BTreeMap::<String, u64>::new();
    let (mut matched, mut partial) = (0, 0);
    let mut ranks: [Ranking; 5] = Default::default();
    let mut stmt = db.prepare(
        "SELECT file,lang,cyclo,cognitive,partial FROM measures JOIN files USING(file) WHERE valid",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let file: String = row.get(0)?;
        *langs.entry(row.get(1)?).or_default() += 1;
        let (cc, cg): (u64, u64) = (row.get(2)?, row.get(3)?);
        partial += row.get::<_, usize>(4)?;
        ranks[0].add(cc, &file);
        ranks[1].add(cg, &file);
        if let Some(&pct) = cov.get(&file) {
            matched += 1;
            ranks[2].add(100 - pct, &file);
            for (i, n) in [(3, cc), (4, cg)] {
                if n >= 15 && pct < 90 {
                    ranks[i].add(n * (100 - pct), &file);
                }
            }
        }
    }
    let mut out = json!({"languages":langs,"partial":partial,"measured":matched,"report":source});
    for (k, r) in [
        "cyclomatic",
        "cognitive",
        "least",
        "riskCyclomatic",
        "riskCognitive",
    ]
    .iter()
    .zip(ranks)
    {
        out[*k] = json!(r.rows(db, &cov)?);
    }
    Ok(out)
}
#[test]
fn coverage_is_joined_by_path_and_missing_is_unknown() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().canonicalize().unwrap();
    std::fs::write(
        src.join("lib.py"),
        format!("def demo():\n{}", "    if x: work()\n".repeat(20)),
    )
    .unwrap();
    std::fs::write(src.join("other.py"), "def other(): pass").unwrap();
    std::fs::write(
        src.join("lcov.info"),
        "SF:lib.py\nDA:1,0\nDA:2,2\nend_of_record\n",
    )
    .unwrap();
    let (_, m) = spool::index(&src).unwrap();
    let a = &m["insights"];
    assert_eq!(a["measured"], 1);
    assert_eq!(a["riskCyclomatic"][0]["coverage"], 50);
    assert_eq!(a["riskCognitive"][0]["file"], "lib.py");
    assert_eq!(a["least"].as_array().unwrap().len(), 1);
}
