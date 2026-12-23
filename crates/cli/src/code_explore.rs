//! Compact Rust call-site index. Names are candidates, never resolved identities.
use anyhow::{bail, ensure, Context, Result};
use forge_mcp_server::{McpServer, ToolDef};
use forge_tasks::CodeIndex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
    sync::Arc,
};
use syn::visit::Visit;

const TOOLS:[(&str,&str);6]=[
 ("code_explore","Explore a Rust symbol in the configured Ferrosa snapshot. Omit symbol for status. Returns locations and available tier 2 tools. Load one by exact name via tool_search."),
 ("code_index","Explicitly index Rust definitions and call sites under the Forge working directory into configured Ferrosa. Writes metadata, never source bodies. Requires confirm=true."),
 ("code_callers","Find possible direct callers of a Rust symbol with call sites."),
 ("code_callees","Find calls made by a Rust function, with call sites."),
 ("code_impact","Trace possible upstream callers by breadth, with call sites."),
 ("code_path","Find a candidate call path from symbol to target. Verify name matches at the reported sites.")
];

pub fn register(server: &mut McpServer) {
    for (op, desc) in TOOLS {
        let mut props = json!({"symbol":{"type":"string","description":"Exact unqualified identifier"},"limit":{"type":"integer","minimum":1,"maximum":50}});
        let mut required = vec!["symbol"];
        match op {
            "code_index" => {
                props = json!({"confirm":{"type":"boolean","const":true}});
                required = vec!["confirm"]
            }
            "code_explore" => required.clear(),
            "code_path" => {
                props["target"] = json!({"type":"string"});
                required.push("target");
            }
            _ => {}
        }
        if matches!(op, "code_path" | "code_impact") {
            props["hops"] = json!({"type":"integer","minimum":1,"maximum":6});
        }
        let schema = json!({
            "type":"object",
            "properties":props,
            "required":required,
            "additionalProperties":false
        });
        server.register_tool(
            ToolDef {
                name: op.into(),
                description: desc.into(),
                input_schema: schema,
                tier: if op == "code_explore" { 1 } else { 2 },
                ..Default::default()
            },
            Arc::new(move |args| {
                execute(op, args)
                    .map(|v| v.to_string())
                    .map_err(|e| format!("{e:#}"))
            }),
        );
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Site {
    symbol: String,
    file: String,
    line: usize,
}
#[derive(Default, Serialize, Deserialize)]
struct Symbol {
    definitions: Vec<Site>,
    callers: Vec<Site>,
    callees: Vec<Site>,
    truncated: bool,
}
type Graph = BTreeMap<String, Symbol>;
impl Symbol {
    fn add(&mut self, kind: &str, site: Site) {
        let list = match kind {
            "def" => &mut self.definitions,
            "in" => &mut self.callers,
            _ => &mut self.callees,
        };
        if list.len() < 256 {
            list.push(site)
        } else {
            self.truncated = true
        }
    }
}
struct Scan<'a> {
    file: &'a str,
    graph: &'a mut Graph,
    owner: Option<String>,
}
impl Scan<'_> {
    fn site(&self, id: &syn::Ident, symbol: String) -> Site {
        Site {
            file: self.file.into(),
            line: id.span().start().line,
            symbol,
        }
    }
    fn define(&mut self, id: &syn::Ident, kind: &str) {
        let site = self.site(id, kind.into());
        self.graph
            .entry(id.to_string())
            .or_default()
            .add("def", site);
    }
    fn function(&mut self, id: &syn::Ident, body: &syn::Block) {
        self.define(id, "fn");
        let old = self.owner.replace(id.to_string());
        self.visit_block(body);
        self.owner = old;
    }
    fn call(&mut self, id: &syn::Ident) {
        if let Some(owner) = &self.owner {
            let outgoing = self.site(id, id.to_string());
            let incoming = self.site(id, owner.clone());
            self.graph
                .entry(owner.clone())
                .or_default()
                .add("out", outgoing);
            self.graph
                .entry(id.to_string())
                .or_default()
                .add("in", incoming);
        }
    }
}
impl<'ast> Visit<'ast> for Scan<'_> {
    fn visit_item_fn(&mut self, f: &syn::ItemFn) {
        self.function(&f.sig.ident, &f.block)
    }
    fn visit_impl_item_fn(&mut self, f: &syn::ImplItemFn) {
        self.function(&f.sig.ident, &f.block)
    }
    fn visit_trait_item_fn(&mut self, f: &syn::TraitItemFn) {
        if let Some(body) = &f.default {
            self.function(&f.sig.ident, body)
        } else {
            self.define(&f.sig.ident, "trait method")
        }
    }
    fn visit_item_struct(&mut self, i: &syn::ItemStruct) {
        self.define(&i.ident, "struct")
    }
    fn visit_item_enum(&mut self, i: &syn::ItemEnum) {
        self.define(&i.ident, "enum")
    }
    fn visit_item_trait(&mut self, i: &syn::ItemTrait) {
        self.define(&i.ident, "trait");
        syn::visit::visit_item_trait(self, i)
    }
    fn visit_expr_call(&mut self, e: &syn::ExprCall) {
        if let syn::Expr::Path(p) = e.func.as_ref() {
            if let Some(segment) = p.path.segments.last() {
                self.call(&segment.ident)
            }
        }
        syn::visit::visit_expr_call(self, e)
    }
    fn visit_expr_method_call(&mut self, e: &syn::ExprMethodCall) {
        self.call(&e.method);
        syn::visit::visit_expr_method_call(self, e)
    }
}
fn index(root: &Path) -> Result<(Graph, Value)> {
    let mut graph = Graph::new();
    let mut files = 0;
    let mut skipped = 0;
    let mut bytes = 0u64;
    let walk = ignore::WalkBuilder::new(root)
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(|e| e.file_name() != "target" && e.file_name() != "node_modules")
        .build();
    for item in walk {
        let entry = item?;
        let path = entry.path();
        if !entry.file_type().is_some_and(|t| t.is_file())
            || path.extension().is_none_or(|e| e != "rs")
        {
            continue;
        }
        if entry.metadata()?.len() > 4 * 1024 * 1024 {
            skipped += 1;
            continue;
        }
        bytes += entry.metadata()?.len();
        ensure!(
            bytes <= 128 * 1024 * 1024,
            "Rust sources exceed 128 MiB. Index a smaller workspace. Previous snapshot unchanged"
        );
        let text = std::fs::read_to_string(path)?;
        let Ok(tree) = syn::parse_file(&text) else {
            skipped += 1;
            continue;
        };
        let file = path
            .strip_prefix(root)?
            .to_str()
            .context("non-UTF8 file path")?;
        Scan {
            graph: &mut graph,
            file,
            owner: None,
        }
        .visit_file(&tree);
        files += 1;
    }
    ensure!(
        !graph.is_empty(),
        "No Rust symbols found. Previous snapshot unchanged"
    );
    let meta = json!({"files":files,"skipped_files":skipped,"symbols":graph.len(),"truncated_symbols":graph.values().filter(|s|s.truncated).count(),"indexed_unix":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs()});
    Ok((graph, meta))
}

