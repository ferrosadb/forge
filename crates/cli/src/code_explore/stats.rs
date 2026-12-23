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
        self.calls += node.callees.len();
        self.ambiguous += usize::from(node.definitions.len() > 1);
        self.external += usize::from(node.definitions.is_empty());
        for def in &node.definitions {
            *self.kinds.entry(def.symbol.clone()).or_default() += 1;
        }
        if !node.definitions.is_empty() && !node.callers.is_empty() {
            self.hot.insert((node.callers.len(), name.into()));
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
        let sizes = [
            node.definitions.len(),
            node.callers.len(),
            node.callees.len(),
        ];
        node.definitions.truncate(10);
        node.callers.truncate(10);
        node.callees.truncate(10);
        meta["selection"] = json!({"name":key,"counts":sizes,"sites":node});
    }
    meta["snapshot"] = json!(snapshot);
    meta["indexed"] = json!(true);
    Ok(meta)
}
pub(crate) fn run(live: bool, symbol: Option<String>) -> Result<()> {
    let root = std::env::current_dir()?.canonicalize()?;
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
