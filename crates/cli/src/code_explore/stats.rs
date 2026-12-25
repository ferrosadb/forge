//! Fold bounded summaries into the published generation. The dashboard never
//! scans source or walks the full graph. Only expand the selected symbol.
use super::*;
use std::time::Duration;
#[derive(Default)]
pub(super) struct Counts {
    pub truncated: usize,
    definitions: usize,
    calls: usize,
    ambiguous: usize,
    external: usize,
    kinds: BTreeMap<String, usize>,
    hot: BTreeSet<(usize, String)>,
}
impl Counts {
    pub fn record(&mut self, name: &str, node: &Symbol) {
        self.truncated += usize::from(node.truncated);
        self.definitions += node.definitions.len();
        self.calls += node.callees.len() + node.overflow.get("out").copied().unwrap_or_default();
        for (key, n) in &node.overflow {
            if let Some(kind) = key.strip_prefix("def:") {
                self.definitions += n;
                *self.kinds.entry(kind.into()).or_default() += n;
            }
        }
        self.ambiguous += usize::from(node.definitions.len() > 1);
        self.external += usize::from(node.definitions.is_empty());
        for def in &node.definitions {
            *self.kinds.entry(def.symbol.clone()).or_default() += 1;
        }
        if !node.definitions.is_empty() && !node.callers.is_empty() {
            self.hot.insert((
                node.callers.len() + node.overflow.get("in").copied().unwrap_or_default(),
                name.into(),
            ));
            if self.hot.len() > 16 {
                self.hot.pop_first();
            }
        }
    }
    pub fn summary(&self) -> Value {
        let hot = self
            .hot
            .iter()
            .rev()
            .map(|(n, name)| json!({"symbol":name,"calls":n}))
            .collect::<Vec<_>>();
        json!({"definitions":self.definitions,"call_sites":self.calls,"ambiguous_names":self.ambiguous,
        "undefined_names":self.external,"kinds":self.kinds,"most_referenced":hot})
    }
}
fn query(db: &CodeIndex, ws: &str, symbol: Option<&str>) -> Result<Value> {
    let Some(snapshot) = db.get(ws, "head", "@current")? else {
        return Ok(json!({"indexed":false}));
    };
    let mut meta: Value = serde_json::from_str(
        &db.get(ws, &snapshot, "@metadata")?
            .context("Snapshot expired")?,
    )?;
    if let Some(symbol) = symbol {
        let key = identifier(&json!(symbol))?.to_owned();
        let mut node = scope_node(overlay::read(db, ws, &snapshot, &meta, leaf(&key))?, &key);
        let mut sizes = [
            node.definitions.len(),
            node.callers.len(),
            node.callees.len(),
        ];
        if !key.contains("::") {
            for (kind, count) in &node.overflow {
                sizes[match kind.as_str() {
                    "in" => 1,
                    "out" => 2,
                    _ => 0,
                }] += count;
            }
        }
        node.definitions.truncate(10);
        node.callers.truncate(10);
        node.callees.truncate(10);
        meta["selection"] = json!({"name":key,"counts":sizes,"sites":node});
    }
    meta["snapshot"] = json!(snapshot);
    meta["indexed"] = json!(true);
    Ok(meta)
}
pub(crate) fn run(
    live: bool,
    symbol: Option<String>,
    repository: bool,
    dir: Option<std::path::PathBuf>,
    clone_offset: Option<usize>,
) -> Result<()> {
    let root = dir.unwrap_or(std::env::current_dir()?).canonicalize()?;
    let mut last = None;
    let mut repo = Value::Null;
    let ws = key(&root);
    let mut db = None;
    loop {
        let result = (|| {
            if db.is_none() {
                db = Some(CodeIndex::open()?);
            }
            query(
                db.as_ref().context("Ferrosa unavailable")?,
                &ws,
                symbol.as_deref(),
            )
        })();
        let mut data = match result {
            Ok(data) => data,
            Err(err) if live => {
                db = None;
                json!({"error":err.to_string()})
            }
            Err(err) => return Err(err),
        };
        if let Some(offset) = clone_offset {
            let version = data["snapshot"]
                .as_str()
                .context("No current snapshot")?
                .to_owned();
            stream::replace_page(&root, &version, &mut data["duplicates"], offset)?;
        }
        if repository {
            if last.is_none_or(|t: std::time::Instant| t.elapsed() >= Duration::from_secs(60)) {
                repo = crate::worktrees::repository::details(&root, data["snapshot"].as_str())
                    .unwrap_or(Value::Null);
                last = Some(std::time::Instant::now());
            }
            data["repository"] = repo.clone();
        }
        data["monitor"] = crate::worktrees::monitor(&root);
        data["root"] = json!(root);
        println!("{data}");
        if !live {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Ok(())
}
#[test]
fn bounded_ranked_stats() {
    let mut counts = Counts::default();
    for i in 1..50 {
        let site = Site {
            symbol: "fn".into(),
            file: "lib.rs".into(),
            line: i,
            qualified: None,
            local: None,
            lexical: None,
        };
        let sym = Symbol {
            definitions: vec![site.clone()],
            callers: vec![site; i],
            ..Default::default()
        };
        counts.record(&i.to_string(), &sym);
    }
    let data = counts.summary();
    assert_eq!(data["definitions"], 49);
    assert_eq!(data["most_referenced"][0]["calls"], 49);
    assert_eq!(data["most_referenced"].as_array().unwrap().len(), 16);
}

#[test]
fn counts_include_sites_beyond_file_and_workspace_limits() {
    let src = tempfile::tempdir().unwrap();
    for file in ["one.rs", "two.rs"] {
        std::fs::write(
            src.path().join(file),
            format!(
                "fn entry() {{ {} }} fn target() {{}}",
                "target();".repeat(300)
            ),
        )
        .unwrap();
    }
    let (graph, _) = spool::index(src.path()).unwrap();
    let mut counts = Counts::default();
    for (name, node) in &graph {
        counts.record(name, node);
    }
    assert_eq!(graph["target"].callers.len(), 256);
    assert_eq!(counts.summary()["call_sites"], 600);
    assert_eq!(counts.summary()["most_referenced"][0]["calls"], 600);
}