fn trace(
    start: &str,
    target: Option<&str>,
    hops: usize,
    limit: usize,
    mut read: impl FnMut(&str) -> Result<Symbol>,
) -> Result<Value> {
    if Some(start) == target {
        return Ok(json!({"path":[],"partial":false}));
    }
    let mut queue = VecDeque::from([(start.to_owned(), Vec::<Site>::new())]);
    let mut seen = BTreeSet::from([start.to_owned()]);
    let mut paths = vec![];
    let mut partial = false;
    let mut reads = 0;
    while let Some((name, path)) = queue.pop_front() {
        if reads >= 64 {
            partial = true;
            break;
        }
        let node = read(&name)?;
        reads += 1;
        partial |= node.truncated || node.definitions.len() > 1;
        let edges = if target.is_some() {
            node.callees
        } else {
            node.callers
        };
        for edge in edges {
            if !seen.insert(edge.symbol.clone()) {
                continue;
            }
            let mut next = path.clone();
            next.push(edge.clone());
            if target == Some(&edge.symbol) {
                return Ok(json!({"path":next,"partial":partial}));
            }
            if target.is_none() {
                if paths.len() >= limit {
                    return Ok(json!({"paths":paths,"partial":true}));
                }
                paths.push(next.clone());
            }
            if next.len() < hops {
                if queue.len() < 64 {
                    queue.push_back((edge.symbol, next))
                } else {
                    partial = true
                }
            }
        }
    }
    Ok(if target.is_some() {
        json!({"path":null,"partial":partial})
    } else {
        json!({"paths":paths,"partial":partial})
    })
}

