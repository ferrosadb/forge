//! Incremental refactoring inventory. Source-derived samples, TODO contents
//! and detector details can contain credentials. Persist only structural data.
use super::*;
use forge_cognitive_complexity as cognitive;
use forge_smell_detect::detector;
use rusqlite::{params, Connection};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS scores(file TEXT,name TEXT,line INTEGER,lines INTEGER,cognitive INTEGER,nesting INTEGER,test INTEGER);
        CREATE INDEX IF NOT EXISTS score_file ON scores(file);
        CREATE TABLE IF NOT EXISTS smells(file TEXT,line INTEGER,kind TEXT);
        CREATE INDEX IF NOT EXISTS smell_file ON smells(file,line);")?;
    Ok(())
}

pub(super) fn analyze(db: &Connection, file: &str, text: &str) -> Result<()> {
    db.execute("DELETE FROM scores WHERE file=?", [file])?;
    db.execute("DELETE FROM smells WHERE file=?", [file])?;
    let mut score = db.prepare_cached("INSERT INTO scores VALUES(?,?,?,?,?,?,?)")?;
    let mut smell = db.prepare_cached("INSERT INTO smells VALUES(?,?,?)")?;
    let config = cognitive::unbounded(&cognitive::CognitiveConfig::default());
    let report = cognitive::analyze_source(file, text, &config);
    for f in report.functions {
        score.execute(params![
            file,
            f.name,
            f.line,
            f.lines,
            f.cognitive,
            f.nesting,
            f.is_test
        ])?;
        if f.cognitive >= cognitive::HIGH_THRESHOLD {
            smell.execute(params![file, f.line, "HighCognitiveComplexity"])?;
        }
    }
    for finding in detector::detect_without_cognitive(file, text, &Default::default()).smells {
        smell.execute(params![file, finding.line, format!("{:?}", finding.kind)])?;
    }
    Ok(())
}

pub(super) fn summary(db: &Connection) -> Result<Value> {
    let mut kinds = BTreeMap::new();
    let mut total = 0usize;
    let mut query = db.prepare("SELECT kind,count(*) FROM smells GROUP BY kind")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let n: usize = row.get(1)?;
        total += n;
        kinds.insert(row.get::<_, String>(0)?, n);
    }
    let (functions,high,severe):(usize,usize,usize)=db.query_row(
        "SELECT count(*),count(*) FILTER(WHERE cognitive>=?),count(*) FILTER(WHERE cognitive>=?) FROM scores",
        [cognitive::HIGH_THRESHOLD,cognitive::SEVERE_THRESHOLD],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let mut top = Vec::new();
    let mut ranked=db.prepare("SELECT file,name,line,lines,cognitive,nesting,test FROM scores
        WHERE cognitive>=? OR lines>60 OR nesting>4 OR EXISTS (SELECT 1 FROM smells s WHERE s.file=scores.file AND s.line=scores.line)
        ORDER BY cognitive DESC,nesting DESC,lines DESC,file,line LIMIT 32")?;
    let mut reasons = db.prepare(
        "SELECT DISTINCT kind FROM smells WHERE file=? AND line>=? AND line<? ORDER BY kind",
    )?;
    let mut rows = ranked.query([cognitive::MODERATE_THRESHOLD])?;
    while let Some(row) = rows.next()? {
        let file: String = row.get(0)?;
        let line: usize = row.get(2)?;
        let lines: usize = row.get(3)?;
        let names = reasons
            .query_map(params![file, line, line + lines], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        top.push(json!({"file":file,"name":row.get::<_,String>(1)?,"line":line,"lines":lines,"cognitive":row.get::<_,u32>(4)?,"nesting":row.get::<_,usize>(5)?,"test":row.get::<_,bool>(6)?,"reasons":names}));
    }
    let mut areas = db.prepare(
        "SELECT file,count(*) AS n FROM smells GROUP BY file ORDER BY n DESC,file LIMIT 16",
    )?;
    let areas = areas
        .query_map([], |r| {
            Ok(json!({"file":r.get::<_,String>(0)?,"findings":r.get::<_,usize>(1)?}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(
        json!({"functions":functions,"high":high,"severe":severe,"smells":kinds,"smell_count":total,"targets":top,"areas":areas}),
    )
}

#[test]
fn refactoring_report_replaces_old_scores_and_drops_source() {
    let db = Connection::open_in_memory().unwrap();
    init(&db).unwrap();
    let nested = format!(
        "fn hot(x:bool){{ // TODO private_example\n{}{} }}",
        "if x {".repeat(8),
        "}".repeat(8)
    );
    analyze(&db, "lib.rs", &nested).unwrap();
    let report = summary(&db).unwrap();
    assert_eq!(report["high"], 1);
    assert_eq!(report["targets"][0]["name"], "hot");
    assert!(!report.to_string().contains("private_example"));
    analyze(&db, "lib.rs", "fn easy(){}").unwrap();
    assert_eq!(summary(&db).unwrap()["high"], 0);
    assert_eq!(summary(&db).unwrap()["smell_count"], 0);
}