fn identifier(value: &Value) -> Result<&str> {
    let s = value
        .as_str()
        .context("expected an exact Rust identifier")?;
    ensure!(
        s.len() <= 256 && syn::parse_str::<syn::Ident>(s).is_ok(),
        "Expected an unqualified Rust identifier"
    );
    Ok(s)
}
fn execute(op: &str, args: Value) -> Result<Value> {
    let root = std::env::current_dir()?.canonicalize()?;
    let workspace = Sha256::digest(root.as_os_str().as_encoded_bytes())
        .iter()
        .fold(String::new(), |mut s, b| {
            use std::fmt::Write;
            write!(s, "{b:02x}").unwrap();
            s
        });
    if op == "code_index" {
        ensure!(args["confirm"] == true, "Indexing requires confirm=true");
        let db = CodeIndex::open()?;
        let (graph, meta) = index(&root)?;
        db.publish(
            &workspace,
            graph
                .into_iter()
                .map(|(name, s)| Ok((name, serde_json::to_string(&s)?))),
            meta.to_string(),
        )?;
        return Ok(meta);
    }
    let tools = TOOLS[1..]
        .iter()
        .map(|(n, _)| forge_mcp_server::wire_name(n))
        .collect::<Vec<_>>();
    let db = CodeIndex::open()?;
    let Some(version) = db.get(&workspace, "head", "@current")? else {
        return Ok(json!({"indexed":false,"next":"frg_code_index","tools":tools}));
    };
    let meta: Value = serde_json::from_str(
        &db.get(&workspace, &version, "@metadata")?
            .context("Snapshot expired")?,
    )?;
    let mut response = json!({"snapshot":version,"index":meta,"resolution":"name candidates only, verify at source before editing"});
    if op == "code_explore" {
        response["tools"] = json!(tools);
        if args.get("symbol").is_none() {
            return Ok(response);
        }
    }
    let symbol = identifier(&args["symbol"])?;
    let limit = args["limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize;
    let hops = args["hops"].as_u64().unwrap_or(3).clamp(1, 6) as usize;
    let read = |name: &str| -> Result<Symbol> {
        let row = db.get(&workspace, &version, name)?;
        Ok(row
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default())
    };
    let node = read(symbol)?;
    response["symbol"] = json!(symbol);
    response["ambiguous"] = json!(node.definitions.len() > 1);
    response["truncated"] = json!(node.truncated);
    let result = match op {
        "code_explore" => {
            json!({"definitions":node.definitions.iter().take(limit).collect::<Vec<_>>(),"definition_count":node.definitions.len(),"callers":node.callers.len(),"callees":node.callees.len()})
        }
        "code_callers" | "code_callees" => {
            let edges = if op == "code_callers" {
                node.callers
            } else {
                node.callees
            };
            json!({"sites":edges.iter().take(limit).collect::<Vec<_>>(),"more":edges.len()>limit})
        }
        "code_impact" => trace(symbol, None, hops, limit, read)?,
        "code_path" => trace(
            symbol,
            Some(identifier(&args["target"])?),
            hops,
            limit,
            read,
        )?,
        _ => bail!("Unsupported operation"),
    };
    ensure!(
        serde_json::to_vec(&result)?.len() <= 65536,
        "Result exceeds 64KiB. Reduce limit or hops"
    );
    response["result"] = result;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rust_symbols_keep_sites_and_ambiguity() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.rs"),
            r#"fn entry(){ one::work(); /* phantom(); */ }
 mod one { pub fn work(){run();} }
 mod two { pub fn work(){x.run();} }
 fn run(){entry();}"#,
        )
        .unwrap();
        let (graph, meta) = index(dir.path()).unwrap();
        assert_eq!(meta["files"], 1);
        assert_eq!(graph["work"].definitions.len(), 2);
        assert_eq!(graph["run"].callers.len(), 2);
        assert_eq!(graph["run"].callers[0].line, 2);
        assert!(!graph.contains_key("phantom"));
        let read = |name: &str| Ok(serde_json::from_value(serde_json::to_value(&graph[name])?)?);
        let path = trace("entry", Some("run"), 2, 10, read).unwrap();
        assert_eq!(path["path"][1]["symbol"], "run");
        assert_eq!(path["partial"], true);
        assert_eq!(
            trace("entry", Some("run"), 1, 10, read).unwrap()["path"],
            Value::Null
        );
        assert_eq!(
            trace("entry", None, 6, 10, read).unwrap()["paths"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
    #[test]
    fn exploration_is_the_only_default_and_index_requires_confirmation() {
        let mut s = McpServer::new("forge", "test");
        register(&mut s);
        let defs = s.advertised_defs(&["rust".into()]);
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "frg_code_explore");
        assert!(execute("code_index", json!({})).is_err());
        assert!(identifier(&json!("foo;drop")).is_err());
    }
}
